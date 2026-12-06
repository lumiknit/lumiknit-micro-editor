; This Source Code Form is subject to the terms of the Mozilla Public
; License, v. 2.0. If a copy of the MPL was not distributed with this
; file, You can obtain one at https://mozilla.org/MPL/2.0/.
; From Helix (1a3fdfda6dfdda4567af6093a6249bb2bb422fc6), runtime/queries/jjrevset/highlights.scm.
(at_op) @variable.builtin

[
  "::" ".."
  (negate_op)
  (union_op) (intersection_op) (difference_op)
] @operator

["(" ")"] @punctuation.bracket
"," @punctuation.delimiter
[(raw_string_literal) (string_literal)] @string

(function ((strict_identifier) @function))
(function (function_arguments (keyword_argument (strict_identifier) @variable.parameter)))

(primary ((identifier) @variable))

(string_pattern (strict_identifier) @keyword)
