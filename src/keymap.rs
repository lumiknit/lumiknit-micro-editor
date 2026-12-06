use crate::app::commands::{Cmd, find};

mod builtin;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers, MediaKeyCode, ModifierKeyCode};
use serde::Deserialize;
use std::{
    borrow::Cow,
    collections::{BTreeMap, HashMap, HashSet},
    rc::Rc,
    sync::atomic::{AtomicBool, Ordering},
};

/// Whether the terminal reports keys with full detail (kitty keyboard protocol).
/// Set once at startup. Without it, some chords (for example ctrl+shift+p) never
/// reach the editor, so shortcut hints prefer keys that work anyway.
static KEYBOARD_ENHANCED: AtomicBool = AtomicBool::new(false);

pub fn set_keyboard_enhanced(enhanced: bool) {
    KEYBOARD_ENHANCED.store(enhanced, Ordering::Relaxed);
}

fn keyboard_enhanced() -> bool {
    KEYBOARD_ENHANCED.load(Ordering::Relaxed)
}

/// Modifiers that take part in matching. Other bits (caps lock, num lock) are ignored.
const MATCHED_MODIFIERS: KeyModifiers = KeyModifiers::CONTROL
    .union(KeyModifiers::ALT)
    .union(KeyModifiers::SHIFT)
    .union(KeyModifiers::SUPER)
    .union(KeyModifiers::HYPER);

/// Named keys accepted in bindings (case-insensitive). The first name listed for a
/// key code is the canonical name that `lu --keys` writes.
const NAMED_KEYS: &[(&str, KeyCode)] = &[
    ("backspace", KeyCode::Backspace),
    ("enter", KeyCode::Enter),
    ("return", KeyCode::Enter),
    ("left", KeyCode::Left),
    ("right", KeyCode::Right),
    ("up", KeyCode::Up),
    ("down", KeyCode::Down),
    ("home", KeyCode::Home),
    ("end", KeyCode::End),
    ("pageup", KeyCode::PageUp),
    ("pgup", KeyCode::PageUp),
    ("pagedown", KeyCode::PageDown),
    ("pgdn", KeyCode::PageDown),
    ("pgdown", KeyCode::PageDown),
    ("tab", KeyCode::Tab),
    ("backtab", KeyCode::BackTab),
    ("delete", KeyCode::Delete),
    ("del", KeyCode::Delete),
    ("insert", KeyCode::Insert),
    ("ins", KeyCode::Insert),
    ("esc", KeyCode::Esc),
    ("escape", KeyCode::Esc),
    ("capslock", KeyCode::CapsLock),
    ("scrolllock", KeyCode::ScrollLock),
    ("numlock", KeyCode::NumLock),
    ("printscreen", KeyCode::PrintScreen),
    ("pause", KeyCode::Pause),
    ("menu", KeyCode::Menu),
    ("keypadbegin", KeyCode::KeypadBegin),
    ("null", KeyCode::Null),
    ("mediaplay", KeyCode::Media(MediaKeyCode::Play)),
    ("mediapause", KeyCode::Media(MediaKeyCode::Pause)),
    ("mediaplaypause", KeyCode::Media(MediaKeyCode::PlayPause)),
    ("mediareverse", KeyCode::Media(MediaKeyCode::Reverse)),
    ("mediastop", KeyCode::Media(MediaKeyCode::Stop)),
    (
        "mediafastforward",
        KeyCode::Media(MediaKeyCode::FastForward),
    ),
    ("mediarewind", KeyCode::Media(MediaKeyCode::Rewind)),
    ("medianexttrack", KeyCode::Media(MediaKeyCode::TrackNext)),
    (
        "mediaprevtrack",
        KeyCode::Media(MediaKeyCode::TrackPrevious),
    ),
    ("mediarecord", KeyCode::Media(MediaKeyCode::Record)),
    ("volumedown", KeyCode::Media(MediaKeyCode::LowerVolume)),
    ("volumeup", KeyCode::Media(MediaKeyCode::RaiseVolume)),
    ("volumemute", KeyCode::Media(MediaKeyCode::MuteVolume)),
    ("leftshift", KeyCode::Modifier(ModifierKeyCode::LeftShift)),
    (
        "leftcontrol",
        KeyCode::Modifier(ModifierKeyCode::LeftControl),
    ),
    ("leftalt", KeyCode::Modifier(ModifierKeyCode::LeftAlt)),
    ("leftsuper", KeyCode::Modifier(ModifierKeyCode::LeftSuper)),
    ("lefthyper", KeyCode::Modifier(ModifierKeyCode::LeftHyper)),
    ("leftmeta", KeyCode::Modifier(ModifierKeyCode::LeftMeta)),
    ("rightshift", KeyCode::Modifier(ModifierKeyCode::RightShift)),
    (
        "rightcontrol",
        KeyCode::Modifier(ModifierKeyCode::RightControl),
    ),
    ("rightalt", KeyCode::Modifier(ModifierKeyCode::RightAlt)),
    ("rightsuper", KeyCode::Modifier(ModifierKeyCode::RightSuper)),
    ("righthyper", KeyCode::Modifier(ModifierKeyCode::RightHyper)),
    ("rightmeta", KeyCode::Modifier(ModifierKeyCode::RightMeta)),
    (
        "isolevel3shift",
        KeyCode::Modifier(ModifierKeyCode::IsoLevel3Shift),
    ),
    (
        "isolevel5shift",
        KeyCode::Modifier(ModifierKeyCode::IsoLevel5Shift),
    ),
];

/// Punctuation that is awkward to write literally. Other single characters are
/// written as themselves.
const CHAR_NAMES: &[(&str, char)] = &[
    ("space", ' '),
    ("plus", '+'),
    ("minus", '-'),
    ("equal", '='),
    ("comma", ','),
    ("period", '.'),
    ("slash", '/'),
    ("backslash", '\\'),
    ("semicolon", ';'),
    ("quote", '\''),
    ("apostrophe", '\''),
    ("backtick", '`'),
    ("grave", '`'),
    ("leftbracket", '['),
    ("rightbracket", ']'),
];

/// Modifier prefix as written in `lu --keys` (`config_label`) and as shown in hints (`label`).
const MODIFIER_TEXT: [(KeyModifiers, &str, &str); 5] = [
    (KeyModifiers::CONTROL, "ctrl+", "⌃"),
    (KeyModifiers::ALT, "alt+", "⌥"),
    (KeyModifiers::SHIFT, "shift+", "⇧"),
    (KeyModifiers::SUPER, "super+", "⌘"),
    (KeyModifiers::HYPER, "hyper+", "✦"),
];

/// Highest function key accepted in bindings.
const MAX_FUNCTION_KEY: u8 = 35;

/// Space with no modifiers, as a key. Only Space typed in a pending sequence has a
/// meaning beyond its binding (see `Keymap::advance`).
const SPACE: Key = Key(KeyCode::Char(' '), KeyModifiers::NONE);

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Key(KeyCode, KeyModifiers);

impl From<KeyEvent> for Key {
    /// Converts an event into the form bindings are matched against.
    ///
    /// Legacy (non-enhanced) terminals report some keys differently from how
    /// people write them: Ctrl+H arrives as `Char('h')` + CONTROL, while the
    /// Backspace key arrives as `Backspace`, so `ctrl+h` and `backspace` are
    /// separate keys. Tab, Enter and Esc are reported as their own codes, so
    /// ctrl+i, ctrl+m and ctrl+[ cannot be bound on these terminals. Uppercase
    /// letters are lowercased and keep the SHIFT bit that the terminal sets,
    /// so `shift+a` and `A` both match a typed capital A. SHIFT on other
    /// characters is dropped (see `Key::new`).
    fn from(event: KeyEvent) -> Self {
        let code = match event.code {
            KeyCode::Char(ch) if ch.is_ascii_uppercase() => KeyCode::Char(ch.to_ascii_lowercase()),
            code => code,
        };
        Self::new(code, event.modifiers & MATCHED_MODIFIERS)
    }
}

impl Key {
    fn new(code: KeyCode, modifiers: KeyModifiers) -> Self {
        // Terminals disagree on whether SHIFT is reported for shifted punctuation
        // (`|`, `?`, `{`, `:`), and the character itself already says which key it
        // is. So SHIFT is dropped for non-letters on both the binding and the event
        // side. Letters keep it, because `shift+a` and `a` differ.
        let modifiers = match code {
            KeyCode::Char(ch) if !ch.is_ascii_alphabetic() => modifiers - KeyModifiers::SHIFT,
            _ => modifiers,
        };
        if code == KeyCode::BackTab {
            Self(KeyCode::Tab, modifiers | KeyModifiers::SHIFT)
        } else {
            Self(code, modifiers)
        }
    }

    /// The same key with CONTROL toggled: `g` for `ctrl+g`, and back.
    fn ctrl_twin(self) -> Self {
        Self::new(self.0, self.1 ^ KeyModifiers::CONTROL)
    }

    fn is_ctrl(self) -> bool {
        self.1.contains(KeyModifiers::CONTROL)
    }

    fn without_ctrl(self) -> Self {
        Self::new(self.0, self.1 & !KeyModifiers::CONTROL)
    }

    /// Whether the key needs the kitty keyboard protocol to arrive at all. Legacy
    /// terminals send no distinct code for these, so a hint should not show them.
    fn needs_enhancement(self) -> bool {
        let Self(code, modifiers) = self;
        if modifiers.intersects(KeyModifiers::SUPER | KeyModifiers::HYPER) {
            return true;
        }
        match code {
            KeyCode::Char(_) => modifiers.contains(KeyModifiers::CONTROL | KeyModifiers::SHIFT),
            KeyCode::Enter | KeyCode::Backspace => {
                modifiers.intersects(KeyModifiers::CONTROL | KeyModifiers::SHIFT)
            }
            KeyCode::Tab => modifiers.contains(KeyModifiers::CONTROL),
            _ => false,
        }
    }

    /// Parses a key such as `ctrl+shift+p`, `alt+Left`, `ctrl++`, or `f5`.
    fn parse(value: &str) -> Result<Self, String> {
        // The key is the last part. A literal `+` key is written `plus`, or as
        // a trailing `++` (`ctrl++`).
        let (modifier_text, key_text) = if value == "+" {
            ("", "+")
        } else if let Some(modifier_text) = value.strip_suffix("++") {
            (modifier_text, "+")
        } else {
            value.rsplit_once('+').unwrap_or(("", value))
        };
        let mut modifiers = KeyModifiers::NONE;
        for part in modifier_text.split('+').filter(|part| !part.is_empty()) {
            modifiers |= parse_modifier(part)?;
        }
        if key_text.is_empty() {
            return Err(format!("Missing key in {value}"));
        }
        let (code, extra) = parse_key_name(key_text)?;
        Ok(Self::new(code, modifiers | extra))
    }

    /// Canonical text for the key. Parsing this text gives back the same key.
    fn config_label(self) -> String {
        let mut output = String::new();
        for (modifier, name, _) in MODIFIER_TEXT {
            if self.1.contains(modifier) {
                output.push_str(name);
            }
        }
        output.push_str(&key_name(self.0).unwrap_or_else(|| format!("{:?}", self.0)));
        output
    }

    pub(crate) fn label(self) -> String {
        let mut label = String::new();
        for (modifier, _, glyph) in MODIFIER_TEXT {
            if self.1.contains(modifier) {
                label.push_str(glyph);
            }
        }
        match self.0 {
            KeyCode::Char(' ') => label.push_str("Space"),
            KeyCode::Char(ch) => label.push(ch.to_ascii_uppercase()),
            KeyCode::F(number) => label.push_str(&format!("F{number}")),
            KeyCode::Left => label.push('←'),
            KeyCode::Right => label.push('→'),
            KeyCode::Up => label.push('↑'),
            KeyCode::Down => label.push('↓'),
            code @ (KeyCode::Media(_) | KeyCode::Modifier(_)) => {
                label.push_str(&key_name(code).unwrap_or_default())
            }
            code => label.push_str(&format!("{code:?}")),
        }
        label
    }
}

fn parse_modifier(name: &str) -> Result<KeyModifiers, String> {
    Ok(match name.to_ascii_lowercase().as_str() {
        "ctrl" | "control" | "c" => KeyModifiers::CONTROL,
        "alt" | "option" | "opt" | "meta" | "m" => KeyModifiers::ALT,
        "shift" | "s" => KeyModifiers::SHIFT,
        "super" | "cmd" | "command" | "win" | "windows" => KeyModifiers::SUPER,
        "hyper" => KeyModifiers::HYPER,
        _ => return Err(format!("Unknown modifier: {name}")),
    })
}

/// Returns the key code for a key name, plus any modifier the name implies
/// (an uppercase letter means shift).
fn parse_key_name(name: &str) -> Result<(KeyCode, KeyModifiers), String> {
    let lower = name.to_ascii_lowercase();
    if let Some((_, code)) = NAMED_KEYS.iter().find(|(alias, _)| *alias == lower) {
        return Ok((*code, KeyModifiers::NONE));
    }
    if let Some((_, ch)) = CHAR_NAMES.iter().find(|(alias, _)| *alias == lower) {
        return Ok((KeyCode::Char(*ch), KeyModifiers::NONE));
    }
    if let Some(digits) = lower.strip_prefix('f')
        && !digits.is_empty()
        && digits.bytes().all(|byte| byte.is_ascii_digit())
    {
        let number = digits
            .parse::<u8>()
            .ok()
            .filter(|number| (1..=MAX_FUNCTION_KEY).contains(number))
            .ok_or_else(|| format!("Unknown key: {name}"))?;
        return Ok((KeyCode::F(number), KeyModifiers::NONE));
    }
    let mut chars = name.chars();
    if let (Some(ch), None) = (chars.next(), chars.next())
        && !ch.is_control()
        && !ch.is_whitespace()
    {
        // Events for uppercase letters carry SHIFT, so `A` means shift+a.
        return Ok(if ch.is_ascii_uppercase() {
            (KeyCode::Char(ch.to_ascii_lowercase()), KeyModifiers::SHIFT)
        } else {
            (KeyCode::Char(ch), KeyModifiers::NONE)
        });
    }
    Err(format!("Unknown key: {name}"))
}

/// Canonical name for a key code, as accepted by `parse_key_name`.
fn key_name(code: KeyCode) -> Option<String> {
    Some(match code {
        KeyCode::Char(' ') => "space".into(),
        KeyCode::Char('+') => "plus".into(),
        KeyCode::Char('-') => "minus".into(),
        KeyCode::Char(ch) => ch.to_string(),
        KeyCode::F(number) => format!("f{number}"),
        code => NAMED_KEYS
            .iter()
            .find(|(_, named)| *named == code)?
            .0
            .into(),
    })
}

/// Whether the child `key` of `siblings` is shared with its ctrl twin in this scope: both
/// run the same non-empty commands, so they show as one entry. Hint-only prefixes never match.
fn is_shared(siblings: &HashMap<Key, Prefix>, key: Key, selected: bool) -> bool {
    siblings
        .get(&key)
        .and_then(|node| node.action(selected))
        .map(Action::commands)
        .is_some_and(|commands| {
            !commands.is_empty()
                && siblings
                    .get(&key.ctrl_twin())
                    .and_then(|twin| twin.action(selected))
                    .is_some_and(|action| action.commands() == commands)
        })
}

/// A key as shown in hints and shortcuts (`label`), or as written in `lu --keys`
/// (`config_label`). A key shared with its ctrl twin names both forms in one entry:
/// `(⌃)g` or `(ctrl+)g`.
fn twin_form(key: Key, shared: bool, twin_prefix: &str, text: fn(Key) -> String) -> String {
    if shared {
        format!("{twin_prefix}{}", text(key.without_ctrl()))
    } else {
        text(key)
    }
}

/// Character a key event inserts as text, if any. Shift is ignored because it
/// only changes the letter's case. CONTROL+ALT counts as text too: AltGr is
/// reported that way on Windows and on some European layouts. Bindings are
/// checked before this, so a bound chord never types a character.
pub fn text_input_char(event: &KeyEvent) -> Option<char> {
    let KeyCode::Char(ch) = event.code else {
        return None;
    };
    if ch.is_control() {
        return None;
    }
    let modifiers = event.modifiers - KeyModifiers::SHIFT;
    (modifiers.is_empty() || modifiers == KeyModifiers::CONTROL | KeyModifiers::ALT).then_some(ch)
}

/// Value of a `"keys" = ...` entry in an `any` or `range` table: one command id,
/// or an array of ids that run in order.
#[derive(Clone, Deserialize)]
#[serde(untagged)]
pub enum BindingValue {
    One(String),
    Many(Vec<String>),
}

impl BindingValue {
    fn names(&self) -> Vec<&str> {
        match self {
            Self::One(name) => vec![name.as_str()],
            Self::Many(names) => names.iter().map(String::as_str).collect(),
        }
    }
}

/// Selection scope of a binding: `any` applies to every selection, `range` only
/// when text is selected.
#[derive(Clone, Copy)]
enum Scope {
    Any,
    Range,
}

/// One keymap group: the `[any]` and `[range]` tables. Built-in groups and user groups
/// (`[keymap.groups.NAME]`) use this same format.
#[derive(Clone, Default, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct KeyTables {
    #[serde(default)]
    any: BTreeMap<String, BindingValue>,
    #[serde(default)]
    range: BTreeMap<String, BindingValue>,
}

impl KeyTables {
    /// Binds every entry, later entries replacing earlier ones per key and scope.
    /// Returns one message for each entry that could not be bound.
    fn bind_into(&self, root: &mut BindingNode, group: &Rc<str>) -> Vec<String> {
        let mut errors = Vec::new();
        for (scope, table) in [(Scope::Any, &self.any), (Scope::Range, &self.range)] {
            for (keys, value) in table {
                let commands = value
                    .names()
                    .into_iter()
                    .map(find)
                    .collect::<Result<Vec<_>, _>>();
                let result = commands.and_then(|commands| root.bind(keys, scope, &commands, group));
                if let Err(error) = result {
                    errors.push(format!("Key binding {keys}: {error}"));
                }
            }
        }
        errors
    }
}

/// The `[keymap]` section. `mount` lists groups in the order they apply. `groups` holds
/// user groups (`[keymap.groups.NAME]`), which merge over the built-in group of the same
/// name, key by key.
#[derive(Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct KeymapConfig {
    pub mount: Vec<String>,
    pub groups: BTreeMap<String, KeyTables>,
}

impl Default for KeymapConfig {
    fn default() -> Self {
        Self {
            mount: vec!["alty".into(), "core".into(), "user".into()],
            groups: BTreeMap::new(),
        }
    }
}

/// Built-in groups by name.
const BUILTIN_GROUPS: &[(&str, &builtin::Group)] =
    &[("core", &builtin::CORE), ("alty", &builtin::ALTY)];

/// Always mountable, and empty unless the user fills `[keymap.groups.user]`.
const USER_GROUP: &str = "user";

/// Commands bound to one key in one scope, and the group that bound them.
#[derive(Clone)]
struct Binding {
    commands: Vec<Cmd>,
    group: Rc<str>,
}

#[derive(Default)]
struct BindingNode {
    children: HashMap<Key, BindingNode>,
    /// Indexed by `Scope as usize`. A binding with no commands unbinds the key in that scope.
    bindings: [Option<Binding>; 2],
}

impl BindingNode {
    fn bind(
        &mut self,
        keys: &str,
        scope: Scope,
        commands: &[Cmd],
        group: &Rc<str>,
    ) -> Result<(), String> {
        // Parse every key before touching the tree, so a bad key adds nothing.
        let keys = keys
            .split_whitespace()
            .map(Key::parse)
            .collect::<Result<Vec<_>, _>>()?;
        if keys.is_empty() {
            return Err("Binding has no keys".into());
        }
        let mut node = self;
        for key in keys {
            node = node.children.entry(key).or_default();
        }
        node.bindings[scope as usize] = Some(Binding {
            commands: commands.to_vec(),
            group: Rc::clone(group),
        });
        Ok(())
    }

    fn compile(self) -> Prefix {
        let children: HashMap<_, _> = self
            .children
            .into_iter()
            .map(|(key, child)| (key, child.compile()))
            .collect();
        let twins = [false, true].map(|selected| {
            children
                .keys()
                .copied()
                .filter(|&key| is_shared(&children, key, selected))
                .collect::<HashSet<_>>()
        });
        // Indexed by `selected`. A range binding wins over an any binding.
        let actions = [false, true].map(|selected| {
            let scoped = if selected {
                self.bindings[Scope::Range as usize]
                    .as_ref()
                    .or(self.bindings[Scope::Any as usize].as_ref())
            } else {
                self.bindings[Scope::Any as usize].as_ref()
            };
            let source = scoped.map(|binding| Rc::clone(&binding.group));
            let commands: Option<Rc<[Cmd]>> = scoped
                .filter(|binding| !binding.commands.is_empty())
                .map(|binding| Rc::from(binding.commands.as_slice()));
            let mut hints: Vec<_> = children
                .iter()
                .filter_map(|(key, child)| {
                    let action = child.action(selected)?;
                    let shared = twins[usize::from(selected)].contains(key);
                    // The ctrl form of a shared key is listed with its plain key only.
                    if shared && key.is_ctrl() {
                        return None;
                    }
                    let name = action
                        .commands()
                        .first()
                        .map_or_else(|| Cow::Borrowed("…"), |&command| command.label());
                    Some(format!(
                        "{}  {name}",
                        twin_form(*key, shared, "(⌃)", Key::label)
                    ))
                })
                .collect();
            hints.sort_unstable();
            if !hints.is_empty()
                && let Some(commands) = &commands
            {
                hints.push(format!("Space  {}", commands[0].label()));
            }
            let hints = (!hints.is_empty()).then(|| Rc::from(hints));
            (commands.is_some() || hints.is_some()).then_some(Action {
                commands,
                hints,
                source,
            })
        });
        Prefix(Rc::new(Node {
            children,
            actions,
            twins,
        }))
    }
}

struct Node {
    children: HashMap<Key, Prefix>,
    actions: [Option<Action>; 2],
    /// Indexed by `selected`. The children whose ctrl twin runs the same commands. Computed
    /// once here, so hints, bindings and shortcuts all agree on which keys are shared.
    twins: [HashSet<Key>; 2],
}

impl Node {
    /// Whether child `key` is shared with its ctrl twin in this scope.
    fn twin_shared(&self, key: Key, selected: bool) -> bool {
        self.twins[usize::from(selected)].contains(&key)
    }

    /// The node that Space leads to from this prefix: a leaf running the prefix key's own
    /// commands, in each scope where it has any. `None` when the prefix is not bound itself.
    fn space_leaf(&self) -> Option<Prefix> {
        let actions = [0, 1].map(|index| {
            self.actions[index]
                .as_ref()
                .filter(|action| !action.commands().is_empty())
                .map(|action| Action {
                    commands: action.commands.clone(),
                    hints: None,
                    source: action.source.clone(),
                })
        });
        actions.iter().any(Option::is_some).then(|| {
            Prefix(Rc::new(Node {
                children: HashMap::new(),
                actions,
                twins: Default::default(),
            }))
        })
    }
}

#[derive(Clone)]
pub struct Prefix(Rc<Node>);

impl Prefix {
    pub fn action(&self, selected: bool) -> Option<&Action> {
        self.0.actions[usize::from(selected)].as_ref()
    }

    /// `parent` is the node that holds the last key of `keys`, so its twin flags apply.
    fn collect_bindings(
        &self,
        keys: &mut Vec<Key>,
        rows: &mut BTreeMap<(String, bool), Bound>,
        parent: Option<&Node>,
    ) {
        for selected in [false, true] {
            if let Some(action) = self.action(selected)
                && !action.commands().is_empty()
            {
                let last = keys.last().copied();
                let shared = parent
                    .zip(last)
                    .is_some_and(|(node, key)| node.twin_shared(key, selected));
                // The ctrl form of a shared key is listed with its plain key only.
                let ctrl_form = shared && last.is_some_and(Key::is_ctrl);
                if !ctrl_form {
                    let mut name = keys
                        .iter()
                        .enumerate()
                        .map(|(index, &key)| {
                            let shared = shared && index + 1 == keys.len();
                            twin_form(key, shared, "(ctrl+)", Key::config_label)
                        })
                        .collect::<Vec<_>>()
                        .join(" ");
                    if action.hints.is_some() {
                        name.push_str(" space");
                    }
                    let group = action.source.clone().unwrap_or_else(|| Rc::from(""));
                    rows.insert(
                        (name, selected),
                        Bound {
                            commands: action.commands().to_vec(),
                            group,
                        },
                    );
                }
            }
        }
        for (&key, child) in &self.0.children {
            keys.push(key);
            child.collect_bindings(keys, rows, Some(&self.0));
            keys.pop();
        }
    }

    /// `parent` is the node that holds the last key of `keys`, as in `collect_bindings`.
    fn collect_shortcuts(
        &self,
        keys: &mut Vec<Key>,
        selected: bool,
        enhanced: bool,
        best: &mut HashMap<Cmd, Rank>,
        parent: Option<&Node>,
    ) {
        if let Some(action) = self.action(selected)
            && let [command] = action.commands()
        {
            let confirm = action.hints.is_some();
            let last = keys.last().copied();
            let shared = parent
                .zip(last)
                .is_some_and(|(node, key)| node.twin_shared(key, selected));
            let unreachable = !enhanced && keys.iter().any(|key| key.needs_enhancement());
            let function_key = keys.iter().any(|key| matches!(key.0, KeyCode::F(_)));
            let mut label = keys
                .iter()
                .enumerate()
                .map(|(index, &key)| {
                    let shared = shared && index + 1 == keys.len();
                    twin_form(key, shared, "(⌃)", Key::label)
                })
                .collect::<Vec<_>>()
                .join(" ");
            if confirm {
                label.push_str(" Space");
            }
            let rank = (
                unreachable,
                keys.len() + usize::from(confirm),
                function_key,
                label,
            );
            if best.get(command).is_none_or(|previous| rank < *previous) {
                best.insert(*command, rank);
            }
        }
        for (&key, child) in &self.0.children {
            keys.push(key);
            child.collect_shortcuts(keys, selected, enhanced, best, Some(&self.0));
            keys.pop();
        }
    }
}

/// Shortcut preference, lowest first: keys that arrive on this terminal, then
/// fewer keys, then function keys last, then the label.
type Rank = (bool, usize, bool, String);

pub struct Keymap {
    root: Prefix,
    /// Indexed by `[keyboard_enhanced][selected]`.
    shortcuts: [[HashMap<Cmd, String>; 2]; 2],
}

pub struct Action {
    commands: Option<Rc<[Cmd]>>,
    pub hints: Option<Rc<[String]>>,
    /// Group that bound `commands`.
    source: Option<Rc<str>>,
}

/// One effective binding as reported by `lu --keys`.
pub struct Bound {
    pub commands: Vec<Cmd>,
    /// Name of the group that bound the keys. Empty for a sequence prefix.
    pub group: Rc<str>,
}

impl Action {
    pub fn commands(&self) -> &[Cmd] {
        self.commands.as_deref().unwrap_or_default()
    }
}

impl Keymap {
    /// Builds the keymap by binding the mounted groups in order. A later group replaces
    /// an earlier one per key and scope. Any bad entry or unknown group is an error, so the
    /// caller can fall back to the defaults as a whole.
    pub fn compile(config: &KeymapConfig) -> Result<Self, String> {
        let mut root = BindingNode::default();
        for name in &config.mount {
            let builtin = BUILTIN_GROUPS
                .iter()
                .find(|(known, _)| *known == name.as_str());
            let user = config.groups.get(name);
            if builtin.is_none() && user.is_none() && name != USER_GROUP {
                return Err(format!("Unknown keymap group: {name}"));
            }
            let group: Rc<str> = Rc::from(name.as_str());
            // The built-in group comes first, so the user's group merges over it per key.
            if let Some((_, source)) = builtin {
                let errors: Vec<String> = [(Scope::Any, source.any), (Scope::Range, source.range)]
                    .into_iter()
                    .flat_map(|(scope, table)| table.iter().map(move |entry| (scope, entry)))
                    .filter_map(|(scope, &(keys, commands))| {
                        root.bind(keys, scope, commands, &group)
                            .err()
                            .map(|error| format!("Key binding {keys}: {error}"))
                    })
                    .collect();
                if !errors.is_empty() {
                    return Err(format!("Built-in keymap {name}: {}", errors.join("; ")));
                }
            }
            if let Some(tables) = user {
                let errors = tables.bind_into(&mut root, &group);
                if !errors.is_empty() {
                    return Err(format!("Keymap group {name}: {}", errors.join("; ")));
                }
            }
        }
        let root = root.compile();
        let shortcuts = [false, true].map(|enhanced| {
            [false, true].map(|selected| {
                let mut best: HashMap<Cmd, Rank> = HashMap::new();
                root.collect_shortcuts(&mut Vec::new(), selected, enhanced, &mut best, None);
                best.into_iter()
                    .map(|(command, (_, _, _, label))| (command, label))
                    .collect()
            })
        });
        Ok(Self { root, shortcuts })
    }

    pub fn shortcut(&self, command: Cmd, selected: bool) -> Option<&str> {
        self.shortcuts[usize::from(keyboard_enhanced())][usize::from(selected)]
            .get(&command)
            .map(String::as_str)
    }

    pub fn input_commands(&self, key: Key, selected: bool) -> Option<&[Cmd]> {
        let node = self.root.0.children.get(&key)?;
        Some(node.action(selected)?.commands())
    }

    /// The node `key` leads to from `prefix` (the root when `None`). In a pending sequence,
    /// Space with no binding of its own runs the prefix key's own command, when it has one.
    pub fn advance(&self, prefix: Option<&Prefix>, key: Key) -> Option<Prefix> {
        let node = &prefix.unwrap_or(&self.root).0;
        if let Some(next) = node.children.get(&key) {
            return Some(next.clone());
        }
        if prefix.is_some() && key == SPACE {
            return node.space_leaf();
        }
        None
    }

    pub fn bindings(&self) -> BTreeMap<(String, bool), Bound> {
        let mut rows = BTreeMap::new();
        self.root.collect_bindings(&mut Vec::new(), &mut rows, None);
        rows
    }
}

#[cfg(test)]
mod tests;
