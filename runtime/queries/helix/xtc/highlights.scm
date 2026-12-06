; This Source Code Form is subject to the terms of the Mozilla Public
; License, v. 2.0. If a copy of the MPL was not distributed with this
; file, You can obtain one at https://mozilla.org/MPL/2.0/.
; From Helix (1a3fdfda6dfdda4567af6093a6249bb2bb422fc6), runtime/queries/xtc/highlights.scm.
(parameter) @keyword

(change_port) @function.special

(template) @variable

[
  (hex_argument)
  (ipv4_argument)
] @attribute

(numeric_argument) @constant.numeric

(index) @tag

(string_literal_argument) @string

(string_argument) @constant.character

(comment) @comment

(port_comment) @label

[
("[") 
("]")
] @punctuation.bracket
