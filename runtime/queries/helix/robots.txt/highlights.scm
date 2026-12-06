; This Source Code Form is subject to the terms of the Mozilla Public
; License, v. 2.0. If a copy of the MPL was not distributed with this
; file, You can obtain one at https://mozilla.org/MPL/2.0/.
; From Helix (1a3fdfda6dfdda4567af6093a6249bb2bb422fc6), runtime/queries/robots.txt/highlights.scm.
(comment) @comment

(directive) @attribute

(rule (unknownDirective) @attribute) @diagnostic.error

(userAgent) @namespace

(value) @string

((value) @string.special.path
  (#match? @string.special.path "^/"))

((value) @ui.text.directory
  (#match? @ui.text.directory "^/.+/$"))

((value) @operator
  (#match? @operator "\\*"))

(rule
  (directive (sitemap))
  (value) @string.special.url)

(rule
  (directive (crawlDelay))
  (value) @constant.numeric.integer)

":" @punctuation.delimiter
