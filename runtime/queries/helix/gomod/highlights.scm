; This Source Code Form is subject to the terms of the Mozilla Public
; License, v. 2.0. If a copy of the MPL was not distributed with this
; file, You can obtain one at https://mozilla.org/MPL/2.0/.
; From Helix (1a3fdfda6dfdda4567af6093a6249bb2bb422fc6), runtime/queries/gomod/highlights.scm.
[
  "require"
  "replace"
  "go"
  "toolchain"
  "tool"
  "exclude"
  "retract"
  "module"
] @keyword

"=>" @operator

(comment) @comment

[
(version)
(go_version)
] @string
