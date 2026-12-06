; This Source Code Form is subject to the terms of the Mozilla Public
; License, v. 2.0. If a copy of the MPL was not distributed with this
; file, You can obtain one at https://mozilla.org/MPL/2.0/.
; From Helix (1a3fdfda6dfdda4567af6093a6249bb2bb422fc6), runtime/queries/pip-requirements/highlights.scm.
(comment) @comment

(requirement (package) @variable)
(extras (package) @variable.parameter)

; "==" | ">" | "<" | ">=" | "<="
(version_cmp) @operator

(version) @constant.numeric

(marker_var) @attribute

(marker_op) @keyword.operator

[
  "[" "]"
  "(" ")"
] @punctuation.bracket

[
  ","
  ";"
  "@"
] @punctuation.delimiter

[
  "${" "}"
] @punctuation.special

"=" @operator

(path) @string.special.path
(url) @string.special.url

(option) @function

(env_var) @constant

(quoted_string) @string

(linebreak) @constant.character.escape
