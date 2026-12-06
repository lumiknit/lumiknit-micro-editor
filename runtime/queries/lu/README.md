# `lu` Highlight Queries

Place `lu`-customized Tree-sitter highlight queries here as:

```text
runtime/queries/lu/<language>/highlights.scm
```

When present, queries here take precedence over `runtime/queries/helix/<language>/highlights.scm`.
In `config.toml`, prebuilt grammars can select `"builtin"` (`lu` first, then `helix`), `"lu"`, or `"helix"` (optionally `:<name>`).
