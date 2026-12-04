# lu

lumiknit's Micro Editor

## Motivation

I had various frustrations with existing editors:

- I needed an editor with at least Tree-sitter and LSP support.
- Helix is great, but being a modal editor, it doesn't play well with CJK IMEs. Whenever you drop into Normal mode while typing in Korean, you have to toggle the IME back and forth.
  - For similar reasons, I was also dissatisfied with vim, nvim, etc.
- Zed is nice, but overkill. I wanted something pure—without AI features—that starts up and exits quickly.
- Other editors like Emacs didn't feel lightweight or snappy enough.

So I wanted a self-contained terminal editor that is non-modal (specifically, where you can use all features via modifiers even with a CJK IME active, without switching input modes) and comes with built-in Tree-sitter and LSP support.

## Goals

The goal is to build an editor with the following:

- Non-modal editor
- Terminal-based. Fast switching back and forth between the terminal and editing is especially important.
- No extensions. Just the essential features built in, plus integration with Tree-sitter, LSP, etc.
- Theme: Default theme uses ANSI colors only, chosen to work cleanly on both light and dark backgrounds.
- Sensible out-of-the-box defaults on par with typical IDEs (auto-completion, indentation, whitespace, etc.).
- Selections and multi-cursor support integrated with shell commands.
- Familiar UI: standard key bindings like Ctrl+C, command palette, etc.
- Compact binary size.
- Tree-sitter grammars run only as Wasm (sandboxed).
- Single-file configuration.

## Installation

Currently, `lu` can only be installed by building from source. It has been tested on Windows and macOS, and should mostly work on Linux and other Unix environments.

### Dependencies

- `rust`: `cargo`, etc.
- `cmake`: Required when building the editor to support Wasm-based Tree-sitter.
- `git`, `tree-sitter-cli`: Required when building Tree-sitter Wasm grammars at runtime.
- `curl`: Required when downloading prebuilt Tree-sitter files, etc.

### Building the Editor

Make sure `rustc`, `cargo`, and `cmake` are in your `PATH`.

```bash
cargo install --git https://github.com/lumiknit/lumiknit-micro-editor

# Or, clone and cargo install --path .
```

After installation, `lu` will be available in `.cargo/bin`.

### Language Settings

Syntax highlighting and several other features require Tree-sitter grammars.
Tree-sitter only loads `.wasm` parsers; you can either specify URLs for `.wasm` and highlight query `.scm` files directly, or clone from a git repository.

Source URLs for Tree-sitter grammars and common LSP binary names are preconfigured by default. You still need to install LSP servers yourself, and Tree-sitter grammars can be installed as follows:

```bash
# List built-in languages (shows language names and default LSP binaries)
lu --languages

# Install the CLI tool for building Tree-sitter grammars
cargo install tree-sitter-cli

# Install a single language grammar
lu --update-grammars rust

# Install all language grammars (takes a while!)
lu --update-grammars all
```

All installed files live under `$HOME/.lu`.

If you want to specify custom download URLs for `.wasm` or `.scm` files, you can set them in the config file.
You can inspect the built-in defaults for a language (in config format) with:

```bash
lu --language rust
```

You can copy this output into your config file and customize it.

For LSPs, depending on the language, you can use either a single server or multiple servers simultaneously:

- For Go, only `gopls` is used.
- For Python, Slot 1 uses one of `ty` or `pylsp`, and Slot 2 is configured with `ruff`, allowing both to run at the same time.

### Configuration

Configuration is stored in `$HOME/.lu/config.toml`.
If you're not sure where the home directory is, run `lu --home-dir`.

You can view the default configuration with `lu --config`.

### Keymaps

You can add custom keybindings in `config.toml`.

Keymaps are organized into groups and applied in the order listed in `keymap.mount`.
The default order is `alty, core, user` (later groups override earlier ones).

- For `alty`, see https://github.com/lumiknit/alty-key-map.
- `core` provides standard, well-known Ctrl-based keybindings:
  - `^s` save, `^q` quit, `^a` select all, `^f` find
  - `^z`, `^Z` undo / redo
  - `^x`, `^c`, `^v` clipboard cut / copy / paste
  - `^p` goto palette, `^P` command palette (like VS Code, prefixes such as `/`, `:`, `@`, `>` change the palette mode)
  - Two-key prefix sequences: `^g` (GOTO), `^l` (LSP), `^k` (Selection), `^t` (Window/Buffer)

### Misc

For anything else, see `lu --help`.
