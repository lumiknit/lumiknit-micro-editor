; This Source Code Form is subject to the terms of the Mozilla Public
; License, v. 2.0. If a copy of the MPL was not distributed with this
; file, You can obtain one at https://mozilla.org/MPL/2.0/.
; From Helix (1a3fdfda6dfdda4567af6093a6249bb2bb422fc6), runtime/queries/basic/highlights.scm.
; Keywords
[
  "PRINT"
  "LET"
  "IF"
  "THEN"
  "GOTO"
  "GOSUB"
  "RETURN"
  "FOR"
  "TO"
  "STEP"
  "NEXT"
  "INPUT"
  "END"
  "REM"
  "DATA"
  "READ"
  "DIM"
] @keyword

; Logical operators
[
  "AND"
  "and"
  "OR"
  "or"
  "NOT"
] @keyword.operator

; Comments
(comment) @comment
(rem_statement) @comment

; Function calls
(function_call) @function

; Numbers
(line_number) @constant.numeric
(number) @constant.numeric

; Strings
(string) @string

; Operators
[
  "="
  "<>"
  "<"
  ">"
  "<="
  ">="
  "+"
  "-"
  "*"
  "/"
  "^"
] @operator

; Punctuation
[
  "("
  ")"
] @punctuation.bracket

[
  ","
  ";"
] @punctuation.delimiter

; Variables
(identifier) @variable
