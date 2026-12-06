; This Source Code Form is subject to the terms of the Mozilla Public
; License, v. 2.0. If a copy of the MPL was not distributed with this
; file, You can obtain one at https://mozilla.org/MPL/2.0/.
; From Helix (1a3fdfda6dfdda4567af6093a6249bb2bb422fc6), runtime/queries/json5/highlights.scm.
[
  (true)
  (false)
] @constant.builtin.boolean
(null) @constant.builtin
(number) @constant.numeric

(string) @string
(comment) @comment

(member
  name: (_) @variable.other.member)

["," ":"] @punctuation.delimiter
[
  "["
  "]"
  "{"
  "}"
] @punctuation.bracket
