; This Source Code Form is subject to the terms of the Mozilla Public
; License, v. 2.0. If a copy of the MPL was not distributed with this
; file, You can obtain one at https://mozilla.org/MPL/2.0/.
; From Helix (1a3fdfda6dfdda4567af6093a6249bb2bb422fc6), runtime/queries/go-format-string/highlights.scm.
(escaped_percent_sign) @constant.character.escape

"." @punctuation.delimiter
"%" @punctuation.special

[
  "["
  "]"
] @punctuation.bracket

(explicit_argument_index) @constant.numeric

(flag) @constant.builtin

(width) @constant.numeric.integer
(precision) @constant.numeric.float
(asterisk) @string.special.symbol

(verb) @type

(text) @string
