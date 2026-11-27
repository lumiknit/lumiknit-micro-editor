use crate::buffer::Direction;
use crossterm::event::{KeyCode, KeyEvent, KeyModifiers};
use serde::Deserialize;
use std::{collections::HashMap, rc::Rc};

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct Key(KeyCode, KeyModifiers);

impl From<KeyEvent> for Key {
    fn from(event: KeyEvent) -> Self {
        let code = match event.code {
            KeyCode::Char(ch) if ch.is_ascii_uppercase() => KeyCode::Char(ch.to_ascii_lowercase()),
            code => code,
        };
        Self::new(
            code,
            event.modifiers
                & (KeyModifiers::CONTROL
                    | KeyModifiers::ALT
                    | KeyModifiers::SHIFT
                    | KeyModifiers::SUPER),
        )
    }
}

impl Key {
    fn new(code: KeyCode, modifiers: KeyModifiers) -> Self {
        if code == KeyCode::Char('?') && modifiers.contains(KeyModifiers::CONTROL) {
            Self(KeyCode::Char('/'), modifiers | KeyModifiers::SHIFT)
        } else if code == KeyCode::BackTab {
            Self(KeyCode::Tab, modifiers | KeyModifiers::SHIFT)
        } else {
            Self(code, modifiers)
        }
    }

    fn parse(value: &str) -> Result<Self, String> {
        let mut parts = value.split('+').peekable();
        let mut modifiers = KeyModifiers::NONE;
        while parts.peek().is_some() {
            let part = parts.next().unwrap();
            if parts.peek().is_none() {
                let code = match part.to_ascii_lowercase().as_str() {
                    "esc" | "escape" => KeyCode::Esc,
                    "enter" => KeyCode::Enter,
                    "backspace" => KeyCode::Backspace,
                    "delete" => KeyCode::Delete,
                    "tab" => KeyCode::Tab,
                    "space" => KeyCode::Char(' '),
                    "plus" => KeyCode::Char('+'),
                    "left" => KeyCode::Left,
                    "right" => KeyCode::Right,
                    "up" => KeyCode::Up,
                    "down" => KeyCode::Down,
                    "home" => KeyCode::Home,
                    "end" => KeyCode::End,
                    name if name.starts_with('f') && name.len() > 1 => {
                        let number = name[1..]
                            .parse::<u8>()
                            .ok()
                            .filter(|number| (1..=24).contains(number))
                            .ok_or_else(|| format!("Unknown key: {part}"))?;
                        KeyCode::F(number)
                    }
                    name if name.chars().count() == 1 => {
                        KeyCode::Char(name.chars().next().unwrap())
                    }
                    _ => return Err(format!("Unknown key: {part}")),
                };
                return Ok(Self::new(code, modifiers));
            }
            modifiers |= match part.to_ascii_lowercase().as_str() {
                "ctrl" | "control" => KeyModifiers::CONTROL,
                "alt" | "option" => KeyModifiers::ALT,
                "shift" => KeyModifiers::SHIFT,
                "super" => KeyModifiers::SUPER,
                _ => return Err(format!("Unknown modifier: {part}")),
            };
        }
        Err("Missing key".into())
    }

    fn label(self) -> String {
        let mut label = String::new();
        for (modifier, name) in [
            (KeyModifiers::CONTROL, "⌃"),
            (KeyModifiers::ALT, "⌥"),
            (KeyModifiers::SHIFT, "⇧"),
            (KeyModifiers::SUPER, "⌘"),
        ] {
            if self.1.contains(modifier) {
                label.push_str(name);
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
            code => label.push_str(&format!("{code:?}")),
        }
        label
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub enum Command {
    Move(Direction, bool),
    AddCursor(Direction),
    SelectAll,
    SmartExpand,
    Search,
    Replace,
    SingleCursor,
    Copy,
    Cut,
    Paste,
    Backspace,
    Delete,
    Enter,
    Tab,
    IndentLines,
    UnindentLines,
    ShowIndentation,
    Undo,
    Redo,
    Palette,
    GotoPalette,
    Help,
    Open,
    Buffers,
    NextBuffer,
    PreviousBuffer,
    CloseBuffer,
    Definition,
    JumpBack,
    JumpForward,
    Diagnostics,
    RestartLsp,
    Save,
    SaveAs,
    SaveAll,
    SaveAllQuit,
    CheckFile,
    ReloadFile,
    OverwriteFile,
    ReloadConfig,
    Redraw,
    FocusCursor,
    ToggleWrap,
    CycleLineNumbers,
    GotoLine,
    Quit,
}

use Command::*;
use Direction::*;

pub const COMMANDS: &[(&str, &str, Command)] = &[
    ("open", "Open File…", Open),
    ("buffers", "Switch Buffer…", Buffers),
    ("next-buffer", "Next Buffer", NextBuffer),
    ("previous-buffer", "Previous Buffer", PreviousBuffer),
    ("close-buffer", "Close Buffer", CloseBuffer),
    ("goto-definition", "Go to Definition", Definition),
    ("jump-back", "Jump Back", JumpBack),
    ("jump-forward", "Jump Forward", JumpForward),
    ("diagnostics", "Show Diagnostics…", Diagnostics),
    ("restart-lsp", "Restart Language Servers", RestartLsp),
    ("save", "Save File", Save),
    ("save-as", "Save File As…", SaveAs),
    ("save-all", "Save All Buffers", SaveAll),
    ("save-all-quit", "Save All and Quit", SaveAllQuit),
    ("check-file", "Check for External File Changes", CheckFile),
    ("reload-file", "Reload File from Disk…", ReloadFile),
    ("overwrite-file", "Overwrite File on Disk…", OverwriteFile),
    ("reload-config", "Reload Configuration", ReloadConfig),
    ("redraw", "Redraw Screen", Redraw),
    ("focus-cursor", "Focus Cursor", FocusCursor),
    ("toggle-wrap", "Toggle Line Wrap", ToggleWrap),
    ("cycle-line-numbers", "Cycle Line Numbers", CycleLineNumbers),
    ("goto-line", "Go to Line…", GotoLine),
    ("quit", "Quit", Quit),
    ("undo", "Undo", Undo),
    ("redo", "Redo", Redo),
    ("copy", "Copy", Copy),
    ("cut", "Cut", Cut),
    ("paste", "Paste", Paste),
    ("backspace", "Backspace", Backspace),
    ("delete", "Delete", Delete),
    ("enter", "Insert Newline", Enter),
    ("tab", "Insert Indent", Tab),
    ("indent-lines", "Indent Lines", IndentLines),
    ("unindent-lines", "Unindent Lines", UnindentLines),
    ("show-indentation", "Show Indentation", ShowIndentation),
    ("palette", "Command Palette", Palette),
    ("goto-palette", "Go to File or Buffer…", GotoPalette),
    ("help", "Help: Key Bindings", Help),
    ("add-cursor-up", "Add Cursor Above", AddCursor(Up)),
    ("add-cursor-down", "Add Cursor Below", AddCursor(Down)),
    ("single-cursor", "Keep Primary Cursor", SingleCursor),
    ("select-all", "Select All", SelectAll),
    ("smart-expand", "Expand Syntax Selection", SmartExpand),
    ("search", "Search Regex", Search),
    ("replace", "Replace…", Replace),
    ("left", "Move Left", Move(Left, false)),
    ("right", "Move Right", Move(Right, false)),
    ("up", "Move Up", Move(Up, false)),
    ("down", "Move Down", Move(Down, false)),
    ("line-start", "Go to Line Start", Move(LineStart, false)),
    ("line-end", "Go to Line End", Move(LineEnd, false)),
    ("start", "Go to Buffer Start", Move(Start, false)),
    ("end", "Go to Buffer End", Move(End, false)),
    ("select-left", "Extend Selection Left", Move(Left, true)),
    ("select-right", "Extend Selection Right", Move(Right, true)),
    ("select-up", "Extend Selection Up", Move(Up, true)),
    ("select-down", "Extend Selection Down", Move(Down, true)),
    (
        "select-line-start",
        "Extend Selection to Line Start",
        Move(LineStart, true),
    ),
    (
        "select-line-end",
        "Extend Selection to Line End",
        Move(LineEnd, true),
    ),
    (
        "select-start",
        "Extend Selection to Buffer Start",
        Move(Start, true),
    ),
    (
        "select-end",
        "Extend Selection to Buffer End",
        Move(End, true),
    ),
];

fn find_command(name: &str) -> Result<Command, String> {
    COMMANDS
        .iter()
        .find(|(id, _, _)| *id == name)
        .map(|(_, _, command)| *command)
        .ok_or_else(|| format!("Unknown command: {name}"))
}

#[derive(Clone, Copy, Default, Deserialize)]
#[serde(rename_all = "kebab-case")]
enum When {
    #[default]
    Any,
    Empty,
    Range,
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Binding {
    keys: String,
    #[serde(default)]
    selection: When,
    commands: Vec<String>,
}

#[derive(Default)]
struct BindingNode {
    children: HashMap<Key, BindingNode>,
    bindings: [Option<Vec<Command>>; 3],
}

impl BindingNode {
    fn bind(&mut self, keys: &str, when: When, commands: Vec<Command>) -> Result<(), String> {
        let mut keys = keys.split_whitespace().map(Key::parse).peekable();
        if keys.peek().is_none() {
            return Err("Binding has no keys".into());
        }
        let mut node = self;
        for key in keys {
            node = node.children.entry(key?).or_default();
        }
        if matches!(when, When::Any) {
            node.bindings = [None, None, None];
        }
        node.bindings[when as usize] = Some(commands);
        Ok(())
    }

    fn compile(self) -> Prefix {
        let children: HashMap<_, _> = self
            .children
            .into_iter()
            .map(|(key, child)| (key, child.compile()))
            .collect();
        let commands: [Option<Rc<[Command]>>; 3] =
            self.bindings.map(|binding| binding.map(Rc::from));
        let actions = [When::Empty, When::Range].map(|when| {
            let commands = commands[when as usize]
                .as_ref()
                .or(commands[When::Any as usize].as_ref())
                .filter(|commands| !commands.is_empty())
                .cloned();
            let mut hints: Vec<_> = children
                .iter()
                .filter_map(|(key, child)| {
                    let action = child.action(matches!(when, When::Range))?;
                    let name = action
                        .commands()
                        .first()
                        .map_or("…", |&command| command_label(command));
                    Some(format!("{}  {name}", key.label()))
                })
                .collect();
            hints.sort_unstable();
            if !hints.is_empty()
                && let Some(commands) = &commands
            {
                hints.push(format!("Esc  {}", command_label(commands[0])));
            }
            let hints = (!hints.is_empty()).then(|| Rc::from(hints));
            (commands.is_some() || hints.is_some()).then_some(Action { commands, hints })
        });
        Prefix(Rc::new(Node { children, actions }))
    }
}

struct Node {
    children: HashMap<Key, Prefix>,
    actions: [Option<Action>; 2],
}

#[derive(Clone)]
pub struct Prefix(Rc<Node>);

impl Prefix {
    pub fn action(&self, selected: bool) -> Option<&Action> {
        self.0.actions[usize::from(selected)].as_ref()
    }

    fn collect_help(&self, keys: &mut Vec<String>, rows: &mut Vec<String>) {
        let describe = |selected| {
            self.action(selected).map_or((&[][..], false), |action| {
                (action.commands(), action.hints.is_some())
            })
        };
        let empty = describe(false);
        let range = describe(true);
        let contexts = if empty == range {
            &[(empty, "")][..]
        } else {
            &[(empty, " (no selection)"), (range, " (selection)")][..]
        };
        for &((commands, followup), context) in contexts {
            if !commands.is_empty() {
                let keys = keys.join(" ");
                let confirm = if followup { " Esc" } else { "" };
                let names = commands
                    .iter()
                    .map(|&command| command_label(command))
                    .collect::<Vec<_>>()
                    .join(" → ");
                rows.push(format!("{keys}{confirm}  {names}{context}"));
            }
        }
        for (key, child) in &self.0.children {
            keys.push(key.label());
            child.collect_help(keys, rows);
            keys.pop();
        }
    }

    fn collect_shortcuts(
        &self,
        keys: &mut Vec<Key>,
        selected: bool,
        best: &mut HashMap<Command, (usize, bool, String)>,
    ) {
        if let Some(action) = self.action(selected)
            && let [command] = action.commands()
        {
            let confirm = action.hints.is_some();
            let function_key = keys.iter().any(|key| matches!(key.0, KeyCode::F(_)));
            let mut label = keys
                .iter()
                .map(|key| key.label())
                .collect::<Vec<_>>()
                .join(" ");
            if confirm {
                label.push_str(" Esc");
            }
            let rank = (keys.len() + usize::from(confirm), function_key, label);
            if best.get(command).is_none_or(|previous| rank < *previous) {
                best.insert(*command, rank);
            }
        }
        for (&key, child) in &self.0.children {
            keys.push(key);
            child.collect_shortcuts(keys, selected, best);
            keys.pop();
        }
    }
}

pub struct Keymap {
    root: Prefix,
    shortcuts: [HashMap<Command, String>; 2],
}

pub struct Action {
    commands: Option<Rc<[Command]>>,
    pub hints: Option<Rc<[String]>>,
}

impl Action {
    pub fn commands(&self) -> &[Command] {
        self.commands.as_deref().unwrap_or_default()
    }
}

impl Keymap {
    pub fn compile(bindings: Vec<Binding>) -> Result<Self, String> {
        let mut root = BindingNode::default();
        for (keys, name) in [
            ("ctrl+p", "goto-palette"),
            ("ctrl+shift+p", "palette"),
            ("f1", "palette"),
            ("f2", "help"),
            ("ctrl+shift+/", "help"),
            ("ctrl+o", "open"),
            ("ctrl+b", "buffers"),
            ("ctrl+s", "save"),
            ("ctrl+q", "quit"),
            ("ctrl+a", "select-all"),
            ("ctrl+w", "smart-expand"),
            ("ctrl+f", "search"),
            ("ctrl+v", "paste"),
            ("ctrl+z", "undo"),
            ("ctrl+shift+z", "redo"),
            ("ctrl+y", "redo"),
            ("backspace", "backspace"),
            ("delete", "delete"),
            ("enter", "enter"),
            ("tab", "tab"),
            ("shift+tab", "unindent-lines"),
            ("left", "left"),
            ("right", "right"),
            ("up", "up"),
            ("down", "down"),
            ("home", "line-start"),
            ("end", "line-end"),
            ("ctrl+home", "start"),
            ("ctrl+end", "end"),
            ("shift+left", "select-left"),
            ("shift+right", "select-right"),
            ("shift+up", "select-up"),
            ("shift+down", "select-down"),
            ("shift+home", "select-line-start"),
            ("shift+end", "select-line-end"),
            ("ctrl+shift+home", "select-start"),
            ("ctrl+shift+end", "select-end"),
            ("ctrl+alt+up", "add-cursor-up"),
            ("ctrl+alt+down", "add-cursor-down"),
            ("esc", "single-cursor"),
            ("ctrl+g", "goto-line"),
            ("ctrl+g ctrl+g", "start"),
            ("ctrl+g ctrl+e", "end"),
            ("ctrl+g ctrl+d", "goto-definition"),
            ("ctrl+g ctrl+b", "jump-back"),
            ("ctrl+g ctrl+f", "jump-forward"),
            ("ctrl+g ctrl+n", "next-buffer"),
            ("ctrl+g ctrl+p", "previous-buffer"),
        ] {
            root.bind(keys, When::Any, vec![find_command(name)?])?;
        }
        root.bind("ctrl+c", When::Range, vec![Copy])?;
        root.bind("ctrl+x", When::Range, vec![Cut])?;
        root.bind("tab", When::Range, vec![IndentLines])?;
        for binding in bindings {
            let commands = binding
                .commands
                .iter()
                .map(|name| find_command(name))
                .collect::<Result<Vec<_>, _>>()?;
            root.bind(&binding.keys, binding.selection, commands)?;
        }
        let root = root.compile();
        let shortcuts = [false, true].map(|selected| {
            let mut best = HashMap::new();
            root.collect_shortcuts(&mut Vec::new(), selected, &mut best);
            best.into_iter()
                .map(|(command, (_, _, label))| (command, label))
                .collect()
        });
        Ok(Self { root, shortcuts })
    }

    pub fn shortcut(&self, command: Command, selected: bool) -> Option<&str> {
        self.shortcuts[usize::from(selected)]
            .get(&command)
            .map(String::as_str)
    }

    pub fn advance(&self, prefix: Option<&Prefix>, key: Key) -> Option<Prefix> {
        prefix.unwrap_or(&self.root).0.children.get(&key).cloned()
    }

    pub fn help_rows(&self) -> Vec<String> {
        let mut rows = Vec::new();
        self.root.collect_help(&mut Vec::new(), &mut rows);
        rows.sort_unstable();
        rows
    }
}

fn command_label(command: Command) -> &'static str {
    COMMANDS
        .iter()
        .find(|(_, _, entry)| *entry == command)
        .map_or("", |(_, label, _)| *label)
}
