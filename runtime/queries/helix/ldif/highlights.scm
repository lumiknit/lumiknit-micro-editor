; This Source Code Form is subject to the terms of the Mozilla Public
; License, v. 2.0. If a copy of the MPL was not distributed with this
; file, You can obtain one at https://mozilla.org/MPL/2.0/.
; From Helix (1a3fdfda6dfdda4567af6093a6249bb2bb422fc6), runtime/queries/ldif/highlights.scm.
(comment) @comment

(attributeType) @type.parameter

((distinguishedName
  (name
    (name_componet
      (attributeTypeAndValue
        (attributeType) @comment
        (string) @type.parameter
          )))) @comment)


(dn_spec) @constant
(changerecord) @constant
(mod_spec) @constant

(change_modify) @string

(value_spec) @keyword
