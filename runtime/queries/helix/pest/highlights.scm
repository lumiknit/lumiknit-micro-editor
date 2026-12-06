; This Source Code Form is subject to the terms of the Mozilla Public
; License, v. 2.0. If a copy of the MPL was not distributed with this
; file, You can obtain one at https://mozilla.org/MPL/2.0/.
; From Helix (1a3fdfda6dfdda4567af6093a6249bb2bb422fc6), runtime/queries/pest/highlights.scm.
(line_comment) @comment
(block_comment) @comment

[
  "("
  ")"
  "["
  "]"
  "{"
  "}"
] @punctuation.bracket

((identifier) @variable)
((builtin) @type.builtin)
((const) @constant)

[
  (string)
  (character)
] @string

[
  "_"
  "@"
  "$"
]@keyword.storage.modifier

[
  "~"
  "|"
  "="
  "+"
  "*"
  "&"
  "^"
  "!"
  "?"
  ".."
] @operator

[
  "ANY"
  "DROP"
  "EOI"
  "NEWLINE"
  "PEEK"
  "PEEK_ALL"
  "POP"
  "POP_ALL"
  "PUSH"
  "SOI"
] @keyword
