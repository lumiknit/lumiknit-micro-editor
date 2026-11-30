use crate::{
    app::{
        App, FormatterConfig,
        commands::{self, Cmd},
    },
    buffer::check_text_head,
    config::Config,
    editing::IndentStyle,
    keymap::Bound,
    lsp::{self, ServerConfig},
    paths,
    syntax::{config::Languages, install::Store},
    textutil::parse_location,
};
use clap::Parser;
use std::{
    collections::{BTreeMap, BTreeSet},
    env,
    ffi::{OsStr, OsString},
    fmt::Write as _,
    io::{self, IsTerminal, Read as _, Write as _},
    path::{Path, PathBuf},
};

pub type Error = Box<dyn std::error::Error>;

#[derive(Parser)]
#[command(
    name = "lu",
    version,
    about,
    long_about = "A minimal, non-modal terminal editor. Reference options open a read-only buffer in a terminal, or write plain text when piped.",
    group(clap::ArgGroup::new("mode").multiple(false))
)]
pub struct Cli {
    /// Print a reference report to stdout.
    #[arg(short = 'p', long)]
    print: bool,
    /// Files to edit. `FILE:LINE[:COL]` and `+LINE FILE` start at a position. `-` reads stdin
    /// into an unnamed buffer (keys still come from the terminal).
    #[arg(value_name = "FILE", group = "mode")]
    files: Vec<PathBuf>,
    /// Compare two files in synchronized panes.
    #[arg(short = 'd', long, num_args = 2, value_names = ["OLD", "NEW"], group = "mode")]
    diff: Vec<PathBuf>,
    /// List command ids, behavior and default/current shortcuts.
    #[arg(long, alias = "command-list", group = "mode")]
    commands: bool,
    /// List default and configured bindings in both selection states.
    #[arg(short = 'k', long, alias = "keybindings", group = "mode")]
    keys: bool,
    /// Show the commented default editor configuration.
    #[arg(long, alias = "default-config", group = "mode")]
    config: bool,
    /// Show the default theme, supported scopes and style values.
    #[arg(short = 't', long, alias = "default-theme", group = "mode")]
    theme: bool,
    /// List the available themes.
    #[arg(long, alias = "theme-list", group = "mode")]
    themes: bool,
    /// Check grammar, LSP and formatter availability.
    #[arg(long, alias = "language-list", num_args = 0..=1, value_name = "TARGET", group = "mode")]
    languages: Option<Option<OsString>>,
    /// Show the built-in defaults for one language.
    #[arg(long, value_name = "NAME", group = "mode")]
    language: Option<String>,
    /// Read the editor guide.
    #[arg(short = 'g', long, group = "mode")]
    guide: bool,
    /// Print the app home directory, which holds config.toml and grammars.
    #[arg(long, group = "mode")]
    home_dir: bool,
    /// List managed Tree-sitter grammars.
    #[arg(long = "grammars", alias = "tree-sitter-list", group = "mode")]
    tree_sitter_list: bool,
    /// Install or update a grammar, installed grammars, or all grammars.
    #[arg(
        long = "update-grammars",
        alias = "tree-sitter-update",
        value_name = "TARGET",
        group = "mode"
    )]
    tree_sitter_update: Option<String>,
}

impl Cli {
    pub fn run(self) -> Result<(), Error> {
        if !self.diff.is_empty() {
            return open(self.diff.into_iter().map(Target::plain).collect(), true);
        }
        if self.home_dir {
            let home = paths::home()?;
            let note = if home.exists() {
                ""
            } else {
                " (does not exist yet)"
            };
            println!("{}{note}", home.display());
            return Ok(());
        }
        if let Some(target) = self.tree_sitter_update {
            return update_grammars(&target);
        }
        if let Some(name) = self.language {
            let text = language_defaults(&name)?;
            return emit(
                &format!("Language {name}"),
                &format!("{name}.toml"),
                text,
                self.print,
            );
        }
        // Embedded runtime files are passed through as they are.
        let (title, file_name, text): (&str, &str, String) = if self.commands {
            ("Commands", "commands.tsv", command_report()?)
        } else if self.keys {
            ("Key bindings", "keys.tsv", key_report()?)
        } else if self.config {
            (
                "Default config",
                "default-config.toml",
                include_str!("../runtime/default-config.toml").into(),
            )
        } else if self.theme {
            (
                "Default theme",
                "theme.toml",
                include_str!("../runtime/theme.toml").into(),
            )
        } else if self.themes {
            ("Themes", "themes.tsv", themes_report()?)
        } else if let Some(target) = self.languages {
            (
                "Language health",
                "languages.tsv",
                language_health(target.as_deref())?,
            )
        } else if self.guide {
            (
                "Guide",
                "guide.md",
                include_str!("../runtime/guide.md").into(),
            )
        } else if self.tree_sitter_list {
            ("Tree-sitter grammars", "grammars.tsv", grammar_report()?)
        } else {
            return open(parse_targets(self.files), false);
        };
        emit(title, file_name, text, self.print)
    }
}

/// A startup file with an optional 1-based position.
#[derive(Debug, PartialEq, Eq)]
struct Target {
    path: PathBuf,
    line: Option<usize>,
    column: Option<usize>,
}

impl Target {
    fn plain(path: PathBuf) -> Self {
        Self {
            path,
            line: None,
            column: None,
        }
    }
}

/// Reads `FILE`, `FILE:LINE`, `FILE:LINE:COL`, and vim-style `+LINE FILE`. A name that
/// exists is always a file, so a real file with colons in its name still opens.
fn parse_targets(args: Vec<PathBuf>) -> Vec<Target> {
    let mut targets = Vec::new();
    let mut pending_line = None;
    for arg in args {
        if !arg.exists()
            && let Some(line) = arg
                .to_str()
                .and_then(|text| text.strip_prefix('+'))
                .and_then(crate::textutil::parse_one_based)
        {
            pending_line = Some(line);
            continue;
        }
        let mut target = split_position(&arg).unwrap_or_else(|| Target::plain(arg));
        if target.line.is_none() {
            target.line = pending_line.take();
        }
        targets.push(target);
    }
    targets
}

/// Splits `path:LINE` or `path:LINE:COL` when the suffix is numeric. Returns `None`
/// otherwise, so the whole argument is a path.
fn split_position(arg: &Path) -> Option<Target> {
    if arg.exists() {
        return None;
    }
    let text = arg.to_str()?;
    let (path, line, column) = parse_location(text);
    if path == text || path.is_empty() {
        return None;
    }
    Some(Target {
        path: path.into(),
        line,
        column,
    })
}

/// Reads stdin for `lu -`. Keys still come from the terminal (`/dev/tty`), so stdin may be a
/// pipe. Binary or non-UTF-8 input is refused.
fn read_stdin() -> Result<String, Error> {
    if cfg!(windows) {
        return Err("reading stdin with `lu -` is not supported on Windows".into());
    }
    let mut bytes = Vec::new();
    io::stdin().read_to_end(&mut bytes)?;
    let text = if bytes.contains(&0) {
        None
    } else {
        String::from_utf8(bytes).ok()
    };
    text.ok_or_else(|| crate::buffer::not_text_error(Path::new("<stdin>")).into())
}

fn open(targets: Vec<Target>, diff: bool) -> Result<(), Error> {
    // `-` reads stdin into an unnamed buffer. It is the only way stdin is read.
    let from_stdin = targets.iter().any(|target| target.path == Path::new("-"));
    let targets: Vec<Target> = targets
        .into_iter()
        .filter(|target| target.path != Path::new("-"))
        .collect();
    if !io::stdout().is_terminal() || (!from_stdin && !io::stdin().is_terminal()) {
        return Err("an interactive terminal is required".into());
    }
    let input = from_stdin.then(read_stdin).transpose()?;
    // Binary files are reported here and left out. The other files still open.
    let targets: Vec<Target> = targets
        .into_iter()
        .filter(|target| {
            if !target.path.is_file() {
                return true;
            }
            match check_text_head(&target.path) {
                Ok(()) => true,
                Err(error) => {
                    eprintln!("lu: {error}");
                    false
                }
            }
        })
        .collect();
    let positions: Vec<_> = targets
        .iter()
        .filter_map(|target| {
            let path = crate::app::resolve_path(&target.path).ok()?;
            Some((path, target.line?, target.column.unwrap_or(1)))
        })
        .collect();
    let files = targets.into_iter().map(|target| target.path).collect();
    let mut app = App::new_with_input(files, input)?;
    if diff {
        app.compare_startup_files()?;
    }
    app.place_cursors(&positions);
    super::run(app)
}

/// Shows `text` in a read-only buffer on a terminal, or writes it to stdout otherwise.
fn emit(title: &str, file_name: &str, text: String, print: bool) -> Result<(), Error> {
    if !print && io::stdin().is_terminal() && io::stdout().is_terminal() {
        return super::run(App::report(title.into(), file_name.into(), text)?);
    }
    match io::stdout().lock().write_all(text.as_bytes()) {
        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => Ok(()),
        other => Ok(other?),
    }
}

/// Tab-separated table: a header row, then one line per row.
fn table(header: &[&str], rows: impl IntoIterator<Item = Vec<String>>) -> String {
    let mut output = format!("{}\n", header.join("\t"));
    for row in rows {
        output.push_str(&row.join("\t"));
        output.push('\n');
    }
    output
}

fn load_config() -> Result<Config, Error> {
    Ok(Config::load(&paths::config()?)?)
}

type Bindings = BTreeMap<(String, bool), Bound>;

fn keymaps() -> Result<(Bindings, Bindings), Error> {
    let current = load_config()?;
    let default = Config::defaults()?;
    Ok((default.keymap.bindings(), current.keymap.bindings()))
}

/// Items joined with `separator`, or `-` when there are none.
fn join_or_dash(items: Vec<String>, separator: &str) -> String {
    if items.is_empty() {
        "-".to_owned()
    } else {
        items.join(separator)
    }
}

/// ` [group]` suffix naming the keymap group that bound a key. Empty when unknown.
fn group_text(bound: &Bound) -> String {
    if bound.group.is_empty() {
        String::new()
    } else {
        format!(" [{}]", bound.group)
    }
}

/// `plain`, with the selection case in parentheses only where it differs. An empty
/// `selected` shows `fallback` instead.
fn with_selection(plain: &str, selected: &str, fallback: &str) -> String {
    if plain == selected {
        return plain.to_owned();
    }
    let selected = if selected.is_empty() {
        fallback
    } else {
        selected
    };
    if plain.is_empty() {
        format!("(selection: {selected})")
    } else {
        format!("{plain} (selection: {selected})")
    }
}

/// Keys bound to `command` in one selection state. A key from a sequence (an array of
/// commands) is marked `(seq)`.
fn bound_keys(bindings: &Bindings, command: Cmd, selection: bool) -> String {
    let keys = bindings
        .iter()
        .filter(|((_, selected), bound)| {
            *selected == selection && bound.commands.contains(&command)
        })
        .map(|((key, _), bound)| {
            let seq = if bound.commands.len() == 1 {
                ""
            } else {
                " (seq)"
            };
            format!("{key}{seq}{}", group_text(bound))
        })
        .collect();
    join_or_dash(keys, ", ")
}

/// Configured keys for `command` in one selection state, with the default listed after
/// them when they differ.
fn shortcut_text(default: &Bindings, current: &Bindings, command: Cmd, selection: bool) -> String {
    let configured = bound_keys(current, command, selection);
    let default = bound_keys(default, command, selection);
    if configured == default || default == "-" {
        configured
    } else {
        format!("{configured} (default: {default})")
    }
}

/// One row per command: `id`, keys, description. The selection case is added in
/// parentheses only where it differs.
fn command_report() -> Result<String, Error> {
    let (default, current) = keymaps()?;
    let mut commands = commands::all().to_vec();
    commands.sort_by_key(|cmd| cmd.id());
    let rows = commands.into_iter().map(|command| {
        let label = command.label().into_owned();
        let keys = |selection| shortcut_text(&default, &current, command, selection);
        // The auto label says nothing new, so it is left out of the description.
        let behavior = |selection| {
            let text = command.behavior(selection).into_owned();
            if text == label { String::new() } else { text }
        };
        vec![
            command.id().to_owned(),
            with_selection(&keys(false), &keys(true), "-"),
            with_selection(&behavior(false), &behavior(true), &label),
        ]
    });
    Ok(table(&["Id", "Keys", "Description"], rows))
}

/// One row per key: the key, its context, and the default and configured commands.
fn key_report() -> Result<String, Error> {
    let (default, current) = keymaps()?;
    let keys: BTreeSet<_> = default.keys().chain(current.keys()).collect();
    let describe = |bound: Option<&Bound>, selection: bool| match bound {
        None => "-".to_owned(),
        Some(bound) => {
            let items = bound
                .commands
                .iter()
                .map(|cmd| {
                    format!(
                        "{} ({}){}",
                        cmd.id(),
                        cmd.behavior(selection),
                        group_text(bound)
                    )
                })
                .collect();
            join_or_dash(items, " → ")
        }
    };
    let rows = keys.into_iter().map(|key| {
        let context = if key.1 { "selection" } else { "no selection" };
        vec![
            key.0.to_owned(),
            context.to_owned(),
            describe(default.get(key), key.1),
            describe(current.get(key), key.1),
        ]
    });
    Ok(table(
        &[
            "Key sequence",
            "Context",
            "Default binding",
            "Configured binding",
        ],
        rows,
    ))
}

fn themes_report() -> Result<String, Error> {
    let built_in = vec![
        "default".into(),
        "built-in (lu --theme)".into(),
        String::new(),
    ];
    let files = Config::theme_files(&paths::config()?)?
        .into_iter()
        .map(|file| {
            let path = file.path.display().to_string();
            match file.name {
                Ok(name) => vec![name, path, String::new()],
                Err(error) => vec!["-".into(), path, error],
            }
        });
    let note = "\nSelect a theme with theme = \"NAME\" in config.toml.\n";
    Ok(table(
        &["Name", "File", "Error"],
        std::iter::once(built_in).chain(files),
    ) + note)
}

fn update_grammars(target: &str) -> Result<(), Error> {
    let config = load_config()?;
    Ok(Store::new()?.update(&config.languages, target)?)
}

fn grammar_report() -> Result<String, Error> {
    let config = load_config()?;
    let mut bytes = Vec::new();
    Store::new()?.list(&config.languages, &mut bytes)?;
    Ok(String::from_utf8(bytes)?)
}

/// The directory to check and the language to focus on. A language name selects the
/// current directory, a directory selects itself, and a file selects its language.
fn target_language<'a>(
    languages: &'a Languages,
    target: Option<&OsStr>,
) -> Result<(PathBuf, Option<&'a str>), Error> {
    let current = env::current_dir()?;
    let Some(target) = target else {
        return Ok((current, None));
    };
    if let Some((name, _)) = target.to_str().and_then(|name| languages.rule(name)) {
        return Ok((current, Some(name)));
    }
    let path = crate::app::resolve_path(Path::new(target))?;
    if path.is_dir() {
        return Ok((path, None));
    }
    let (name, _) = languages
        .identify(&path)
        .ok_or_else(|| format!("Unknown language for {}", path.display()))?;
    Ok((path.parent().unwrap_or(&current).to_path_buf(), Some(name)))
}

fn grammar_status(grammar: Option<&str>, store: &Store, languages: &Languages) -> String {
    grammar.map_or_else(
        || "-".to_owned(),
        |grammar| {
            format!(
                "{grammar}: {}",
                store.status(grammar, languages.grammars.get(grammar))
            )
        },
    )
}

fn server_status(server: Option<&ServerConfig>, directory: &Path) -> String {
    let Some(server) = server else {
        return "-".into();
    };
    if !server.enabled {
        return "disabled".into();
    }
    let (root, _) = server.root(directory);
    server
        .servers
        .iter()
        .find_map(|profile| {
            lsp::resolve_executable(&profile.command[0], root)
                .ok()
                .map(|path| format!("{}: installed ({})", profile.name, path.display()))
        })
        .unwrap_or_else(|| {
            let names: Vec<&str> = server.servers.iter().map(|p| p.name.as_str()).collect();
            format!("missing ({})", names.join(", "))
        })
}

fn formatter_status(formatter: Option<&FormatterConfig>, directory: &Path) -> String {
    let Some(formatter) = formatter else {
        return "- (LSP fallback)".into();
    };
    let Some((name, _)) = formatter.command() else {
        return "disabled (LSP fallback)".into();
    };
    match formatter.resolve(directory) {
        Some(Ok(path)) => format!("{name}: installed ({})", path.display()),
        _ => format!("{name}: missing"),
    }
}

/// One row per language with its grammar, LSP and formatter status. A language target
/// narrows the rows and adds the LSP root and formatter command.
fn language_health(target: Option<&OsStr>) -> Result<String, Error> {
    let config = load_config()?;
    let languages = &config.languages;
    let (directory, target) = target_language(languages, target)?;
    let store = Store::new()?;
    let rows = languages
        .rules()
        .filter(|(name, _)| target.is_none_or(|selected| selected == *name))
        .map(|(name, rule)| {
            vec![
                name.to_owned(),
                grammar_status(rule.grammar.as_deref(), &store, languages),
                server_status(rule.lsp.as_ref(), &directory),
                formatter_status(rule.formatter.as_ref(), &directory),
            ]
        });
    let mut output = table(&["Language", "Tree-sitter", "LSP", "Formatter"], rows);
    if let Some(target) = target
        && let Some((_, rule)) = languages.rule(target)
    {
        if let Some(server) = &rule.lsp {
            let (root, marker) = server.root(&directory);
            writeln!(
                output,
                "\nLSP root: {} ({})",
                root.display(),
                marker.unwrap_or("directory fallback")
            )?;
        }
        if let Some((command, args)) = rule.formatter.as_ref().and_then(|f| f.command()) {
            let argv = std::iter::once(command)
                .chain(args.iter().map(String::as_str))
                .collect::<Vec<_>>();
            writeln!(output, "Formatter: {}", toml::Value::try_from(argv)?)?;
        }
    }
    Ok(output)
}

/// The built-in defaults for `name` as a config snippet. `default` is the shared runtime
/// file itself.
fn language_defaults(name: &str) -> Result<String, Error> {
    if name == "default" {
        return Ok(include_str!("../runtime/language-defaults.toml").into());
    }
    let config = Config::defaults()?;
    let languages = &config.languages;
    let (_, rule) = languages
        .rule(name)
        .ok_or_else(|| format!("Unknown language: {name}"))?;
    let language = format!("languages.{}", toml::Value::String(name.into()));
    let mut output = format!("# Built-in defaults for {name}.\n[{language}]\n");
    if let Some(grammar) = &rule.grammar {
        writeln!(output, "grammar = {}", toml::Value::String(grammar.clone()))?;
    }
    for (key, values) in rule.file_patterns() {
        if !values.is_empty() {
            writeln!(output, "{key} = {}", toml::Value::try_from(values)?)?;
        }
    }
    let editing = &rule.editing;
    let style = match editing.indent_style.unwrap_or(IndentStyle::Spaces) {
        IndentStyle::Auto => "auto",
        IndentStyle::Tabs => "tabs",
        IndentStyle::Spaces => "spaces",
    };
    writeln!(output, "indent_style = \"{style}\"")?;
    writeln!(
        output,
        "tab_size = {}",
        editing.tab_size.map_or(4, std::num::NonZeroUsize::get)
    )?;
    let pairs: Vec<String> = editing
        .auto_pairs
        .clone()
        .unwrap_or_default()
        .pairs()
        .iter()
        .map(|&(open, close)| format!("{open}{close}"))
        .collect();
    writeln!(output, "auto_pairs = {}", toml::Value::try_from(pairs)?)?;
    writeln!(
        output,
        "auto_indent = {}",
        editing.auto_indent.unwrap_or(true)
    )?;
    if let Some(token) = &editing.comment {
        writeln!(output, "comment = {}", toml::Value::String(token.clone()))?;
    }
    if let Some((open, close)) = &editing.block_comment {
        writeln!(output, "block_comment = [{open:?}, {close:?}]")?;
    }
    if let Some(server) = &rule.lsp {
        writeln!(output, "\n[{language}.lsp]\nenabled = {}", server.enabled)?;
        writeln!(
            output,
            "root_markers = {}",
            toml::Value::try_from(server.root_markers())?
        )?;
        writeln!(
            output,
            "# First installed candidate wins. Setting command replaces the candidates."
        )?;
        for profile in &server.servers {
            writeln!(
                output,
                "# {}: {}",
                profile.name,
                toml::Value::try_from(&profile.command)?
            )?;
        }
    } else {
        writeln!(output, "\n# No built-in language server.")?;
    }
    if let Some((command, args)) = rule.formatter.as_ref().and_then(|f| f.command()) {
        writeln!(output, "\n[{language}.formatter]")?;
        writeln!(output, "command = {}", toml::Value::String(command.into()))?;
        writeln!(output, "args = {}", toml::Value::try_from(args)?)?;
    } else {
        writeln!(
            output,
            "\n# No external formatter preset. Use LSP formatting when available."
        )?;
    }
    if let Some(grammar) = &rule.grammar
        && let Some(source) = languages.grammars.get(grammar)
    {
        let grammars = BTreeMap::from([(grammar, source)]);
        write!(
            output,
            "\n{}",
            toml::to_string(&BTreeMap::from([("grammar", grammars)]))?
        )?;
    }
    Ok(output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn language_report_keeps_repository_queries_inside_the_grammar_table() {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("config.toml");
        std::fs::write(&path, language_defaults("git-commit").unwrap()).unwrap();
        let config = Config::load(&path).unwrap();
        let query = config.languages.grammars["gitcommit"]
            .query
            .as_ref()
            .unwrap();
        assert_eq!(
            query.path,
            Path::new("crates/grammars/src/gitcommit/highlights.scm")
        );
    }

    #[test]
    fn bare_option_names_are_files() {
        let cli = Cli::try_parse_from(["lu", "config", "commands", "diff"]).unwrap();
        assert_eq!(cli.files, ["config", "commands", "diff"].map(PathBuf::from));
        assert!(
            Cli::try_parse_from(["lu", "--config", "--print"])
                .unwrap()
                .config
        );
        assert!(Cli::try_parse_from(["lu", "--config", "config"]).is_err());
        assert!(Cli::try_parse_from(["lu", "--config", "--commands"]).is_err());
    }

    #[test]
    fn short_flags_match_long_modes() {
        assert!(Cli::try_parse_from(["lu", "-g"]).unwrap().guide);
        assert!(Cli::try_parse_from(["lu", "-k"]).unwrap().keys);
        assert!(Cli::try_parse_from(["lu", "-t"]).unwrap().theme);
        assert!(Cli::try_parse_from(["lu", "-p", "-g"]).unwrap().print);
        let diff = Cli::try_parse_from(["lu", "-d", "old", "new"]).unwrap();
        assert_eq!(diff.diff, ["old", "new"].map(PathBuf::from));
        assert!(Cli::try_parse_from(["lu", "-d", "old"]).is_err());
    }

    #[test]
    fn positions_split_from_existing_and_missing_names() {
        let dir = tempfile::tempdir().unwrap();
        let real = dir.path().join("a:12");
        std::fs::write(&real, "x").unwrap();
        let real_text = real.to_str().unwrap();
        let args = vec![
            PathBuf::from(real_text),
            PathBuf::from("src/main.rs:42:7"),
            PathBuf::from("notes.md:3"),
            PathBuf::from("+9"),
            PathBuf::from("other.txt"),
            PathBuf::from("weird:name"),
            PathBuf::from("trailing:"),
            PathBuf::from("c.rs:4:"),
        ];
        let targets = parse_targets(args);
        let target = |path: &str, line, column| Target {
            path: path.into(),
            line,
            column,
        };
        assert_eq!(targets[0], target(real_text, None, None));
        assert_eq!(targets[1], target("src/main.rs", Some(42), Some(7)));
        assert_eq!(targets[2], target("notes.md", Some(3), None));
        assert_eq!(targets[3], target("other.txt", Some(9), None));
        assert_eq!(targets[4], target("weird:name", None, None));
        assert_eq!(targets[5], target("trailing", None, None));
        assert_eq!(targets[6], target("c.rs", Some(4), None));
        assert_eq!(targets.len(), 7);
    }
}
