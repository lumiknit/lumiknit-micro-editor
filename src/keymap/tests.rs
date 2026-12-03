use super::*;

fn modifier_sets() -> [KeyModifiers; 7] {
    [
        KeyModifiers::NONE,
        KeyModifiers::CONTROL,
        KeyModifiers::ALT,
        KeyModifiers::SHIFT,
        KeyModifiers::CONTROL | KeyModifiers::ALT,
        KeyModifiers::CONTROL | KeyModifiers::SHIFT,
        KeyModifiers::SUPER | KeyModifiers::HYPER | KeyModifiers::ALT,
    ]
}

#[test]
fn labels_round_trip_through_parse() {
    let mut codes: Vec<KeyCode> = NAMED_KEYS.iter().map(|(_, code)| *code).collect();
    codes.extend((1..=MAX_FUNCTION_KEY).map(KeyCode::F));
    codes.extend(
        ('a'..='z')
            .chain('0'..='9')
            .chain(" !\"#$%&'()*+,-./:;<=>?@[\\]^_`{|}~".chars())
            .map(KeyCode::Char),
    );
    for code in codes {
        for modifiers in modifier_sets() {
            let key = Key::new(code, modifiers);
            let label = key.config_label();
            let parsed = Key::parse(&label).unwrap_or_else(|error| panic!("{label}: {error}"));
            assert_eq!(parsed, key, "label {label}");
        }
    }
}

#[test]
fn parses_names_and_plus() {
    let parse = |text| Key::parse(text).unwrap();
    assert_eq!(parse("+"), Key::new(KeyCode::Char('+'), KeyModifiers::NONE));
    assert_eq!(parse("plus"), parse("+"));
    assert_eq!(parse("ctrl++"), parse("ctrl+plus"));
    assert_eq!(parse("ctrl+shift++"), parse("ctrl+shift+plus"));
    assert_eq!(parse("CTRL+Minus"), parse("ctrl+-"));
    assert_eq!(parse("option+return"), parse("alt+enter"));
    assert_eq!(parse("cmd+x"), parse("super+x"));
    assert_eq!(parse("pgdn"), parse("pagedown"));
    assert_eq!(parse("f12"), Key::new(KeyCode::F(12), KeyModifiers::NONE));
    assert_eq!(parse("backtab"), parse("shift+tab"));
    assert!(Key::parse("ctrl+").is_err());
    assert!(Key::parse("f0").is_err());
    assert!(Key::parse("f99").is_err());
    assert!(Key::parse("bogus").is_err());
    assert!(Key::parse("bogus+a").is_err());
}

#[test]
fn shifted_punctuation_matches_without_shift() {
    let event = |code, modifiers| Key::from(KeyEvent::new(code, modifiers));
    assert_eq!(
        event(KeyCode::Char('|'), KeyModifiers::SHIFT),
        Key::parse("|").unwrap()
    );
    assert_eq!(
        Key::parse("ctrl+shift+|").unwrap(),
        Key::parse("ctrl+|").unwrap()
    );
    assert_eq!(
        event(
            KeyCode::Char('?'),
            KeyModifiers::CONTROL | KeyModifiers::SHIFT
        ),
        Key::parse("ctrl+?").unwrap()
    );
    assert_eq!(
        event(KeyCode::Char('?'), KeyModifiers::CONTROL),
        Key::parse("ctrl+?").unwrap()
    );
    // Letters keep their shift semantics.
    assert_ne!(Key::parse("alt+a").unwrap(), Key::parse("alt+A").unwrap());
}

/// Compiles the built-in mounts plus `user` as the `[any]`/`[range]` tables of the
/// user group. Mounts are `core` and `user`, so `core` bindings apply too.
fn user_keymap(user: &str) -> Keymap {
    let mut groups = BTreeMap::new();
    groups.insert("user".to_owned(), toml::from_str(user).unwrap());
    let config = KeymapConfig {
        mount: vec!["core".into(), "user".into()],
        groups,
    };
    Keymap::compile(&config).unwrap()
}

#[test]
fn default_pipe_binding_matches_shifted_bar() {
    let keymap = user_keymap("");
    // ctrl+| is a top-level key. Its shifted-bar event matches it.
    let event = KeyEvent::new(
        KeyCode::Char('|'),
        KeyModifiers::CONTROL | KeyModifiers::SHIFT,
    );
    let action = keymap
        .advance(None, Key::from(event))
        .and_then(|pipe| pipe.action(false).map(|action| action.commands().to_vec()));
    assert!(action.is_some_and(|commands| commands == [find("shell:pipe").unwrap()]));
}

#[test]
fn goto_prefix_binds_plain_and_ctrl_keys_to_the_same_commands() {
    let keymap = user_keymap("");
    let command = |sequence: &str| {
        let mut prefix = None;
        for text in sequence.split_whitespace() {
            prefix = keymap.advance(prefix.as_ref(), Key::parse(text).unwrap());
        }
        prefix.and_then(|node| node.action(false).map(|action| action.commands().to_vec()))
    };
    assert!(command("ctrl+g g") == Some(vec![find("nav:goto_line").unwrap()]));
    assert!(command("ctrl+g ctrl+g") == command("ctrl+g g"));
    assert!(command("ctrl+g h") == Some(vec![find("nav:line_start").unwrap()]));
    assert!(command("ctrl+g ctrl+h") == command("ctrl+g h"));
    assert!(command("ctrl+g |") == Some(vec![find("nav:goto_column").unwrap()]));
    assert!(command("ctrl+t 3") == Some(vec![find("pane:split_side_by_side").unwrap()]));
    assert!(command("ctrl+t c") == Some(vec![find("edit:copy_pos").unwrap()]));
    assert!(command("ctrl+t ctrl+c") == command("ctrl+t c"));
    assert!(command("ctrl+l =") == Some(vec![find("edit:format").unwrap()]));
    // The old ctrl+g window and pipe keys are gone.
    assert!(command("ctrl+g 3").is_none());
    assert!(command("ctrl+g /").is_none());
}

#[test]
fn shared_ctrl_twins_show_as_one_entry() {
    let keymap = user_keymap("");
    let goto = keymap.advance(None, Key::parse("ctrl+g").unwrap()).unwrap();
    let hints = goto.action(false).unwrap().hints.clone().unwrap();
    assert!(hints.iter().any(|hint| hint.starts_with("(⌃)G  ")));
    assert!(!hints.iter().any(|hint| hint.starts_with("⌃G  ")));
    // The shortcut names the prefix and the collapsed key.
    assert_eq!(
        keymap.shortcut(find("nav:goto_line").unwrap(), false),
        Some("⌃G (⌃)G")
    );
    let rows = keymap.bindings();
    assert!(rows.contains_key(&("ctrl+g (ctrl+)g".to_owned(), false)));
    assert!(!rows.contains_key(&("ctrl+g ctrl+g".to_owned(), false)));
}

#[test]
fn prefix_with_its_own_command_hints_space() {
    // A prefix key that is bound runs its command on Space, shown as `Space  <label>`.
    let keymap = user_keymap("[any]\n\"ctrl+j\" = \"file:save\"\n\"ctrl+j g\" = \"file:open\"");
    let prefix = keymap.advance(None, Key::parse("ctrl+j").unwrap()).unwrap();
    assert!(
        prefix
            .action(false)
            .is_some_and(|action| action.commands() == [find("file:save").unwrap()])
    );
    let hints = prefix.action(false).and_then(|action| action.hints.clone());
    assert!(hints.is_some_and(|hints| hints.iter().any(|hint| hint == "Space  File: Save")));
}

#[test]
fn space_in_a_prefix_runs_the_prefix_own_command() {
    let keymap = user_keymap(
        "[any]\n\"ctrl+j\" = \"file:save\"\n\"ctrl+j g\" = \"file:open\"\n\"ctrl+k\" = \"file:save\"\n\"ctrl+k space\" = \"edit:copy\"\n\"f11 g\" = \"file:open\"",
    );
    let space = Key::parse("space").unwrap();
    let commands = |node: &Prefix| node.action(false).map(|action| action.commands().to_vec());
    // A bound prefix with no Space binding of its own: Space runs the prefix command.
    let prefix = keymap.advance(None, Key::parse("ctrl+j").unwrap()).unwrap();
    let next = keymap.advance(Some(&prefix), space).unwrap();
    assert!(commands(&next) == Some(vec![find("file:save").unwrap()]));
    assert!(
        next.action(false)
            .is_some_and(|action| action.hints.is_none())
    );
    // A Space binding of its own wins over the prefix command.
    let prefix = keymap.advance(None, Key::parse("ctrl+k").unwrap()).unwrap();
    let next = keymap.advance(Some(&prefix), space).unwrap();
    assert!(commands(&next) == Some(vec![find("edit:copy").unwrap()]));
    // A prefix without its own command has no Space, and Space at the top level is not a prefix key.
    let bare = keymap.advance(None, Key::parse("f11").unwrap()).unwrap();
    assert!(keymap.advance(Some(&bare), space).is_none());
    assert!(keymap.advance(None, space).is_none());
}

#[test]
fn binding_value_is_one_command_or_a_sequence() {
    let keymap = user_keymap(
        "[any]\n\"ctrl+j\" = \"file:save\"\n\"ctrl+k\" = [\"nav:line_start\", \"edit:cut\"]",
    );
    let commands_of = |text| {
        keymap
            .advance(None, Key::parse(text).unwrap())
            .and_then(|prefix| {
                prefix
                    .action(false)
                    .map(|action| action.commands().to_vec())
            })
            .unwrap()
    };
    assert!(commands_of("ctrl+j") == [find("file:save").unwrap()]);
    assert!(commands_of("ctrl+k") == [find("nav:line_start").unwrap(), find("edit:cut").unwrap()]);
}

#[test]
fn uppercase_letter_means_shift() {
    assert_eq!(
        Key::parse("alt+A").unwrap(),
        Key::parse("alt+shift+a").unwrap()
    );
    assert_eq!(Key::parse("A").unwrap(), Key::parse("shift+a").unwrap());
    let event = KeyEvent::new(KeyCode::Char('A'), KeyModifiers::SHIFT | KeyModifiers::ALT);
    assert_eq!(Key::from(event), Key::parse("alt+shift+a").unwrap());
}

#[test]
fn text_input_accepts_altgr_and_shift_only() {
    let ev = |ch, modifiers| KeyEvent::new(KeyCode::Char(ch), modifiers);
    assert_eq!(text_input_char(&ev('a', KeyModifiers::NONE)), Some('a'));
    assert_eq!(text_input_char(&ev('A', KeyModifiers::SHIFT)), Some('A'));
    assert_eq!(
        text_input_char(&ev('@', KeyModifiers::CONTROL | KeyModifiers::ALT)),
        Some('@')
    );
    assert_eq!(text_input_char(&ev('a', KeyModifiers::CONTROL)), None);
    assert_eq!(text_input_char(&ev('a', KeyModifiers::ALT)), None);
    assert_eq!(text_input_char(&ev('\n', KeyModifiers::NONE)), None);
    assert_eq!(
        text_input_char(&KeyEvent::new(KeyCode::Left, KeyModifiers::NONE)),
        None
    );
}

#[test]
fn bad_user_bindings_are_errors_that_name_every_bad_entry() {
    // One bad entry rejects the whole config, so no partial keymap is used.
    let mut groups = BTreeMap::new();
    groups.insert(
        "user".to_owned(),
        toml::from_str::<KeyTables>(
            "[any]\n\"ctrl+bogus\" = \"file:save\"\n\"ctrl+u\" = \"no:such-command\"\n\"ctrl+j\" = \"file:save\"",
        )
        .unwrap(),
    );
    let config = KeymapConfig {
        mount: vec!["core".into(), "user".into()],
        groups,
    };
    let error = Keymap::compile(&config).err().unwrap();
    assert!(
        error.contains("ctrl+bogus") && error.contains("ctrl+u"),
        "{error}"
    );
}

#[test]
fn user_entries_override_per_scope_and_empty_array_unbinds() {
    // Overrides the default `ctrl+c` (edit:copy) for selections only, and unbinds
    // `ctrl+x` (edit:cut) in both scopes.
    let keymap = user_keymap("[any]\n\"ctrl+x\" = []\n[range]\n\"ctrl+c\" = \"file:save\"");
    let action = |text, selected| {
        keymap
            .advance(None, Key::parse(text).unwrap())
            .and_then(|prefix| {
                prefix
                    .action(selected)
                    .map(|action| action.commands().to_vec())
            })
    };
    assert!(action("ctrl+c", false) == Some(vec![find("edit:copy").unwrap()]));
    assert!(action("ctrl+c", true) == Some(vec![find("file:save").unwrap()]));
    assert!(action("ctrl+x", false).is_none());
    assert!(action("ctrl+x", true).is_none());
}

#[test]
fn user_group_merges_over_builtin_group_of_the_same_name() {
    // `core` binds ctrl+s to file:save. The user's `core` group rebinds ctrl+s only.
    let mut groups = BTreeMap::new();
    groups.insert(
        "core".to_owned(),
        toml::from_str::<KeyTables>("[any]\n\"ctrl+s\" = \"file:open\"").unwrap(),
    );
    let config = KeymapConfig {
        mount: vec!["core".into()],
        groups,
    };
    let keymap = Keymap::compile(&config).unwrap();
    let ctrl_s = Key::parse("ctrl+s").unwrap();
    let commands = keymap.advance(None, ctrl_s).and_then(|prefix| {
        prefix
            .action(false)
            .map(|action| action.commands().to_vec())
    });
    assert!(commands == Some(vec![find("file:open").unwrap()]));
    // The other core binding is still there.
    assert!(
        keymap
            .advance(None, Key::parse("ctrl+q").unwrap())
            .is_some()
    );
}

#[test]
fn later_mounts_override_earlier_ones_and_unknown_groups_are_errors() {
    // `alty` binds alt+s to file:save and is mounted, so the key is bound. An unknown
    // mount name is an error, and `user` is accepted without a definition.
    let config = KeymapConfig {
        mount: vec!["alty".into(), "nope".into(), "user".into()],
        groups: BTreeMap::new(),
    };
    let error = Keymap::compile(&config).err().unwrap();
    assert_eq!(error, "Unknown keymap group: nope");
    let config = KeymapConfig {
        mount: vec!["alty".into(), "user".into()],
        groups: BTreeMap::new(),
    };
    let keymap = Keymap::compile(&config).unwrap();
    let alt_s = keymap.advance(None, Key::parse("alt+s").unwrap()).unwrap();
    assert!(alt_s.action(false).is_some());
}

#[test]
fn default_mounts_bind_the_built_in_groups() {
    let config: KeymapConfig = toml::from_str("mount = [\"alty\", \"core\", \"user\"]").unwrap();
    assert!(Keymap::compile(&config).is_ok());
}

#[test]
fn alty_group_binds_alt_keys_and_shift_variants() {
    let config: KeymapConfig = toml::from_str("mount = [\"alty\"]").unwrap();
    let keymap = Keymap::compile(&config).unwrap();
    let commands = |text: &str, selected| {
        keymap
            .advance(None, Key::parse(text).unwrap())
            .and_then(|prefix| {
                prefix
                    .action(selected)
                    .map(|action| action.commands().to_vec())
            })
    };
    assert!(commands("alt+h", false) == Some(vec![find("nav:left").unwrap()]));
    assert!(commands("alt+shift+h", false) == Some(vec![find("edit:select_left").unwrap()]));
    assert!(commands("alt+y", false) == Some(vec![find("nav:smart_line_start").unwrap()]));
    assert!(commands("alt+;", false) == Some(vec![find("edit:complete_or_accept").unwrap()]));
    assert!(commands("alt+shift+a", false) == Some(vec![find("edit:select_all").unwrap()]));
    assert!(commands("ctrl+j", false) == Some(vec![find("shell:run_selection").unwrap()]));
    // The group name is recorded for `lu --keys`.
    let bound = keymap.bindings();
    let row = bound.get(&("alt+h".to_owned(), false)).unwrap();
    assert_eq!(row.group.as_ref(), "alty");
}
