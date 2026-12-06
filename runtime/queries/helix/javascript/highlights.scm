; This Source Code Form is subject to the terms of the Mozilla Public
; License, v. 2.0. If a copy of the MPL was not distributed with this
; file, You can obtain one at https://mozilla.org/MPL/2.0/.
; From Helix (1a3fdfda6dfdda4567af6093a6249bb2bb422fc6), runtime/queries/javascript/highlights.scm.
; See runtime/queries/ecma/README.md for more info.

; inherits: ecma,_javascript

; `using` / `await using` resource-management declarations (TC39). Kept here
; rather than in shared ecma/ because the pinned typescript grammar has no
; `using` token yet (move to ecma when typescript gains it).
"using" @keyword.storage.modifier
