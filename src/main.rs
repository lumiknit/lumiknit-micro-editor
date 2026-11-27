mod app;
mod buffer;
mod config;
mod diff;
mod edit;
mod editing;
mod keymap;
mod layout;
mod lsp;
mod navigation;
mod search;
mod syntax;
mod theme;
mod ui;

use app::App;
use crossterm::{
    cursor::Show,
    event::{
        self, DisableBracketedPaste, DisableMouseCapture, EnableBracketedPaste, EnableMouseCapture,
        Event, KeyEventKind, KeyboardEnhancementFlags, PopKeyboardEnhancementFlags,
        PushKeyboardEnhancementFlags,
    },
    execute,
    style::{Attribute, SetAttribute},
    terminal::{self, EnterAlternateScreen, LeaveAlternateScreen},
};
use std::{
    env,
    ffi::OsStr,
    io::{self, IsTerminal, Write},
    path::{Path, PathBuf},
    process::{Command, ExitCode},
    time::Duration,
};
use syntax::install::Store;

#[derive(Default)]
struct Terminal {
    mouse: bool,
    mouse_unavailable: bool,
    keyboard_enhanced: bool,
}

impl Terminal {
    fn enter() -> io::Result<Self> {
        terminal::enable_raw_mode()?;
        let mut terminal = Self::default();
        execute!(io::stdout(), EnterAlternateScreen, EnableBracketedPaste)?;
        terminal.keyboard_enhanced = execute!(
            io::stdout(),
            PushKeyboardEnhancementFlags(KeyboardEnhancementFlags::DISAMBIGUATE_ESCAPE_CODES)
        )
        .is_ok();
        Ok(terminal)
    }

    fn update_mouse(&mut self, out: &mut impl Write, enabled: bool) -> io::Result<()> {
        let enabled = enabled && !self.mouse_unavailable;
        if self.mouse != enabled {
            if enabled {
                match execute!(out, EnableMouseCapture) {
                    Err(error) if error.kind() == io::ErrorKind::Unsupported => {
                        self.mouse_unavailable = true;
                        return Ok(());
                    }
                    result => result?,
                }
            } else {
                execute!(out, DisableMouseCapture)?;
            }
            self.mouse = enabled;
        }
        Ok(())
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        let _ = self.update_mouse(&mut io::stdout(), false);
        if self.keyboard_enhanced {
            let _ = execute!(io::stdout(), PopKeyboardEnhancementFlags);
        }
        let _ = execute!(
            io::stdout(),
            DisableBracketedPaste,
            SetAttribute(Attribute::Reset),
            Show,
            LeaveAlternateScreen
        );
        let _ = terminal::disable_raw_mode();
    }
}

fn main() -> ExitCode {
    let mut arguments = env::args_os().skip(1).peekable();
    if arguments
        .peek()
        .is_some_and(|first| first == "--help" || first == "-h")
    {
        println!(
            "Usage: lu [--] [FILE ...]\n       lu --lsp-health [LANGUAGE|PATH]\n       lu --tree-sitter-list\n       lu --tree-sitter-update <LANGUAGE|all>"
        );
        return ExitCode::SUCCESS;
    }
    if arguments.peek().is_some_and(|first| {
        first == "--tree-sitter-list" || first == "--tree-sitter-update" || first == "--lsp-health"
    }) {
        let flag = arguments.next().unwrap();
        let target = arguments.next();
        let result = match (flag.to_str(), target.as_deref(), arguments.next()) {
            (Some("--lsp-health"), target, None) => lsp_health(target),
            (Some("--lsp-health"), _, _) => Err("Usage: lu --lsp-health [LANGUAGE|PATH]".into()),
            (Some("--tree-sitter-list"), None, None) => grammar_cli(None),
            (Some("--tree-sitter-update"), Some(target), None) => target
                .to_str()
                .ok_or_else(|| "Use a UTF-8 grammar name".to_owned())
                .and_then(|target| grammar_cli(Some(target))),
            _ => {
                Err("Usage: lu --tree-sitter-list or lu --tree-sitter-update <LANGUAGE|all>".into())
            }
        };
        return match result {
            Ok(()) => ExitCode::SUCCESS,
            Err(error) => {
                eprintln!("lu: {error}");
                ExitCode::FAILURE
            }
        };
    }
    if arguments.peek().is_some_and(|first| first == "--") {
        arguments.next();
    }
    let paths = arguments.map(PathBuf::from).collect();
    if let Err(error) = run(paths) {
        eprintln!("lu: {error}");
        ExitCode::FAILURE
    } else {
        ExitCode::SUCCESS
    }
}

fn lsp_health(target: Option<&OsStr>) -> Result<(), String> {
    let config = config::Config::load(&config::path())?;
    let languages = &config.languages;
    let current = env::current_dir().map_err(|error| error.to_string())?;
    let (directory, language) = match target {
        None => (current, None),
        Some(target) => {
            if let Some(language) = target.to_str().and_then(|name| languages.rule(name)) {
                (current, Some(language))
            } else {
                let path = app::resolve_path(Path::new(target))?;
                if path.is_dir() {
                    (path, None)
                } else {
                    let rule = languages
                        .identify(&path)
                        .ok_or_else(|| format!("Unknown language for {}", path.display()))?;
                    (
                        path.parent().ok_or("Missing workspace path")?.to_owned(),
                        Some(rule),
                    )
                }
            }
        }
    };
    let mut output = io::stdout().lock();
    if let Some((language, rule)) = language
        && rule.lsp.is_none()
    {
        return writeln!(output, "{language}\tno LSP configured")
            .map_err(|error| error.to_string());
    }
    writeln!(
        output,
        "Language\tStatus\tServer\tCommand\tExecutable or reason\tRoot\tRoot marker"
    )
    .map_err(|error| error.to_string())?;
    for (name, server) in languages
        .lsp_rules()
        .filter(|(name, _)| language.is_none_or(|(selected, _)| selected == *name))
    {
        let (root, marker) = server.root(&directory);
        let marker = marker.unwrap_or("directory fallback");
        if !server.enabled {
            writeln!(
                output,
                "{name}\tdisabled\t-\t-\t-\t{}\t{marker}",
                root.display()
            )
            .map_err(|error| error.to_string())?;
            continue;
        }
        let mut selected = false;
        for profile in &server.servers {
            let (status, executable) = match lsp::resolve_executable(&profile.command[0], root) {
                Ok(path) => {
                    let status = if selected { "available" } else { "selected" };
                    selected = true;
                    (status, path.display().to_string())
                }
                Err(error) => ("missing", error),
            };
            let command =
                serde_json::to_string(&profile.command).map_err(|error| error.to_string())?;
            writeln!(
                output,
                "{name}\t{status}\t{}\t{command}\t{executable}\t{}\t{marker}",
                profile.name,
                root.display()
            )
            .map_err(|error| error.to_string())?;
        }
    }
    Ok(())
}

fn grammar_cli(target: Option<&str>) -> Result<(), String> {
    let config = config::Config::load(&config::path())?;
    let store = Store::new();
    match target {
        Some(target) => store.update(&config.languages, target),
        None => store.list(&config.languages, io::stdout().lock()),
    }
}

fn run(paths: Vec<PathBuf>) -> Result<(), Box<dyn std::error::Error>> {
    if !io::stdin().is_terminal() || !io::stdout().is_terminal() {
        return Err("an interactive terminal is required".into());
    }
    let mut app = App::new(paths)?;
    let mouse_supported = terminal_supports_mouse();
    let mut terminal = Terminal::enter()?;
    let mut output = io::stdout().lock();
    let mut renderer = ui::Renderer::default();
    'editor: while !app.quit {
        app.poll_lsp();
        terminal.update_mouse(&mut output, app.mouse_enabled(mouse_supported))?;
        renderer.draw(&mut output, &mut app)?;
        while app.lsp_active() && !event::poll(Duration::from_millis(25))? {
            if app.poll_lsp() {
                continue 'editor;
            }
        }
        match event::read()? {
            Event::Key(key) if key.kind != KeyEventKind::Release => app.key(key),
            Event::Paste(text) => app.paste(&text),
            Event::Mouse(event) if terminal.mouse => {
                app.mouse(event, renderer.position_at(event.column, event.row))
            }
            Event::Resize(_, _) => app.redraw = true,
            _ => {}
        }
    }
    Ok(())
}

fn terminal_supports_mouse() -> bool {
    let term = env::var("TERM").unwrap_or_default();
    if matches!(term.as_str(), "dumb" | "unknown" | "emacs" | "linux") {
        return false;
    }
    if cfg!(windows) {
        return true;
    }
    if term.is_empty() {
        return false;
    }
    let family = term.split('-').next().unwrap_or_default();
    matches!(
        family,
        "xterm"
            | "tmux"
            | "screen"
            | "rxvt"
            | "alacritty"
            | "wezterm"
            | "foot"
            | "ghostty"
            | "st"
            | "vte"
            | "konsole"
            | "rio"
    ) || Command::new("tput")
        .args(["-T", &term, "kmous"])
        .output()
        .is_ok_and(|capability| capability.status.success() && !capability.stdout.is_empty())
}
