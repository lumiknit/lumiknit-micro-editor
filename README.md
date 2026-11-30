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
├── config.toml   # settings, keymaps, and themes
└── tree-sitter/  # installed grammars
```

Define custom themes under `[themes.NAME]` in `config.toml` and select one with
`theme = "NAME"`. To keep existing theme files in `~/.lu/themes/`, set
`includes = ["themes"]` under `[themes]`.

### Tree-sitter

Tree-sitter loads Wasm grammars. Run `lu --update-grammars NAME`, or use `all` or
`installed` in place of the grammar name. Run `lu --update-grammars installed` to
reinstall grammars from an older version of lu.

Set `wasm` and `scm` URLs under `[grammar.NAME]` in `config.toml` to install prebuilt
files with `curl`. If a download or validation fails, lu can build from the configured
`git` and `rev`. This path needs Git and the Tree-sitter CLI (`tree-sitter build --wasm`).
Node.js is needed when generating parser sources from `grammar.js`. lu builds from the
generated sources already in the repository. `JOBS` controls parallel installs.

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
