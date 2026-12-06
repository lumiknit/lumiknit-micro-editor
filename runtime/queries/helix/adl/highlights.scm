; This Source Code Form is subject to the terms of the Mozilla Public
; License, v. 2.0. If a copy of the MPL was not distributed with this
; file, You can obtain one at https://mozilla.org/MPL/2.0/.
; From Helix (1a3fdfda6dfdda4567af6093a6249bb2bb422fc6), runtime/queries/adl/highlights.scm.
; adl

[
"module"
"struct"
"union"
"type"
"newtype"
"annotation"
] @keyword

(adl (scoped_name)) @namespace
(comment) @comment
(doc_comment) @comment.block.documentation
(name) @type

(fname) @variable.other.member

(type_expr (scoped_name) @type)

(type_expr_params (param (scoped_name) @type.parameter))

; json
(key) @string.special

(string) @string

(number) @constant.numeric

[
  (true)
  (false)
] @constant.builtin.boolean
(null) @constant.builtin

(escape_sequence) @constant.character.escape

