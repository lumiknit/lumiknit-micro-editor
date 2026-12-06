use super::*;

const DEFAULT_CONFIG: &str = include_str!("../../runtime/default-config.toml");

fn table(source: &str) -> toml::Table {
    toml::from_str(source).unwrap()
}

fn compile(user: toml::Table) -> Result<Config, String> {
    let file: ConfigFile = toml::Value::Table(user)
        .try_into()
        .map_err(|error: toml::de::Error| error.to_string())?;
    Config::compile(file, Path::new("config.toml"))
}

#[test]
fn default_config_deserializes_with_every_field() {
    // Missing or unknown fields fail here, so the default file stays complete.
    let file: toml::Table = toml::from_str(DEFAULT_CONFIG).unwrap();
    let parsed: ConfigFile = toml::Value::Table(file).try_into().unwrap();
    let defaults = ConfigFile::default();
    assert_eq!(parsed.theme, defaults.theme);
    assert_eq!(parsed.editor.undo_limit, defaults.editor.undo_limit);
    assert_eq!(parsed.editor.atomic_save, defaults.editor.atomic_save);
    assert_eq!(
        parsed.editor.auto_detect_indent,
        defaults.editor.auto_detect_indent
    );
    assert_eq!(parsed.view.wrap, defaults.view.wrap);
    assert_eq!(parsed.view.gutter.error, defaults.view.gutter.error);
    assert_eq!(parsed.ui.cursor_in, defaults.ui.cursor_in);
    assert_eq!(
        parsed.ui.status_bar_left.len(),
        defaults.ui.status_bar_left.len()
    );
    assert_eq!(
        parsed.ui.status_bar_right.len(),
        defaults.ui.status_bar_right.len()
    );
    assert_eq!(parsed.autocomplete.enabled, defaults.autocomplete.enabled);
    assert_eq!(
        parsed.autocomplete.max_height,
        defaults.autocomplete.max_height
    );
    assert_eq!(parsed.git.enabled, defaults.git.enabled);
    assert_eq!(parsed.finder.preview_wrap, defaults.finder.preview_wrap);
    assert_eq!(parsed.keymap.mount, defaults.keymap.mount);
}

#[test]
fn defaults_come_from_the_default_config() {
    let config = Config::defaults().unwrap();
    assert_eq!(config.settings.editor.undo_limit, 2048);
    assert!(config.settings.editor.atomic_save);
    assert!(config.settings.editor.auto_detect_indent);
    assert_eq!(config.settings.view.gutter.error, "×");
    assert_eq!(config.settings.ui.status_bar_left.len(), 1);
    assert_eq!(config.settings.ui.status_bar_right.len(), 5);
    assert!(config.settings.autocomplete.enabled);
    assert!(!config.settings.finder.preview_wrap);
}

#[test]
fn finder_preview_wrap_can_be_turned_on() {
    let config = compile(table("[finder]\npreview_wrap = true\n")).unwrap();
    assert!(config.settings.finder.preview_wrap);
}

#[test]
fn atomic_save_can_be_turned_off_in_the_editor_table() {
    let config = compile(table("[editor]\natomic_save = false\n")).unwrap();
    assert!(!config.settings.editor.atomic_save);
    assert_eq!(
        config.settings.editor.undo_limit,
        Config::defaults().unwrap().settings.editor.undo_limit
    );
}

#[test]
fn auto_detect_indent_can_be_turned_off_in_the_editor_table() {
    let config = compile(table("[editor]\nauto_detect_indent = false\n")).unwrap();
    assert!(!config.settings.editor.auto_detect_indent);
}

#[test]
fn user_tables_merge_key_by_key_and_arrays_replace() {
    let user = table(
        "[view]\nwrap = false\n[view.gutter]\nerror = \"E\"\n\
         [ui]\nstatus_bar_left = [\"file\"]\n",
    );
    let config = compile(user).unwrap();
    assert!(!config.settings.view.wrap);
    assert_eq!(config.settings.view.gutter.error, "E");
    assert!(config.settings.view.gutter.diff);
    assert_eq!(config.settings.ui.status_bar_left.len(), 1);
    assert_eq!(config.settings.ui.status_bar_right.len(), 5);
}

#[test]
fn merge_replaces_non_table_values() {
    let mut base: toml::Value = toml::from_str("a = { x = 1, y = [1, 2] }").unwrap();
    let over: toml::Value = toml::from_str("a = { y = [3], z = \"s\" }").unwrap();
    merge(&mut base, over);
    let expected: toml::Value = toml::from_str("a = { x = 1, y = [3], z = \"s\" }").unwrap();
    assert_eq!(base, expected);
}

#[test]
fn one_invalid_binding_makes_the_whole_user_config_an_error() {
    let user = table(
        "[keymap.groups.user.any]\n\"ctrl+bogus\" = \"file:save\"\n\"ctrl+j\" = \"file:save\"\n",
    );
    assert!(compile(user).is_err());
}

#[test]
fn theme_files_are_selected_by_name_and_unknown_names_fall_back() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::create_dir(dir.path().join("themes")).unwrap();
    std::fs::write(
        dir.path().join("themes/night.toml"),
        "name = \"night\"\n[file_list]\ndirectory = { fg = \"red\" }\n",
    )
    .unwrap();
    let default = Config::defaults().unwrap().theme;
    let directory = |theme: &Theme| theme.style("file_list.directory");

    let path = dir.path().join("config.toml");
    let source = r#"
    theme = "night"
    [themes]
    includes = ["themes"]
    [themes.day.file_list]
    directory = { fg = "green" }
    "#;
    std::fs::write(&path, source).unwrap();
    let config = Config::load(&path).unwrap();
    assert!(config.theme_error.is_none());
    assert_ne!(directory(&config.theme), directory(&default));
    assert_eq!(
        config.theme.style("file_list.symlink"),
        default.style("file_list.symlink")
    );

    std::fs::write(
        &path,
        source.replace("theme = \"night\"", "theme = \"day\""),
    )
    .unwrap();
    let config = Config::load(&path).unwrap();
    assert!(config.theme_error.is_none());
    assert_ne!(directory(&config.theme), directory(&default));

    std::fs::write(
        &path,
        source.replace("theme = \"night\"", "theme = \"missing\""),
    )
    .unwrap();
    let config = Config::load(&path).unwrap();
    assert!(config.theme_error.is_some());
    assert_eq!(directory(&config.theme), directory(&default));
}

#[test]
fn theme_must_be_a_name_not_a_table() {
    assert!(compile(table("[theme]\n\"keyword\" = { fg = \"red\" }\n")).is_err());
}

#[test]
fn unknown_user_keys_are_errors() {
    let user = table("[view]\nwrapp = false\n");
    assert!(compile(user).is_err());
}
