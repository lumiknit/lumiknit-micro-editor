# lu: terminal editor

## Open and edit

| Command | Action |
| --- | --- |
| `lu [FILE ...]` | Start editing. |
| `lu FILE:LINE[:COL]` | Open FILE at a line and optional column (1-based). A file that exists with a colon in its name opens as is. A `C:\dir\a.rs:3` path keeps its drive letter. |
| `lu +LINE FILE` | Open FILE at LINE (vim style). |
| `lu -d OLD NEW` | View two files as a synchronized diff. Also `--diff`. |
| `lu -` | Read stdin into an unnamed buffer. It is dirty, so quitting asks before it is discarded. Keys still come from the terminal (`/dev/tty`), so a pipe works. Not supported on Windows. |

A file that has a NUL byte in its first 8 KB is binary and is not opened. lu shows the error
`Binary or non-UTF-8 file: PATH`. On the command line the error goes to stderr, and the
other files still open. A UTF-16 file with a byte order mark (BOM) is text, not binary.

Files are read as UTF-8, with or without a BOM. A file that is not valid UTF-8 opens an
encoding list instead (UTF-8, UTF-8 with BOM, UTF-16LE/BE, EUC-KR, Shift_JIS, GBK, GB18030,
Big5, ISO-8859-1, Windows-1252, KOI8-R). Pick one to open the file in it, or press Esc to
open nothing. lu does not guess the encoding. A buffer in another encoding shows its name
in the status line, and it is saved in that encoding.

| Keys | Action |
| --- | --- |
| `Ctrl+P` | Find a file or buffer. Try `/text` (grep), `:42`, `@symbol`, or `>command`. |
| `Ctrl+Shift+F` | Live grep: opens the finder on `/`. Enter opens the match at its line and column. |
| `Ctrl+O` / `Ctrl+B` | Open files / switch buffers. |
| `Ctrl+S` / `Ctrl+Q` | Save / quit. |
| `Ctrl+F` | Search. `Enter` and `Down` go forward, `Shift+Enter` and `Up` go back. `Ctrl+D` marks the current match and moves on. `Alt+Enter` selects every match. `Esc` selects the marked matches, or the current match when none is marked. |
| `Ctrl+Space` | Show completions. |
| `Ctrl+D` | Select the word under the cursor, then add each next occurrence. |
| `Ctrl+Shift+D` | Select every occurrence of the selection, or of the word under the cursor when nothing is selected. |
| `Alt+Up` / `Alt+Down` | Move the cursor line, or every selected line, up or down. Undo takes one step. |
| `Alt+Shift+Up` / `Alt+Shift+Down` | Copy the cursor line, or every selected line, above or below. The selection stays on the original text. |
| `F2` | `lsp:rename` | Rename the symbol under the cursor. |
| `F12` / `Shift+F12` | `lsp:goto_definition` / `lsp:references` | Go to the definition, or list the references. |
| `Ctrl+]` | Jump to the matching bracket. Also `Ctrl+K M`. |
| `Ctrl+/` | Toggle comments on the cursor lines or the selected lines (see Comments below). Legacy terminals send `Ctrl+/` as `Ctrl+_` or `Ctrl+7`, and those work too. |
| `Ctrl+\` / `Ctrl+\|` | Pipe the selection through a shell command. Legacy terminals send both as the same key. |
| `Ctrl+G` | Goto prefix: lines, columns, definitions, references, and buffers (see below). |
| `Ctrl+T` | Window and tools prefix: splits, save all, close buffer, shell, notifications (see below). |
| `Ctrl+L` | Language server and format prefix (see below). |
| `Ctrl+K` | Match, text object, and surround prefix (see below). |
| `Ctrl+R` | Replace in the buffer (regex). |
| `Esc` | Stop a running shell command. In normal editing, keep only the primary cursor and clear all notifications. |
| `F1` | Command palette. `Ctrl+Shift+P` also works where the terminal supports it. |

Inside selections, spaces show as `·` and tabs as `→`, dimmed by the `ui.whitespace`
theme key. Outside selections nothing changes.

Rows below the last line of the buffer show a `~` in the leftmost gutter column, as in vim.
When the gutter has no columns, the `~` goes in the first text column. Its color is the
`ui.gutter.eof` theme key.

Copy and cut with several selections remember each selection's text. Pasting that
same text back, with as many cursors as there were selections, puts one piece at each
cursor in position order. Any other paste puts the whole text at every cursor.

When the terminal gains focus, lu checks each file-backed buffer against its file. See
External changes below.

## Finder

`Ctrl+P` lists the workspace files and open buffers. The first character of the
input picks the mode:

| Input | Mode |
| --- | --- |
| `name` | Fuzzy file or buffer search. |
| `/pattern` | Live grep: search file contents with a regex (smart case: ignores case unless the pattern has an uppercase letter). Shows `path:line: text`, up to 1000 matches. Binary files and files over 4 MB are skipped. |
| `:42` | Go to line 42 in the current buffer. `:42:3` also sets the column. |
| `main.go:34:3` | Open the file at line 34, column 3. A name that does not exist opens an empty buffer with that path. It is written on save, and a missing folder is an error there. |
| `@name` | Document symbols. |
| `>name` | Commands. |

Outside a git repository, the file list is scanned from the folder lu started in. The scan
stops after 20,000 files or 300 ms, and lu warns `Workspace listing truncated at N files`.
It never enters `/proc`, `/sys`, or `/dev`, and it does not follow symlinked folders. Start
lu in a project folder to list its files completely.

In a wide terminal (100 columns or more), the finder shows a preview of the selected entry
beside the list. A grep result or a `main.go:34` entry previews the file around that line,
with the line centered and highlighted. Other entries preview the top of the file. Long
preview lines are cut at the pane's edge unless `[finder] preview_wrap = true`.

`Ctrl+.` shows or hides ignored and hidden files. The bottom border of the finder
and the explorer shows whether they are on. The query row counts `matched / total`.
Grep shows `searching… N` while it runs and `N+` when it stops at 1000 matches.

Popup queries and prompts (the finder, the explorer, search, and the
replace, shell, rename, and go-to prompts) are one-line inputs. Every ordinary key
acts inside the input: Left, Right, Ctrl+Left, Home, End, and Shift to select, Backspace,
Delete, Ctrl+A, Ctrl+C, Ctrl+X, Ctrl+V, Ctrl+Z. Only vertical movement (Up, Down, the
page keys, Alt+J and Alt+K) acts on the items: it moves the list selection, or in the
search box steps through the matches. `Enter` accepts and `Esc` closes. A `‹` or `›`
in an input shows that more text is hidden on that side.

Search opens a box at the bottom right of the active pane. The input row shows the match
position and the number of marked matches as `N selected`. Key hints appear along the
bottom edge. Past 10,000 matches the total shows as `10000+`.

A leading space turns off the prefixes, so `" /abs/path"` (space, then the
path) opens that file by absolute location. Relative paths and `~/...` also
work without the space when they do not start with `/`.

## Goto (Ctrl+G)

| Keys | Command | Action |
| --- | --- | --- |
| `Ctrl+G G` | `nav:goto_line` | Go to a line (prompt). Empty goes to the start of the buffer. |
| `Ctrl+G E` | `nav:buffer_end` | Go to the end of the buffer. |
| `Ctrl+G H` | `nav:line_start` | Go to the start of the line. |
| `Ctrl+G L` | `nav:line_end` | Go to the end of the line. |
| `Ctrl+G S` | `nav:smart_line_start` | Go to the first non-blank character of the line. |
| `Ctrl+G \|` | `nav:goto_column` | Go to a column (prompt) on the cursor's line. |
| `Ctrl+G F` | `nav:open_under_cursor` | Open the URL or the path under the cursor, or in the selection. A path may end with `:line:col`. Relative paths start from the buffer's folder. |
| `Ctrl+G D` | `lsp:goto_definition` | Go to the definition. Several results open a list. |
| `Ctrl+G Shift+D` | `lsp:goto_declaration` | Go to the declaration. |
| `Ctrl+G Y` | `lsp:goto_type_definition` | Go to the type definition. |
| `Ctrl+G I` | `lsp:goto_implementation` | Go to the implementation. |
| `Ctrl+G R` | `lsp:references` | List the references. Pick one to jump to it. |
| `Ctrl+G C` | `nav:next_change` | Go to the next changed line. Wraps around at the end. |
| `Ctrl+G Shift+C` | `nav:prev_change` | Go to the previous changed line. Wraps around at the start. |
| `Ctrl+G A` | `buffer:alternate` | Switch to the buffer shown before this one. |
| `Ctrl+G M` | `buffer:last_modified` | Switch to the buffer that was edited last, other than this one. |
| `Ctrl+G N` / `Ctrl+G P` | `buffer:next` / `buffer:previous` | Next or previous buffer. |
| `Ctrl+G .` | `nav:last_change` | Go to where the last edit in this buffer left the cursor. |
| `Ctrl+G O` / `Ctrl+G Shift+O` | `nav:jump_back` / `nav:jump_forward` | Jump back or forward in the jump history. |

## Window and tools (Ctrl+T)

| Keys | Command | Action |
| --- | --- | --- |
| `Ctrl+T 2` | `pane:split_stacked` | Split the window top and bottom. |
| `Ctrl+T 3` | `pane:split_side_by_side` | Split the window side by side. |
| `Ctrl+T 0` | `pane:close` | Close the focused pane, or leave the diff. |
| `Ctrl+T O` | `pane:focus_other` | Focus the other pane. |
| `Ctrl+T S` | `file:save_all` | Save all buffers. |
| `Ctrl+T K` | `buffer:close` | Close the buffer. |
| `Ctrl+T T` | `shell:run` | Run a shell command and ignore its output. |
| `Ctrl+T M` | `view:toggle_notifications` | Show or hide the notification overlay (top right). |
| `Ctrl+T V` | `diff:saved` | Compare with the saved version. |

## Keys with a Ctrl twin

Every key under `Ctrl+G`, `Ctrl+T`, and `Ctrl+L` is bound twice: plain (`Ctrl+G G`) and
with Ctrl (`Ctrl+G Ctrl+G`). Both run the same command. Legacy terminals do not send the
Ctrl form of some keys: `Ctrl+H`, `Ctrl+I` and `Ctrl+M` arrive as Backspace, Tab and Enter,
so those forms need a terminal with the kitty keyboard protocol.

In the hint popup and in `lu --keys` and `lu --commands`, a key whose Ctrl twin runs the
same command is shown once. The hint reads `(⌃)G`, and a shortcut reads `⌃G (⌃)G`
(`lu --keys` writes `(ctrl+)g`).

## Key prefixes

`Ctrl+G`, `Ctrl+T`, `Ctrl+L` and `Ctrl+K` wait for a second key and list their keys in a
hint popup. While a prefix waits:

- `Esc` cancels it and runs nothing.
- `Space` runs the prefix key's own command, when that key is bound too. The hint then
  reads `Space  <label>`.
- Any other key that the prefix does not bind, Backspace included, cancels it with an
  "Unknown key sequence" warning.

## Completion

`Ctrl+Space` opens the completion list, and it also opens by itself while you type a
word. Candidates come from the words in the buffer and from the language server.

| Keys | Action |
| --- | --- |
| `Tab` / `Down` | Next candidate. Wraps around past the last one. |
| `Shift+Tab` / `Up` | Previous candidate. Wraps around past the first one. |
| `Enter` | Accept the selected candidate, with its additional edits such as Go imports. |
| `Esc` | With a candidate selected, accept it, the same as Enter. With none selected, close the list and keep the text as it is. |

Moving the selection previews the candidate in the buffer. Accepting it, or typing
another character, keeps the previewed text. Accepting takes one undo step. Esc closes
the list without accepting only when nothing is selected, so a preview is never lost by
accident: after Tab, Esc keeps the candidate.
`Tab` only moves through the list while it is open. Otherwise it keeps its usual
meaning.

## Language server

The `Ctrl+L` prefix sends requests to the language server for the current file, and
formats the document. A server that does not offer a feature shows a warning.

| Keys | Command | Action |
| --- | --- | --- |
| `Ctrl+L H` | `lsp:hover` | Show the hover text next to the cursor. The next key closes it. |
| `Ctrl+L K` | `lsp:signature_help` | Show the signature of the call at the cursor, with the active parameter in brackets. The next key closes it. Manual only. |
| `Ctrl+L D` | `lsp:goto_definition` | Go to the definition. Several results open a list. |
| `Ctrl+L F` | `lsp:references` | List the references. Pick one to jump to it. |
| `Ctrl+L R` | `lsp:rename` | Rename the symbol under the cursor. The prompt starts with the word. |
| `Ctrl+L A` | `lsp:code_action` | List the code actions for the cursor or selection, with the diagnostics there. |
| `Ctrl+L S` | `lsp:document_symbols` | Document symbols (the `@` palette). |
| `Ctrl+L E` | `lsp:diagnostics` | List the diagnostics. |
| `Ctrl+L N` | `lsp:next_diagnostic` | Move the cursor to the next diagnostic, wrapping at the end. Its message shows in the notices. |
| `Ctrl+L P` | `lsp:prev_diagnostic` | Move the cursor to the previous diagnostic, wrapping at the start. Its message shows in the notices. |
| `Ctrl+L L` | `lsp:restart_servers` | Restart the language servers. |
| `Ctrl+L =` | `edit:format` | Format the document. |

Each of these keys also takes its Ctrl form, such as `Ctrl+L Ctrl+R`. See "Keys with a
Ctrl twin" above.

A rename or code action can change several files. Every file is checked first, so a
stale or overlapping edit changes nothing. Files that are not open are opened and
left unsaved. Each file is one undo step. File create, rename and delete operations
in an edit are not applied, and lu shows a warning that names them.

## Language

| Command | Action |
| --- | --- |
| `>buffer:set_language` | Pick the language of the buffer from all configured languages. The current one is marked. The grammar, the settings and the language server follow the choice. The first row, `Detect from file name`, undoes it. |
| `>lsp:toggle` | Turn the language server of the buffer's language off, or back on, for this session. Turning it off closes its documents and shuts down servers no other buffer uses. Turning it on starts them again. |

A language server for one language can be set in `config.toml`. Its keys are `command`
(the executable and its arguments, which replaces the built-in candidates), `root_markers`
(the files that mark the project root), and `enabled`:

```toml
[languages.rust.lsp]
command = ["rust-analyzer"]
root_markers = ["Cargo.toml", ".git"]
enabled = true                    # false turns the server off for this language

[languages.default.lsp]           # every language without its own setting
enabled = false
```

A `command` with a folder part, such as `./bin/server`, is resolved from the folder of
`config.toml`. A bare name is looked up on `PATH`. `lu --languages` shows which server is found.

## Match, text objects, and surround

`Ctrl+K` waits for one more key. The list of keys appears while it waits.

| Keys | Command | Action |
| --- | --- | --- |
| `Ctrl+K M` | `nav:matching_bracket` | Jump to the matching bracket. |

The bracket under the cursor, or just before it, and its match are drawn in the
`ui.bracket_match` theme style (bold and underlined by default). The search looks at most
10,000 characters away, so a longer match is not highlighted.
| `Ctrl+K I` / `Ctrl+K Tab` | `select:inside` | Select inside the object named by the next key. |
| `Ctrl+K A` | `select:around` | Select around the object named by the next key. |
| `Ctrl+K S` | `surround:add` | Wrap each selection with the delimiter named by the next key. |
| `Ctrl+K R` | `surround:replace` | Replace the nearest pair named by the next key with the delimiter after it. |
| `Ctrl+K D` | `surround:delete` | Remove the nearest pair named by the next key. |

Objects: `w` word, `W` run of non-space, `p` paragraph, `(` `)` or `b`, `[` `]`,
`{` `}` or `B`, `<` `>`, and the quotes `"` `'` `` ` ``. Around a bracket or quote
includes the delimiters. Around a word includes the spaces after it, or the spaces
before it at the end of a line. Each cursor gets its own object. Brackets are matched
as plain characters. Quotes pair up on the cursor's line, and `\` escapes the next
character.

Surround delimiters: `(`, `)` and `b` mean parentheses, `[` and `]` mean brackets, `{`,
`}` and `B` mean braces, `<` and `>` mean angle brackets. Other characters, such as
quotes, go on both sides. A cursor with no selection wraps the word under it.

Tree-sitter objects (`f` function, `c` class, `a` argument) are not available. The
editor loads only highlight queries, so there are no textobject queries to use.

Any key other than a character cancels the wait. `Esc` cancels it too.

## Indentation

| Command | Action |
| --- | --- |
| `>buffer:indent_style` | Pick the buffer's indent: Tabs, or Spaces 1 to 8. The current one is marked. Only the setting changes, not the text. |
| `>edit:reindent` | Pick the indent, then rewrite the leading whitespace of every line to it. A line keeps its depth in levels of the current width, and any remainder stays as spaces. One undo step. Only leading whitespace changes. |

## Shell commands

| Command | Action |
| --- | --- |
| `>shell:pipe` | Replace the selection (or the whole buffer) with the command's output. |
| `>shell:pipe_append` | Insert the command's output after the selection. |
| `>shell:last_stdout` | Open the last shell job's stdout in a read-only buffer. Also `>shell:last_stderr` and `>shell:last_exit`. |

Pipes apply their output only when the command exits with status 0. With several
selections, a pipe runs the command once per selection, one after another, and applies
all outputs together as one undo step. If any run fails, nothing is applied. The error
names the failing selection (`selection 2 of 3`) and its first stderr line. Esc stops
the whole job, and `shell:last_stdout` shows each run under a `--- selection i/n ---`
header.

## Buffers

| Command | Action |
| --- | --- |
| `>buffer:new` | Open the file prompt. |
| `>buffer:scratch` | New unnamed buffer. |
| `>file:save_as` | Save to a path. When the path changes, detect the language from the new file name and apply its grammar and settings. |
| `>buffer:reload` | Reload the current buffer from disk. Asks first when the buffer has unsaved changes. |
| `>buffer:reload_all` | Reload all file-backed buffers from disk. Asks first when any has unsaved changes. |
| `>buffer:reopen_with_encoding` | Pick an encoding and read the current file from disk in it. Asks first when the buffer has unsaved changes. |
| `>buffer:save_with_encoding` | Pick an encoding and save the buffer in it. The buffer keeps that encoding. Saving fails, and writes nothing, when a character cannot be written in the encoding (for example an emoji in EUC-KR). |

### External changes

When the terminal gains focus, lu compares each file-backed buffer with its file, by size
and modification time:

- An unmodified buffer whose file changed is reloaded. Cursors stay where they fit, and
  the status line says `Reloaded PATH`.
- A modified buffer whose file changed gets a warning: `PATH changed on disk
  (buffer:reload to discard)`.
- A file that was deleted gets a warning.

Saving a buffer whose file changed on disk asks for confirmation before overwriting it. `y`
overwrites the file. `n` or Esc cancels the save, and `buffer:reload` discards your changes
and loads the file.

Focus reporting needs a terminal that sends focus events. Most modern terminals do.

## Saving

Saving (`file:save`, `file:save_all`, and the quit prompts) runs these steps, each as one
undo step, before the file is written:

| Setting | Default | Effect |
| --- | --- | --- |
| `trim_trailing_whitespace` | `true` | Remove trailing spaces and tabs from every line. |
| `trim_final_newline` | `true` | Remove every line break at the end of the file. Runs before `ensure_final_newline`. |
| `ensure_final_newline` | `true` | End the file with a line break (CRLF in a CRLF file) if it lacks one. Both on: exactly one line break. |
| `format_on_save` | `false` | Run the buffer's formatter first (the same one as Format Document). |

Set them in `[languages.default]` for all files, or in `[languages.NAME]` for one language. With
`format_on_save`, the formatter runs as a background shell job or a language-server request,
and the save waits for it, then writes. If the formatter fails or is not available, lu
shows a warning and still saves the buffer. Esc stops a shell formatter, and that cancels
the save too. If a language-server request becomes stale, the server disconnects, or it
takes more than ten seconds, lu saves the current buffer without formatting. Formatting
runs on single-buffer saves to their existing paths, including Save and close. Bulk saves
and Save As to a new path run only the synchronous save hooks. The close and quit prompts
wait for the requested writes to succeed.

How the file is written:

- A new file is written to a temporary file, then renamed into place.
- A file that exists is replaced the same way, so a crash does not leave it half written.
  Its permissions are kept. Its owner and group are kept too, when lu can keep them.
- A symlink stays a symlink. lu writes to the file it points to, and the link is not
  replaced.
- A hard-linked file is written in place. A rename would split it from its other names.
- When the folder does not allow a temporary file, or the owner cannot be kept, the file is
  written in place. The file keeps its owner and links, but a crash during the write can
  leave it damaged.

## Comments

`Ctrl+/` (`edit:toggle_comment`) toggles comments on the lines that the cursors or the
selections touch. Blank lines are skipped.

- With a line comment token, if every non-blank line is already commented, the token
  is removed from each. Otherwise each line gets the token and a space, placed at the
  smallest indent among the lines, so the code stays aligned.
- Without a line token, each selection is wrapped in the block delimiters, or unwrapped
  when it already has them. A cursor with no selection wraps the text of its line.

Set the tokens with `comment` and `block_comment` in `[languages.default]` or
`[languages.NAME]`. Built-in tokens are in `lu --language NAME`. A language with neither command shows
`No comment token for this language`. One toggle is one undo step, and it works with
several cursors.

## Keymaps

Keys come from key groups. `[keymap] mount` lists the groups to apply, in order.
A later group replaces an earlier one for the same key and selection scope. The
default is `mount = ["alty", "core", "user"]`.

| Group | Contents |
| --- | --- |
| `alty` | Alt-based editing keys (table below). |
| `core` | Common keys: `Ctrl+P`, `Ctrl+S`, arrows, word keys, and so on. |
| `user` | Yours. Always available, and empty until you add entries. |

Add entries with `[keymap.groups.NAME.any]` (all selections) and
`[keymap.groups.NAME.range]` (selected text only). A user group with a built-in
name, such as `core`, merges over that group key by key. A value is one command
id or an array that runs in order. `[]` unbinds the key. An unknown name in
`mount`, or any invalid entry, is an error.

```toml
[keymap]
mount = ["alty", "core", "user"]

[keymap.groups.core.any]
"ctrl+u" = "file:save"          # changes one key of the built-in core group

[keymap.groups.user.any]
"alt+x" = []                    # unbinds alt+x
```

`lu --keys` lists each binding with the group that bound it, in brackets.

Notation: `alt+x` is Alt+X, and `alt+shift+x` is Alt+Shift+X. An uppercase letter
means shift, so `alt+X` is the same. Movement keys with shift extend the selection.

### The alty group

| Key | Action |
| --- | --- |
| `Alt+H` `J` `K` `L` | Left, down, up, right. Shift extends the selection. |
| `Alt+Y` | Smart home: first non-blank character, then column 0. |
| `Alt+O` | Line end. |
| `Alt+U` / `Alt+I` | Previous / next subword. |
| `Alt+,` / `Alt+.` | Half page up / down. |
| `Alt+<` / `Alt+>` | Select half page up / down. |
| `Alt+/` / `Alt+?` | Buffer end / buffer start. |
| `Alt+]` | Jump to the matching bracket. The text is scanned as characters. |
| `Alt+A` | Select the line. Press again to add the next line. |
| `Alt+Shift+A` | Select all. |
| `Alt+W` / `Alt+Shift+W` | Expand / shrink the syntax selection. |
| `Alt+C` / `Alt+X` / `Alt+V` | Copy / cut / paste. Without a selection, copy and cut use the cursor line. |
| `Alt+D` | Delete the selection, or the next character. Nothing is copied. |
| `Alt+Shift+D` | Delete word forward. |
| `Alt+Shift+X` | Cut to line end. |
| `Alt+Backspace` / `Ctrl+Alt+H` | Delete word backward. |
| `Alt+M` / `Alt+Shift+M` | Join with the line below / above. |
| `Ctrl+Alt+J` | Join with the line below. A selection joins its lines. |
| `Alt+Shift+B` | Add a cursor on the line below. |
| `Alt+E` / `Alt+P` | Go to file or buffer. |
| `Alt+Shift+E` | File explorer. |
| `Alt+Shift+P` | Command palette. |
| `Alt+G` | Go to line. |
| `Alt+F` / `Alt+Shift+F` | Search / live grep. |
| `Alt+R` | Replace. |
| `Alt+N` | New file: opens the file prompt. A name that does not exist yet opens an empty buffer. `>buffer:scratch` makes an unnamed buffer. |
| `Alt+S` / `Alt+Shift+S` | Save / save as. |
| `Ctrl+Alt+S` | Save all and quit. |
| `Alt+Q` / `Alt+Shift+Q` | Close buffer / close all buffers. |
| `Alt+Z` / `Alt+Shift+Z` | Undo / redo. |
| `Alt+;` | Accept the open completion, or open completions. |
| `Ctrl+|` | Pipe the selection through a shell command. |
| `Ctrl+J` | Run the selection as a shell script. Its output, stdout and stderr, is inserted after it. |

The `core` group adds `Ctrl+Left` and `Ctrl+Right` (word move),
`Ctrl+Shift+Left` and `Ctrl+Shift+Right` (word select), `Ctrl+Backspace` and
`Ctrl+Delete` (delete word), `PageUp` and `PageDown`, and `Home` for smart home.
`Ctrl+Home` still goes to the buffer start.

A word is a run of letters, digits, and `_`. A run of punctuation and a run of
whitespace are each one unit. Subword moves also stop at camelCase humps, between
letters and digits, and at `_`.

On macOS, Terminal.app and iTerm2 send Option as a special character by default,
so Alt keys do not reach lu. Turn on Option as Meta: in Terminal.app, under
Profiles > Keyboard, check "Use Option as Meta key". In iTerm2, set Profiles >
Keys > Left Option key to "Esc+".

## Reference

| Command | Output |
| --- | --- |
| `lu --commands` | Command ids, behavior, and effective shortcuts. |
| `lu --keys` | Default and configured keybindings by key sequence. |
| `lu --config` | Commented base configuration. |
| `lu --theme` | The built-in theme file, `default`. |
| `lu --themes` | Built-in, inline, and included themes. |
| `lu --home-dir` | The app home folder in use, and whether it exists yet. |
| `lu --languages [TARGET]` | Check grammar, language server, and formatter availability. |
| `lu --language NAME` | Show a language's built-in configuration. |
| `lu --grammars` | Inspect installed Tree-sitter grammars. |
| `lu --update-grammars NAME` | Update one grammar, installed grammars, or all grammars. `JOBS=N` sets the worker count. |

## Files and the app home

lu keeps its files in one folder, the app home: `~/.lu`, or `%USERPROFILE%\.lu` on Windows.
Set `LU_HOME` to use another folder. `lu --home-dir` prints the folder in use.

```text
~/.lu/
  config.toml      settings, keymaps, and themes (lu --config for the defaults)
  tree-sitter/     installed grammars (lu --update-grammars)
```

If lu finds no home folder (no `HOME`, and no `USERPROFILE` on Windows), it stops and asks
you to set `LU_HOME`. `LUMIKNIT_CONFIG`, `LUMIKNIT_DATA_DIR` and the XDG variables are no
longer read.

## Tree-sitter grammars

`lu --update-grammars NAME` installs a Wasm parser and its highlight query. Set
`wasm` and optionally `scm` under `[grammar.NAME]` to fetch prebuilt files over HTTP(S).
If a configured download fails or the files fail validation, lu falls back to `git`
and `rev` when both are set. Built-in grammars inherit their repository settings.
Use `[languages.NAME] grammar = "GRAMMAR"` to associate a language with a grammar of a
different name.

```toml
[grammar.example]
wasm = "https://example.org/releases/tree-sitter-example.wasm"
scm = "https://example.org/releases/highlights.scm"
git = "https://example.org/tree-sitter-example.git"
rev = "v1.0.0"

[languages.example]
suffixes = [".example"]
```

The download path uses `curl`. The repository path requires `git`, the Tree-sitter CLI
with `build --wasm`, and a checkout containing generated `src/grammar.json` and `src/parser.c`.
The CLI may fetch its WASI SDK and Binaryen on the first build. Set `subpath` for a grammar
in a subdirectory. If a prebuilt module exports `tree_sitter_` followed by a different name,
set `symbol` to the full export name. Without an `scm` URL, a prebuilt parser provides a
syntax tree, and `[languages.NAME] highlights` can point at a local query.

If `lu --grammars` reports that an older grammar needs reinstallation, run
`lu --update-grammars installed` to replace the active installations with Wasm.

## Themes

`theme = "NAME"` at the top of `config.toml` picks the theme. The default is `"default"`,
the built-in theme that `lu --theme` prints. `lu --themes` lists the available names.

Define a theme under `[themes.NAME]`. It uses the same styles and groups as the built-in
theme. Each style replaces the built-in style for that scope. If the selected theme is
unknown or invalid, the editor shows an error notification and uses the built-in default.

`[themes] includes` accepts TOML files and directories, relative to `config.toml` or
absolute. A directory contributes its immediate `*.toml` files. Each external theme file
starts with `name = "NAME"` followed by its styles and groups. Inline themes take precedence
over included themes of the same name. To keep using `~/.lu/themes/`, set
`includes = ["themes"]` under `[themes]`.

The newer scopes are `[notification] info`, `[ui] "status.modified"` and
`"status.read_only"` (the buffer state marker), and `[ui] "search.marked"` (matches marked
in the search box). `[ui] "whitespace"` colors the `·` and `→` marks inside selections.
`[ui] "gutter.eof"` colors the `~` that marks the rows below the last line (default gray).

```toml
theme = "night"

[themes.night.diagnostic]
"error" = { fg = "#ff6b6b", underline = { style = "curl", color = "#ff6b6b" } }
```

Diagnostics underline the text they cover. `underline = { style = ..., color = ... }` takes
`line`, `curl`, `dotted`, `dashed` or `double`, and the color is optional. Without an
underline entry, a scope draws no underline. The built-in colors are red curl for errors,
yellow curl for warnings, blue line for info and gray dotted for hints. Popup titles are
bold (`ui.popup.title`). Usage and key hints, such as the `hidden:` toggle on a finder's
bottom border, are dim (`ui.popup.hint`).

## Configuration

`config.toml` keeps the global settings and the keymaps. Keys are set per group under
`[keymap.groups.NAME]`, as described in the Keymaps section. Mount groups with `[keymap] mount`.

If `config.toml` has any error (a syntax error, an unknown key, a bad value, or a bad
binding), lu shows an error notification and starts with the built-in defaults only. The
whole file is ignored until it is fixed and lu restarts.

`[editor]` holds `undo_limit`, `atomic_save`, and `auto_detect_indent`. `atomic_save` (default `true`) saves through
a temporary file that is renamed over the target, so a crash never leaves a half-written file.
The save falls back to writing the file in place when a rename would lose something: a hard
link, an owner that cannot be kept, or a folder that does not allow a temporary file. A
symlink is always resolved, and its target is saved, so the link stays. Set `atomic_save =
false` to write the target in place on every save, which keeps its inode, owner, and hard
links at the cost of a crash-unsafe window. It is global only and cannot be set per language.

Settings that depend on the language are in
`[languages.default]`, which applies to every language, and `[languages.NAME]`, which
applies to one. They accept:

- `indent_style` (`tabs`, `spaces`), `tab_size`, `auto_indent`
- `auto_pairs`: an array of two-character pairs such as `["()", "[]", "\"\""]`. `[]`
  turns pairing off.
- `comment`, `block_comment` (`["open", "close"]`)
- `trim_trailing_whitespace`, `trim_final_newline`, `ensure_final_newline`, `format_on_save`
- `formatter` (`command`, `args`, `enabled`) and `lsp` (see the Language section)

Only `[languages.NAME]` can name a language's files and grammar: `grammar`, `suffixes`,
`prefixes`, `filenames`, `globs`, and `highlights`. `[language.NAME]` is no longer read.

A buffer merges its settings in this order. Each layer is merged over the one before, key
by key, and an array replaces the value before it:

1. the built-in `[default]` (`lu --language default`)
2. your `[languages.default]`
3. the built-in table for its language (`lu --language NAME`)
4. your `[languages.NAME]`

A buffer with no language gets only layers 1 and 2. The settings are applied again when the
language changes, with `>buffer:set_language`.

`[finder]` holds `preview_wrap` (default `false`). When `true`, long lines in the finder's
preview pane wrap onto more rows. When `false`, each line is cut at the pane's edge.

`[ui]` sets the status line with `status_bar_left` and `status_bar_right`. The items are
`path`, `file`, `pos`, `indent_style`, `goto_palette`, `lsp`, `diagnostics`, `selections`,
and `format`. The defaults are `["path"]` on the left and `["lsp", "diagnostics",
"selections", "format", "pos"]` on the right. A language with a configured grammar that is
not installed gets one notice per session with the command that installs it.

Reports open read-only in an interactive terminal. Use `--print` or pipe stdout
for plain output. Edit `config.toml` outside lu, then restart to load it.
