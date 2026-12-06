; This Source Code Form is subject to the terms of the Mozilla Public
; License, v. 2.0. If a copy of the MPL was not distributed with this
; file, You can obtain one at https://mozilla.org/MPL/2.0/.
; From Helix (1a3fdfda6dfdda4567af6093a6249bb2bb422fc6), runtime/queries/vue/highlights.scm.
(tag_name) @tag
(end_tag) @tag

(directive_name) @keyword
(directive_argument) @constant

(attribute
  (attribute_name) @attribute
  [(attribute_value) (quoted_attribute_value)]? @string)
 
(directive_attribute
  (directive_name) @attribute
  (directive_argument)? @attribute
  (directive_modifiers)? @attribute
  [(attribute_value) (quoted_attribute_value)]? @string) 

(comment) @comment

[
  "<"
  ">"
  "</"
  "{{"
  "}}"
  "/>" 
] @punctuation.bracket
"=" @punctuation.delimiter

