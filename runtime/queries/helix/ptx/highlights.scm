; This Source Code Form is subject to the terms of the Mozilla Public
; License, v. 2.0. If a copy of the MPL was not distributed with this
; file, You can obtain one at https://mozilla.org/MPL/2.0/.
; From Helix (1a3fdfda6dfdda4567af6093a6249bb2bb422fc6), runtime/queries/ptx/highlights.scm.
; highlights.scm - Syntax highlighting for PTX

; Comments
(comment) @comment

; Directives
(version_directive) @keyword
(target_directive) @keyword
(address_size_directive) @keyword
(file_directive) @keyword
(section_directive) @keyword
(visibility_directive) @keyword
(pragma_directive) @keyword

; Keywords
[
  ".global"
  ".const"
  ".param"
  ".local"
  ".shared"
  ".tex"
  ".func"
  ".entry"
] @keyword

; Types
(data_type) @type

; Instructions
(opcode) @function

; Identifiers
(identifier) @variable

; Registers
(register) @variable

; Numbers
(number) @constant.numeric.integer
(float_literal) @constant.numeric.float

; Strings
(string) @string

; Labels
(label) @label
