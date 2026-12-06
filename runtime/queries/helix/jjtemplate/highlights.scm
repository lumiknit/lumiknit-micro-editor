; This Source Code Form is subject to the terms of the Mozilla Public
; License, v. 2.0. If a copy of the MPL was not distributed with this
; file, You can obtain one at https://mozilla.org/MPL/2.0/.
; From Helix (1a3fdfda6dfdda4567af6093a6249bb2bb422fc6), runtime/queries/jjtemplate/highlights.scm.
(function ((identifier) @function))
; method calls
(term (_) ("." @punctuation) ((function ((identifier) @function.method))))

["(" ")"] @punctuation.bracket
"," @punctuation.delimiter

((identifier) @keyword.control.conditional (#eq? @keyword.control.conditional "if"))
((identifier) @keyword.control.repeat (#eq? @keyword.control.repeat "for"))

(term ((identifier) @variable))

[(infix_ops) "++"] @operator
[(string_literal) (raw_string_literal)] @string

(integer_literal) @constant.numeric.integer
