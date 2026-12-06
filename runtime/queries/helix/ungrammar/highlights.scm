; This Source Code Form is subject to the terms of the Mozilla Public
; License, v. 2.0. If a copy of the MPL was not distributed with this
; file, You can obtain one at https://mozilla.org/MPL/2.0/.
; From Helix (1a3fdfda6dfdda4567af6093a6249bb2bb422fc6), runtime/queries/ungrammar/highlights.scm.
(comment) @comment

; The node name on the left of `=` being defined.
(definition) @type

; References to other rules.
(identifier) @variable

(label_name) @label

(token) @string

[
  "="
  "|"
  "?"
  "*"
] @operator

":" @punctuation.delimiter

[
  "("
  ")"
] @punctuation.bracket
