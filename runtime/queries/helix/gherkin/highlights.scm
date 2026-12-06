; This Source Code Form is subject to the terms of the Mozilla Public
; License, v. 2.0. If a copy of the MPL was not distributed with this
; file, You can obtain one at https://mozilla.org/MPL/2.0/.
; From Helix (1a3fdfda6dfdda4567af6093a6249bb2bb422fc6), runtime/queries/gherkin/highlights.scm.
[
  (feature_keyword)
  (rule_keyword)
  (background_keyword)
  (scenario_keyword)
  (given_keyword)
  (when_keyword)
  (then_keyword)
  (and_keyword)
  (but_keyword)
  (asterisk_keyword)
] @keyword

(tag) @function
(doc_string) @string
(data_table) @special
(comment) @comment
