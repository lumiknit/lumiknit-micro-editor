use super::*;

fn sgr(style: TextStyle, colors: bool) -> String {
    let mut output = Vec::new();
    style.write_sgr(&mut output, colors).unwrap();
    String::from_utf8(output).unwrap()
}

#[test]
fn default_theme_uses_ansi_slots_and_resolves_specific_scopes() {
    let theme = Theme::with_overrides(toml::Table::new()).unwrap();
    assert_eq!(
        sgr(theme.style("keyword.control").unwrap(), true),
        "\x1b[0;1;31m"
    );
    assert_eq!(
        sgr(theme.style("comment.documentation").unwrap(), true),
        "\x1b[0;3;36m"
    );
    assert_eq!(
        sgr(theme.style("type.builtin").unwrap(), true),
        "\x1b[0;1;34m"
    );
    assert_eq!(
        sgr(theme.style("variable.parameter").unwrap(), true),
        "\x1b[0;3m"
    );
    assert_eq!(
        sgr(theme.style("markup.link.url").unwrap(), true),
        "\x1b[0;4;32m"
    );
    assert_eq!(sgr(theme.style("escape").unwrap(), true), "\x1b[0;1;32m");
    assert!(theme.style("punctuation").is_none());
}

#[test]
fn overrides_support_true_color_and_no_color_keeps_decorations() {
    let styles =
        toml::from_str(r##""function" = { fg = "#ddb66a", modifiers = ["underline"] }"##)
            .unwrap();
    let theme = Theme::with_overrides(styles).unwrap();
    let style = theme.style("function.method").unwrap();
    assert_eq!(sgr(style, true), "\x1b[0;4;38;2;221;182;106m");
    assert_eq!(sgr(style, false), "\x1b[0;4m");
}

#[test]
fn grouped_tables_flatten_and_styles_replace_whole() {
    // `[file_list] directory` is the same scope as "file_list.directory". A user style
    // replaces the built-in style entirely, so the default bold is gone.
    let user: toml::Table = toml::from_str(
        "[file_list]\ndirectory = { fg = \"red\" }\n\n[markup]\nlink = { fg = \"cyan\" }\n",
    )
    .unwrap();
    let theme = Theme::with_overrides(user).unwrap();
    assert_eq!(
        sgr(theme.style("file_list.directory").unwrap(), true),
        "\x1b[0;31m"
    );
    assert_eq!(sgr(theme.style("markup.link").unwrap(), true), "\x1b[0;36m");
    // Groups from the built-in file still apply.
    assert!(theme.style("file_list.symlink").is_some());
    // Nested dotted names and grouped tables mean the same thing.
    let dotted: toml::Table =
        toml::from_str("\"file_list.directory\" = { fg = \"red\" }").unwrap();
    let theme = Theme::with_overrides(dotted).unwrap();
    assert_eq!(
        sgr(theme.style("file_list.directory").unwrap(), true),
        "\x1b[0;31m"
    );
}

#[test]
fn underline_shape_and_color_are_written_as_sgr() {
    let styles: toml::Table = toml::from_str(
        "\"keyword\" = { fg = \"red\", underline = { style = \"curl\", color = \"#ff0000\" } }\n\"type\" = { underline = { style = \"dotted\" } }\n",
    )
    .unwrap();
    let theme = Theme::with_overrides(styles).unwrap();
    let keyword = theme.style("keyword").unwrap();
    assert_eq!(sgr(keyword, true), "\x1b[0;4:3;58;2;255;0;0;31m");
    // Without color support the shape stays and the color goes.
    assert_eq!(sgr(keyword, false), "\x1b[0;4:3m");
    assert_eq!(sgr(theme.style("type").unwrap(), true), "\x1b[0;4:4m");
    // The built-in diagnostics underline: errors curl, hints dotted.
    let defaults = Theme::with_overrides(toml::Table::new()).unwrap();
    let error = defaults
        .style("diagnostic.error")
        .unwrap()
        .underline()
        .unwrap();
    assert_eq!(error.shape, UnderlineShape::Curl);
    assert_eq!(error.color, Some(Color::Ansi(1)));
    let hint = defaults
        .style("diagnostic.hint")
        .unwrap()
        .underline()
        .unwrap();
    assert_eq!(hint.shape, UnderlineShape::Dotted);
    assert_eq!(
        sgr(defaults.style("diagnostic.hint").unwrap(), true),
        "\x1b[0;4:4;58;5;8;32m"
    );
}

#[test]
fn unknown_style_keys_are_errors() {
    let user: toml::Table =
        toml::from_str("\"keyword\" = { fg = \"red\", underline = true }").unwrap();
    assert!(Theme::with_overrides(user).is_err());
}

#[test]
fn markdown_capture_aliases_use_markup_styles_and_respect_overrides() {
    let theme = Theme::with_overrides(Default::default()).unwrap();
    for (capture, scope) in [
        ("text.title", "markup.heading"),
        ("text.strong", "markup.bold"),
        ("text.emphasis", "markup.italic"),
        ("text.uri", "markup.link"),
        ("text.literal", "markup.raw.inline"),
    ] {
        assert!(theme.style(capture).is_some());
        assert_eq!(theme.style(capture), theme.style(scope));
    }
    let styles = toml::from_str(r#""text.title" = { fg = "cyan" }"#).unwrap();
    let theme = Theme::with_overrides(styles).unwrap();
    assert_eq!(sgr(theme.style("text.title").unwrap(), true), "\x1b[0;36m");
}

#[test]
fn color_arrays_pick_the_first_supported_foreground_and_background() {
    let source = r##"
        "function" = { fg = ["#ddb66a", 178, "yellow"], bg = [236, "black"], modifiers = ["italic"] }
        "keyword" = { fg = ["red", 178], modifiers = ["bold"] }
        "type" = { fg = ["#446688"], modifiers = ["underline"] }
    "##;
    for (term, colorterm, expected) in [
        (
            "xterm-256color",
            "truecolor",
            "\x1b[0;3;38;2;221;182;106;48;5;236m",
        ),
        ("xterm-256color", "", "\x1b[0;3;38;5;178;48;5;236m"),
        ("xterm", "", "\x1b[0;3;33;40m"),
    ] {
        let depth = ColorDepth::detect(term, colorterm);
        let theme = Theme::with_depth(toml::from_str(source).unwrap(), depth).unwrap();
        assert_eq!(sgr(theme.style("function").unwrap(), true), expected);
        assert_eq!(sgr(theme.style("keyword").unwrap(), true), "\x1b[0;1;31m");
        if depth == ColorDepth::Ansi {
            assert_eq!(sgr(theme.style("type").unwrap(), true), "\x1b[0;4m");
        }
    }
    assert_eq!(
        ColorDepth::detect("xterm-direct", ""),
        ColorDepth::TrueColor
    );
    assert_eq!(ColorDepth::detect("xterm", "24bit"), ColorDepth::TrueColor);
}
