; This Source Code Form is subject to the terms of the Mozilla Public
; License, v. 2.0. If a copy of the MPL was not distributed with this
; file, You can obtain one at https://mozilla.org/MPL/2.0/.
; From Helix (1a3fdfda6dfdda4567af6093a6249bb2bb422fc6), runtime/queries/json-ld/highlights.scm.
; inherits: json

; https://www.w3.org/TR/json-ld/#syntax-tokens-and-keywords
((string (string_content) @keyword)
 (#any-of? @keyword
   "@base"
   "@container"
   "@context"
   "@direction"
   "@graph"
   "@id"
   "@import"
   "@included"
   "@index"
   "@json"
   "@language"
   "@list"
   "@nest"
   "@none"
   "@prefix"
   "@propagate"
   "@protected"
   "@reverse"
   "@set"
   "@type"
   "@value"
   "@version"
   "@vocab"))

((pair
  value: (string (string_content) @string.special.url))
 (#match? @string.special.url "^https?://"))

((array
  (string (string_content) @string.special.url))
  (#match? @string.special.url "^https?://"))

; https://www.w3.org/TR/json-ld/#dfn-base-direction
((pair
  key: (string (string_content) @keyword)
  value: (string (string_content) @type.enum.variant))
 (#eq? @keyword "@direction")
 (#any-of? @type.enum.variant "ltr" "rtl"))
