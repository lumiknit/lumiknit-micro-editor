; This Source Code Form is subject to the terms of the Mozilla Public
; License, v. 2.0. If a copy of the MPL was not distributed with this
; file, You can obtain one at https://mozilla.org/MPL/2.0/.
; From Helix (1a3fdfda6dfdda4567af6093a6249bb2bb422fc6), runtime/queries/varlink/highlights.scm.
(comment) @comment

(keyword_interface) @keyword
(keyword_type) @keyword.storage.type
(keyword_method) @keyword.function
(keyword_error) @keyword.storage.type

(interface_name) @string
(method name: (_) @function)
(error name: (_) @type)
(typedef name: (_) @type)
(typeref (name) @type)
(struct_field name: (_) @variable.parameter)
(enum member: (_) @type)

[
  (bool)
  (int)
  (float)
  (string)
  (object)
  (any)
] @type.builtin

[
  "("
  ")"
  "["
  "]"
] @punctuation.bracket

[
  ","
  ":"
] @punctuation.delimiter

[
  (questionmark)
  (arrow)
] @operator
