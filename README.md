# lu

Lumiknit's micro editor.

- A terminal (TUI) editor that can replace vim, nano, and the like.
- Non-modal, unlike vim or helix.
  - Familiar key bindings: Ctrl+C to copy, Ctrl+Z to undo, and so on.
  - Basic mouse support.
- Not extensible. The essential features are built in, and configuration is all you need.
  - Tree-sitter and LSP are supported natively.
- Helix-style "select, then act" editing where it helps.
- Command palette which contains live grep and goto

I used helix as my main editor, but with an IME, shortcuts without a modifier key often
don't behave as I expect. So I wanted a helix-like editor that is non-modal, where every
useful shortcut uses a modifier key. (And not emacs, which is slow and huge.)

The essential features are in place now. The next step is to slim the code down.

## Installation

There is no binary distribution yet. Build from source; only Rust is required.

## Configuration

Everything lives in `~/.lu` (`%USERPROFILE%\.lu` on Windows). Set `LU_HOME` to use another
folder, and run `lu --home-dir` to see which one is in use.

```
~/.lu/
├── config.toml   # settings
├── themes/       # *.toml themes, picked by `theme = "name"` in config.toml
└── tree-sitter/  # installed grammars
```

### Tree-sitter

All syntax highlighting comes from Tree-sitter. Install grammars with
`lu --update-grammars all` (or a language name, or `installed`).

Building a grammar needs `git` and a C compiler (`cc` by default). Set `CC`/`CXX` to use
another one, for example `CC="zig cc" CXX="zig c++"`, which also helps on Windows. `JOBS`
sets how many grammars build in parallel (default: the number of CPUs).

### LSP

Run `lu --languages` to see the supported languages and the status of their language servers.

### Key bindings

- Core bindings: the usual keys from other editors (selection, copy, and so on).
- Prefix keys: Ctrl+G for goto, Ctrl+T for windows, Ctrl+K for selection, and Ctrl+L for
  language features.
- Alty: a custom Alt-based key map.

### Editing concept

- Just like Notepad.

## Where to look

| Command | Shows |
|---|---|
| `lu --guide` | The full guide: keys, palette, search, LSP, shell commands, settings. |
| `lu --config` | The default `config.toml`, with comments. Copy what you want to change. |
| `lu --keys` | Every key binding, default and configured. |
| `lu --commands` | Every command id, for the palette (`Ctrl+P`, then `>`) and key bindings. |
| `lu --theme` / `lu --themes` | The default theme file / the available themes. |
| `lu --languages` | Languages with their grammar, language server, and formatter status. |
| `lu --language NAME` | The built-in settings of one language (`default` for the base). |
| `lu --help` | All command-line options. |
