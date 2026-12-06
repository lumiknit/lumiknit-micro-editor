; This Source Code Form is subject to the terms of the Mozilla Public
; License, v. 2.0. If a copy of the MPL was not distributed with this
; file, You can obtain one at https://mozilla.org/MPL/2.0/.
; From Helix (1a3fdfda6dfdda4567af6093a6249bb2bb422fc6), runtime/queries/embedded-perl/highlights.scm.
; Comments
([
  (comment_tag)
  (line_comment)
] @comment)

; Tag and line directive delimiters
(code_tag "<%" @keyword.directive)
(expression_tag "<%=" @keyword.directive)
(raw_expression_tag "<%==" @keyword.directive)
(comment_tag "<%#" @keyword.directive)

(line_code "%" @keyword.directive)
(line_expression "%=" @keyword.directive)
(line_raw_expression "%==" @keyword.directive)
(line_comment "%#" @keyword.directive)
(line_escaped_percent "%%" @constant.character.escape)

(escaped_open_tag) @constant.character.escape

(tag_close "%>" @keyword.directive)
(tag_close "=" @keyword.directive "%>" @keyword.directive)
