# Third-party notices

Knit is licensed under the MIT License (see `LICENSE`). 配布する実行ファイルには、以下の第三者の
ソフトウェアが静的にリンクされ、または同梱されています。

このファイルは `scripts/package-mac.sh` / `scripts/package-win.sh` が
`THIRD_PARTY_NOTICES.txt` として配布物へ同梱します(内容はこのファイルが唯一の出所です)。

- 対象は `cargo tree --locked -e normal` で確認した通常依存(実行ファイルにリンクされるもの)です。
  proc-macro や build-dependencies など、ビルド時にだけ使う依存は含めていません。
- 版は `Cargo.lock` に固定された実際の解決結果です。
- ライセンス本文は同じものを1回だけ §2 に掲載し、クレートごとの著作権表示は §1 の表に書いています。
  複数のライセンスから選べるクレート(MIT OR Apache-2.0 等)は表に SPDX の表記をそのまま載せ、
  該当する本文をすべて §2 に用意しています。
- dist 列は、そのクレートが入る配布物(mac / win / android)です。

## 1. Rust crates

| crate | version | license | dist | copyright | repository |
|---|---|---|---|---|---|
| adler2 | 2.0.1 | 0BSD OR MIT OR Apache-2.0 | mac | Copyright (C) Jonas Schievink <jonasschievink@gmail.com> | https://github.com/oyvindln/adler2 |
| aead | 0.5.2 | MIT OR Apache-2.0 | mac, win, android | Copyright (c) 2019 The RustCrypto Project Developers<br>Copyright (c) 2019 MobileCoin, LLC | https://github.com/RustCrypto/traits |
| bitflags | 1.3.2 | MIT/Apache-2.0 | mac | Copyright (c) 2014 The Rust Project Developers | https://github.com/bitflags/bitflags |
| blake2 | 0.10.6 | MIT OR Apache-2.0 | mac, win, android | Copyright (c) 2015-2016 The blake2-rfc Developers, Cesar Barros<br>Copyright (c) 2017 Artyom Pavlov | https://github.com/RustCrypto/hashes |
| block-buffer | 0.10.4 | MIT OR Apache-2.0 | mac, win, android | Copyright (c) 2018-2019 The RustCrypto Project Developers | https://github.com/RustCrypto/utils |
| cfg-if | 1.0.5 | MIT OR Apache-2.0 | mac, win, android | Copyright (c) 2014 Alex Crichton | https://github.com/rust-lang/cfg-if |
| chacha20 | 0.9.1 | Apache-2.0 OR MIT | mac, win, android | Copyright (c) 2019-2023 The RustCrypto Project Developers | https://github.com/RustCrypto/stream-ciphers |
| chacha20poly1305 | 0.10.1 | Apache-2.0 OR MIT | mac, win, android | Copyright (c) 2019 The RustCrypto Project Developers | https://github.com/RustCrypto/AEADs/tree/master/chacha20poly1305 |
| cipher | 0.4.4 | MIT OR Apache-2.0 | mac, win, android | Copyright (c) 2016-2020 RustCrypto Developers | https://github.com/RustCrypto/traits |
| cpufeatures | 0.2.17 | MIT OR Apache-2.0 | mac, win, android | Copyright (c) 2020-2025 The RustCrypto Project Developers | https://github.com/RustCrypto/utils |
| crc32fast | 1.5.2 | MIT OR Apache-2.0 | mac | Copyright (c) 2018 Sam Rijs, Alex Crichton and contributors | https://github.com/srijs/rust-crc32fast |
| crypto-common | 0.1.7 | MIT OR Apache-2.0 | mac, win, android | Copyright (c) 2021 RustCrypto Developers | https://github.com/RustCrypto/traits |
| curve25519-dalek | 4.1.3 | BSD-3-Clause | mac, win, android | Copyright (c) 2016-2021 isis agora lovecruft. All rights reserved.<br>Copyright (c) 2016-2021 Henry de Valence. All rights reserved.<br>Copyright (c) 2012 The Go Authors. All rights reserved. | https://github.com/dalek-cryptography/curve25519-dalek/tree/main/curve25519-dalek |
| digest | 0.10.7 | MIT OR Apache-2.0 | mac, win, android | Copyright (c) 2017 Artyom Pavlov | https://github.com/RustCrypto/traits |
| ed25519 | 2.2.3 | Apache-2.0 OR MIT | mac, win, android | Copyright 2018-2022 RustCrypto Developers<br>Copyright (c) 2018-2023 RustCrypto Developers | https://github.com/RustCrypto/signatures/tree/master/ed25519 |
| ed25519-dalek | 2.2.0 | BSD-3-Clause | mac, win, android | Copyright (c) 2017-2019 isis agora lovecruft. All rights reserved. | https://github.com/dalek-cryptography/curve25519-dalek/tree/main/ed25519-dalek |
| fdeflate | 0.3.7 | MIT OR Apache-2.0 | mac | (同梱のライセンスファイルに著作権表示の記載なし) | https://github.com/image-rs/fdeflate |
| flate2 | 1.1.10 | MIT OR Apache-2.0 | mac | Copyright (c) 2014-2026 Alex Crichton | https://github.com/rust-lang/flate2-rs |
| generic-array | 0.14.7 | MIT | mac, win, android | Copyright (c) 2015 Bartłomiej Kamiński | https://github.com/fizyk20/generic-array.git |
| getrandom | 0.2.17 | MIT OR Apache-2.0 | mac, win, android | Copyright (c) 2018-2024 The rust-random Project Developers<br>Copyright (c) 2014 The Rust Project Developers | https://github.com/rust-random/getrandom |
| getrandom | 0.3.4 | MIT OR Apache-2.0 | mac, win, android | Copyright (c) 2018-2025 The rust-random Project Developers<br>Copyright (c) 2014 The Rust Project Developers | https://github.com/rust-random/getrandom |
| hkdf | 0.12.4 | MIT OR Apache-2.0 | mac, win, android | Copyright (c) 2015-2018 Vlad Filippov<br>Copyright (c) 2018-2021 RustCrypto Developers | https://github.com/RustCrypto/KDFs/ |
| hmac | 0.12.1 | MIT OR Apache-2.0 | mac, win, android | Copyright (c) 2017 Artyom Pavlov | https://github.com/RustCrypto/MACs |
| inout | 0.1.4 | MIT OR Apache-2.0 | mac, win, android | Copyright (c) 2022 The RustCrypto Project Developers<br>Copyright (c) 2022 Artyom Pavlov | https://github.com/RustCrypto/utils |
| itoa | 1.0.18 | MIT OR Apache-2.0 | mac, win, android | (同梱のライセンスファイルに著作権表示の記載なし) | https://github.com/dtolnay/itoa |
| libc | 0.2.191 | MIT OR Apache-2.0 | mac, android | Copyright (c) The Rust Project Developers | https://github.com/rust-lang/libc |
| memchr | 2.8.3 | Unlicense OR MIT | mac, win, android | Copyright (c) 2015 Andrew Gallant | https://github.com/BurntSushi/memchr |
| miniz_oxide | 0.8.9 | MIT OR Zlib OR Apache-2.0 | mac | Copyright 2013-2014 RAD Game Tools and Valve Software<br>Copyright 2010-2014 Rich Geldreich and Tenacious Software LLC<br>Copyright (c) 2017 Frommi<br>Copyright (c) 2017-2024 oyvindln<br>Copyright (c) 2020 Frommi | https://github.com/Frommi/miniz_oxide/tree/master/miniz_oxide |
| miniz_oxide | 0.9.1 | MIT OR Zlib OR Apache-2.0 | mac | Copyright 2013-2014 RAD Game Tools and Valve Software<br>Copyright 2010-2014 Rich Geldreich and Tenacious Software LLC<br>Copyright (c) 2017 Frommi<br>Copyright (c) 2017-2024 oyvindln<br>Copyright (c) 2020 Frommi | https://github.com/Frommi/miniz_oxide/tree/master/miniz_oxide |
| opaque-debug | 0.3.1 | MIT OR Apache-2.0 | mac, win, android | Copyright (c) 2018-2024 The RustCrypto Project Developers | https://github.com/RustCrypto/utils |
| png | 0.17.16 | MIT OR Apache-2.0 | mac | Copyright (c) 2015 nwin | https://github.com/image-rs/image-png |
| poly1305 | 0.8.0 | Apache-2.0 OR MIT | mac, win, android | Copyright (c) 2015-2019 RustCrypto Developers | https://github.com/RustCrypto/universal-hashes |
| rand_core | 0.6.4 | MIT OR Apache-2.0 | mac, win, android | Copyright 2018 Developers of the Rand project<br>Copyright (c) 2014 The Rust Project Developers | https://github.com/rust-random/rand |
| ring | 0.17.14 | Apache-2.0 AND ISC | mac, win, android | Copyright (c) 2009 The Go Authors. All rights reserved.<br>Copyright 2015 The Chromium Authors. All rights reserved.<br>Copyright 2015-2025 Brian Smith. | https://github.com/briansmith/ring |
| serde | 1.0.229 | MIT OR Apache-2.0 | mac, win, android | (同梱のライセンスファイルに著作権表示の記載なし) | https://github.com/serde-rs/serde |
| serde_core | 1.0.229 | MIT OR Apache-2.0 | mac, win, android | (同梱のライセンスファイルに著作権表示の記載なし) | https://github.com/serde-rs/serde |
| serde_json | 1.0.154 | MIT OR Apache-2.0 | mac, win, android | (同梱のライセンスファイルに著作権表示の記載なし) | https://github.com/serde-rs/json |
| sha2 | 0.10.9 | MIT OR Apache-2.0 | mac, win, android | Copyright (c) 2006-2009 Graydon Hoare<br>Copyright (c) 2009-2013 Mozilla Foundation<br>Copyright (c) 2016 Artyom Pavlov | https://github.com/RustCrypto/hashes |
| signature | 2.2.0 | Apache-2.0 OR MIT | mac, win, android | Copyright (c) 2018-2023 RustCrypto Developers | https://github.com/RustCrypto/traits/tree/master/signature |
| simd-adler32 | 0.3.10 | MIT | mac | Copyright (c) [2021] [Marvin Countryman] | https://github.com/mcountryman/simd-adler32 |
| snow | 0.10.0 | Apache-2.0 OR MIT | mac, win, android | Copyright (c) 2021 Jake McGinty | https://github.com/mcginty/snow |
| socket2 | 0.5.10 | MIT OR Apache-2.0 | mac, win, android | Copyright (c) 2014 Alex Crichton | https://github.com/rust-lang/socket2 |
| spake2 | 0.4.0 | MIT OR Apache-2.0 | mac, win, android | Copyright (c) 2017-2023 Brian Warner | https://github.com/RustCrypto/PAKEs/tree/master/spake2 |
| subtle | 2.6.1 | BSD-3-Clause | mac, win, android | Copyright (c) 2016-2017 Isis Agora Lovecruft, Henry de Valence. All rights reserved.<br>Copyright (c) 2016-2024 Isis Agora Lovecruft. All rights reserved. | https://github.com/dalek-cryptography/subtle |
| typenum | 1.20.1 | MIT OR Apache-2.0 | mac, win, android | Copyright 2014 Paho Lurie-Gregg<br>Copyright (c) 2014 Paho Lurie-Gregg | https://github.com/paholg/typenum |
| universal-hash | 0.5.1 | MIT OR Apache-2.0 | mac, win, android | Copyright (c) 2019-2020 RustCrypto Developers | https://github.com/RustCrypto/traits |
| untrusted | 0.9.0 | ISC | mac, win, android | Copyright 2015-2016 Brian Smith. | https://github.com/briansmith/untrusted |
| webview2-com | 0.39.1 | MIT | win | (ライセンス本文ファイルの同梱なし。Cargo.toml の license 宣言のみ) | https://github.com/wravery/webview2-rs |
| webview2-com-sys | 0.39.1 | MIT | win | (ライセンス本文ファイルの同梱なし。Cargo.toml の license 宣言のみ) | https://github.com/wravery/webview2-rs |
| windows | 0.62.2 | MIT OR Apache-2.0 | win | Copyright (c) Microsoft Corporation. | https://github.com/microsoft/windows-rs |
| windows-collections | 0.3.2 | MIT OR Apache-2.0 | win | Copyright (c) Microsoft Corporation. | https://github.com/microsoft/windows-rs |
| windows-core | 0.62.2 | MIT OR Apache-2.0 | win | Copyright (c) Microsoft Corporation. | https://github.com/microsoft/windows-rs |
| windows-future | 0.3.2 | MIT OR Apache-2.0 | win | Copyright (c) Microsoft Corporation. | https://github.com/microsoft/windows-rs |
| windows-link | 0.2.1 | MIT OR Apache-2.0 | win | Copyright (c) Microsoft Corporation. | https://github.com/microsoft/windows-rs |
| windows-numerics | 0.3.1 | MIT OR Apache-2.0 | win | Copyright (c) Microsoft Corporation. | https://github.com/microsoft/windows-rs |
| windows-result | 0.4.1 | MIT OR Apache-2.0 | win | Copyright (c) Microsoft Corporation. | https://github.com/microsoft/windows-rs |
| windows-strings | 0.5.1 | MIT OR Apache-2.0 | win | Copyright (c) Microsoft Corporation. | https://github.com/microsoft/windows-rs |
| windows-sys | 0.52.0 | MIT OR Apache-2.0 | win | Copyright (c) Microsoft Corporation. | https://github.com/microsoft/windows-rs |
| windows-sys | 0.59.0 | MIT OR Apache-2.0 | win | Copyright (c) Microsoft Corporation. | https://github.com/microsoft/windows-rs |
| windows-targets | 0.52.6 | MIT OR Apache-2.0 | win | Copyright (c) Microsoft Corporation. | https://github.com/microsoft/windows-rs |
| windows-threading | 0.2.1 | MIT OR Apache-2.0 | win | Copyright (c) Microsoft Corporation. | https://github.com/microsoft/windows-rs |
| windows_x86_64_gnu | 0.52.6 | MIT OR Apache-2.0 | win | Copyright (c) Microsoft Corporation. | https://github.com/microsoft/windows-rs |
| zeroize | 1.9.1 | Apache-2.0 OR MIT | mac, win, android | Copyright (c) 2018-2026 The RustCrypto Project Developers | https://github.com/RustCrypto/utils |
| zmij | 1.0.23 | MIT | mac, win, android | (同梱のライセンスファイルに著作権表示の記載なし) | https://github.com/dtolnay/zmij |

補足: `ring` には BoringSSL 由来のコードと once_cell 由来の polyfill が含まれ、それぞれの表示は
同梱の `LICENSE-BoringSSL` / `LICENSE-other-bits` に従って維持しています(条項は Apache-2.0・
ISC・MIT で、いずれも §2 にあります)。

## 2. License texts

### MIT License

著作権表示はクレートごとに異なるため、それぞれ §1 の表に掲げています。以下は条項の本文です。

```text
Permission is hereby granted, free of charge, to any
person obtaining a copy of this software and associated
documentation files (the "Software"), to deal in the
Software without restriction, including without
limitation the rights to use, copy, modify, merge,
publish, distribute, sublicense, and/or sell copies of
the Software, and to permit persons to whom the Software
is furnished to do so, subject to the following
conditions:

The above copyright notice and this permission notice
shall be included in all copies or substantial portions
of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF
ANY KIND, EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED
TO THE WARRANTIES OF MERCHANTABILITY, FITNESS FOR A
PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT
SHALL THE AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY
CLAIM, DAMAGES OR OTHER LIABILITY, WHETHER IN AN ACTION
OF CONTRACT, TORT OR OTHERWISE, ARISING FROM, OUT OF OR
IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER
DEALINGS IN THE SOFTWARE.
```

### Apache License 2.0

```text
                              Apache License
                        Version 2.0, January 2004
                     http://www.apache.org/licenses/

TERMS AND CONDITIONS FOR USE, REPRODUCTION, AND DISTRIBUTION

1. Definitions.

   "License" shall mean the terms and conditions for use, reproduction,
   and distribution as defined by Sections 1 through 9 of this document.

   "Licensor" shall mean the copyright owner or entity authorized by
   the copyright owner that is granting the License.

   "Legal Entity" shall mean the union of the acting entity and all
   other entities that control, are controlled by, or are under common
   control with that entity. For the purposes of this definition,
   "control" means (i) the power, direct or indirect, to cause the
   direction or management of such entity, whether by contract or
   otherwise, or (ii) ownership of fifty percent (50%) or more of the
   outstanding shares, or (iii) beneficial ownership of such entity.

   "You" (or "Your") shall mean an individual or Legal Entity
   exercising permissions granted by this License.

   "Source" form shall mean the preferred form for making modifications,
   including but not limited to software source code, documentation
   source, and configuration files.

   "Object" form shall mean any form resulting from mechanical
   transformation or translation of a Source form, including but
   not limited to compiled object code, generated documentation,
   and conversions to other media types.

   "Work" shall mean the work of authorship, whether in Source or
   Object form, made available under the License, as indicated by a
   copyright notice that is included in or attached to the work
   (an example is provided in the Appendix below).

   "Derivative Works" shall mean any work, whether in Source or Object
   form, that is based on (or derived from) the Work and for which the
   editorial revisions, annotations, elaborations, or other modifications
   represent, as a whole, an original work of authorship. For the purposes
   of this License, Derivative Works shall not include works that remain
   separable from, or merely link (or bind by name) to the interfaces of,
   the Work and Derivative Works thereof.

   "Contribution" shall mean any work of authorship, including
   the original version of the Work and any modifications or additions
   to that Work or Derivative Works thereof, that is intentionally
   submitted to Licensor for inclusion in the Work by the copyright owner
   or by an individual or Legal Entity authorized to submit on behalf of
   the copyright owner. For the purposes of this definition, "submitted"
   means any form of electronic, verbal, or written communication sent
   to the Licensor or its representatives, including but not limited to
   communication on electronic mailing lists, source code control systems,
   and issue tracking systems that are managed by, or on behalf of, the
   Licensor for the purpose of discussing and improving the Work, but
   excluding communication that is conspicuously marked or otherwise
   designated in writing by the copyright owner as "Not a Contribution."

   "Contributor" shall mean Licensor and any individual or Legal Entity
   on behalf of whom a Contribution has been received by Licensor and
   subsequently incorporated within the Work.

2. Grant of Copyright License. Subject to the terms and conditions of
   this License, each Contributor hereby grants to You a perpetual,
   worldwide, non-exclusive, no-charge, royalty-free, irrevocable
   copyright license to reproduce, prepare Derivative Works of,
   publicly display, publicly perform, sublicense, and distribute the
   Work and such Derivative Works in Source or Object form.

3. Grant of Patent License. Subject to the terms and conditions of
   this License, each Contributor hereby grants to You a perpetual,
   worldwide, non-exclusive, no-charge, royalty-free, irrevocable
   (except as stated in this section) patent license to make, have made,
   use, offer to sell, sell, import, and otherwise transfer the Work,
   where such license applies only to those patent claims licensable
   by such Contributor that are necessarily infringed by their
   Contribution(s) alone or by combination of their Contribution(s)
   with the Work to which such Contribution(s) was submitted. If You
   institute patent litigation against any entity (including a
   cross-claim or counterclaim in a lawsuit) alleging that the Work
   or a Contribution incorporated within the Work constitutes direct
   or contributory patent infringement, then any patent licenses
   granted to You under this License for that Work shall terminate
   as of the date such litigation is filed.

4. Redistribution. You may reproduce and distribute copies of the
   Work or Derivative Works thereof in any medium, with or without
   modifications, and in Source or Object form, provided that You
   meet the following conditions:

   (a) You must give any other recipients of the Work or
       Derivative Works a copy of this License; and

   (b) You must cause any modified files to carry prominent notices
       stating that You changed the files; and

   (c) You must retain, in the Source form of any Derivative Works
       that You distribute, all copyright, patent, trademark, and
       attribution notices from the Source form of the Work,
       excluding those notices that do not pertain to any part of
       the Derivative Works; and

   (d) If the Work includes a "NOTICE" text file as part of its
       distribution, then any Derivative Works that You distribute must
       include a readable copy of the attribution notices contained
       within such NOTICE file, excluding those notices that do not
       pertain to any part of the Derivative Works, in at least one
       of the following places: within a NOTICE text file distributed
       as part of the Derivative Works; within the Source form or
       documentation, if provided along with the Derivative Works; or,
       within a display generated by the Derivative Works, if and
       wherever such third-party notices normally appear. The contents
       of the NOTICE file are for informational purposes only and
       do not modify the License. You may add Your own attribution
       notices within Derivative Works that You distribute, alongside
       or as an addendum to the NOTICE text from the Work, provided
       that such additional attribution notices cannot be construed
       as modifying the License.

   You may add Your own copyright statement to Your modifications and
   may provide additional or different license terms and conditions
   for use, reproduction, or distribution of Your modifications, or
   for any such Derivative Works as a whole, provided Your use,
   reproduction, and distribution of the Work otherwise complies with
   the conditions stated in this License.

5. Submission of Contributions. Unless You explicitly state otherwise,
   any Contribution intentionally submitted for inclusion in the Work
   by You to the Licensor shall be under the terms and conditions of
   this License, without any additional terms or conditions.
   Notwithstanding the above, nothing herein shall supersede or modify
   the terms of any separate license agreement you may have executed
   with Licensor regarding such Contributions.

6. Trademarks. This License does not grant permission to use the trade
   names, trademarks, service marks, or product names of the Licensor,
   except as required for reasonable and customary use in describing the
   origin of the Work and reproducing the content of the NOTICE file.

7. Disclaimer of Warranty. Unless required by applicable law or
   agreed to in writing, Licensor provides the Work (and each
   Contributor provides its Contributions) on an "AS IS" BASIS,
   WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or
   implied, including, without limitation, any warranties or conditions
   of TITLE, NON-INFRINGEMENT, MERCHANTABILITY, or FITNESS FOR A
   PARTICULAR PURPOSE. You are solely responsible for determining the
   appropriateness of using or redistributing the Work and assume any
   risks associated with Your exercise of permissions under this License.

8. Limitation of Liability. In no event and under no legal theory,
   whether in tort (including negligence), contract, or otherwise,
   unless required by applicable law (such as deliberate and grossly
   negligent acts) or agreed to in writing, shall any Contributor be
   liable to You for damages, including any direct, indirect, special,
   incidental, or consequential damages of any character arising as a
   result of this License or out of the use or inability to use the
   Work (including but not limited to damages for loss of goodwill,
   work stoppage, computer failure or malfunction, or any and all
   other commercial damages or losses), even if such Contributor
   has been advised of the possibility of such damages.

9. Accepting Warranty or Additional Liability. While redistributing
   the Work or Derivative Works thereof, You may choose to offer,
   and charge a fee for, acceptance of support, warranty, indemnity,
   or other liability obligations and/or rights consistent with this
   License. However, in accepting such obligations, You may act only
   on Your own behalf and on Your sole responsibility, not on behalf
   of any other Contributor, and only if You agree to indemnify,
   defend, and hold each Contributor harmless for any liability
   incurred by, or claims asserted against, such Contributor by reason
   of your accepting any such warranty or additional liability.

END OF TERMS AND CONDITIONS

APPENDIX: How to apply the Apache License to your work.

   To apply the Apache License to your work, attach the following
   boilerplate notice, with the fields enclosed by brackets "[]"
   replaced with your own identifying information. (Don't include
   the brackets!)  The text should be enclosed in the appropriate
   comment syntax for the file format. We also recommend that a
   file or class name and description of purpose be included on the
   same "printed page" as the copyright notice for easier
   identification within third-party archives.

Copyright [yyyy] [name of copyright owner]

Licensed under the Apache License, Version 2.0 (the "License");
you may not use this file except in compliance with the License.
You may obtain a copy of the License at

   http://www.apache.org/licenses/LICENSE-2.0

Unless required by applicable law or agreed to in writing, software
distributed under the License is distributed on an "AS IS" BASIS,
WITHOUT WARRANTIES OR CONDITIONS OF ANY KIND, either express or implied.
See the License for the specific language governing permissions and
limitations under the License.
```

### BSD 3-Clause License

著作権表示はクレートごとに異なるため、それぞれ §1 の表に掲げています。以下は条項の本文です。

```text
Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions are
met:

1. Redistributions of source code must retain the above copyright
notice, this list of conditions and the following disclaimer.

2. Redistributions in binary form must reproduce the above copyright
notice, this list of conditions and the following disclaimer in the
documentation and/or other materials provided with the distribution.

3. Neither the name of the copyright holder nor the names of its
contributors may be used to endorse or promote products derived from
this software without specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS
IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED
TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A
PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT
HOLDER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT LIMITED
TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE, DATA, OR
PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY THEORY OF
LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT (INCLUDING
NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE OF THIS
SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
```

### ISC License

著作権表示はクレートごとに異なるため、それぞれ §1 の表に掲げています。以下は条項の本文です。

```text
Permission to use, copy, modify, and/or distribute this software for any
purpose with or without fee is hereby granted, provided that the above
copyright notice and this permission notice appear in all copies.

THE SOFTWARE IS PROVIDED "AS IS" AND THE AUTHORS DISCLAIM ALL WARRANTIES
WITH REGARD TO THIS SOFTWARE INCLUDING ALL IMPLIED WARRANTIES OF
MERCHANTABILITY AND FITNESS. IN NO EVENT SHALL THE AUTHORS BE LIABLE FOR
ANY SPECIAL, DIRECT, INDIRECT, OR CONSEQUENTIAL DAMAGES OR ANY DAMAGES
WHATSOEVER RESULTING FROM LOSS OF USE, DATA OR PROFITS, WHETHER IN AN
ACTION OF CONTRACT, NEGLIGENCE OR OTHER TORTIOUS ACTION, ARISING OUT OF
OR IN CONNECTION WITH THE USE OR PERFORMANCE OF THIS SOFTWARE.
```

### The Unlicense

```text
This is free and unencumbered software released into the public domain.

Anyone is free to copy, modify, publish, use, compile, sell, or
distribute this software, either in source code form or as a compiled
binary, for any purpose, commercial or non-commercial, and by any
means.

In jurisdictions that recognize copyright laws, the author or authors
of this software dedicate any and all copyright interest in the
software to the public domain. We make this dedication for the benefit
of the public at large and to the detriment of our heirs and
successors. We intend this dedication to be an overt act of
relinquishment in perpetuity of all present and future rights to this
software under copyright law.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND,
EXPRESS OR IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF
MERCHANTABILITY, FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT.
IN NO EVENT SHALL THE AUTHORS BE LIABLE FOR ANY CLAIM, DAMAGES OR
OTHER LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE,
ARISING FROM, OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR
OTHER DEALINGS IN THE SOFTWARE.

For more information, please refer to <http://unlicense.org/>
```

### zlib License

著作権表示はクレートごとに異なるため、それぞれ §1 の表に掲げています。以下は条項の本文です。

```text
This software is provided 'as-is', without any express or implied warranty. In no event will the authors be held liable for any damages arising from the use of this software.

Permission is granted to anyone to use this software for any purpose, including commercial applications, and to alter it and redistribute it freely, subject to the following restrictions:

1. The origin of this software must not be misrepresented; you must not claim that you wrote the original software. If you use this software in a product, an acknowledgment in the product documentation would be appreciated but is not required.

2. Altered source versions must be plainly marked as such, and must not be misrepresented as being the original software.

3. This notice may not be removed or altered from any source distribution.
```

### BSD Zero Clause License (0BSD)

著作権表示はクレートごとに異なるため、それぞれ §1 の表に掲げています。以下は条項の本文です。

```text
Permission to use, copy, modify, and/or distribute this software for
any purpose with or without fee is hereby granted.

THE SOFTWARE IS PROVIDED "AS IS" AND THE AUTHOR DISCLAIMS ALL WARRANTIES
WITH REGARD TO THIS SOFTWARE INCLUDING ALL IMPLIED WARRANTIES OF
MERCHANTABILITY AND FITNESS. IN NO EVENT SHALL THE AUTHOR BE LIABLE FOR
ANY SPECIAL, DIRECT, INDIRECT, OR CONSEQUENTIAL DAMAGES OR ANY DAMAGES
WHATSOEVER RESULTING FROM LOSS OF USE, DATA OR PROFITS, WHETHER IN
AN ACTION OF CONTRACT, NEGLIGENCE OR OTHER TORTIOUS ACTION, ARISING OUT
OF OR IN CONNECTION WITH THE USE OR PERFORMANCE OF THIS SOFTWARE.
```

## 3. Platform components

### LLVM compiler-rt (`libclang_rt.osx.a`) — macOS

- 同梱形態: 静的リンク。`crates/mac/build.rs` が `xcrun clang -print-runtime-dir` の
  `libclang_rt.osx.a` を探し、`-lstatic=clang_rt.osx` でリンクします(clang 21 以降が
  `-fobjc-arc` で出す `___isPlatformVersionAtLeast` の参照を解決するため)。
- ライセンス: Apache License 2.0 with LLVM Exceptions
- 著作権: LLVM Project contributors
- 公式: https://llvm.org/LICENSE.txt
- 本文の同梱要確認: LLVM Exceptions 付きの全文はローカルの Command Line Tools 内に
  見つからなかったため、この文書には掲載していません(Apache-2.0 部分の本文だけは §2 にあります)。
  配布前に https://llvm.org/LICENSE.txt の本文を確認し、必要なら同梱してください。

### Mozc — Android 版

- 対象: Android アプリ(APK)。入力エンジンと公開辞書を端末内で使います
  (経緯と固定版は `android/third-party/Mozc.md` を参照)。
- ライセンス: BSD 3-Clause
- 著作権: Copyright 2010-2018, Google Inc. All rights reserved.
  (同梱辞書は Nara Institute of Science and Technology ほかの表示を含みます)
- 本文: `android/app/src/main/assets/licenses/Mozc.txt`(辞書は `Mozc-dictionary.txt`)を
  APK に同梱しています。条項は §2 の BSD 3-Clause License と同じです。

### Microsoft Edge WebView2 SDK (`WebView2Loader.dll`) — Windows

- 同梱形態: `scripts/package-win.sh` が webview2-com-sys のビルド成果物から
  `WebView2Loader.dll` を同梱します(設定画面を WebView2 で表示するために必要)。
- ライセンス: Microsoft Edge WebView2 SDK の条項に従います
  (配布元: https://www.nuget.org/packages/Microsoft.Web.WebView2)。
- 要確認: ライセンス本文はローカル(レジストリの webview2-com / webview2-com-sys と
  そのビルド成果物)に同梱されておらず、内容を確認できませんでした。本文はこの文書へ
  転載していません。配布前に上流の条項を確認し、必要なら本文を同梱してください。

## 4. Other bundled assets

- `AppIcon.icns` / `app.ico` / `social-icon-400.png`: このプロジェクトの `icongen`
  (`crates/mac` の bin)で生成した自作物で、第三者の素材は含みません。
- `README-Mac.txt` / `README-win.txt` / `install.bat` / `run_knit.bat` など: このプロジェクトの
  ファイルです(第三者資産はありません)。
- PNG の符号化には `png` クレート(§1)を使っています。

## 5. DeskPad — CGVirtualDisplayPrivate.h

- Source: https://github.com/Stengo/DeskPad (`DeskPad/CGVirtualDisplayPrivate.h`)
- Header originally written by Khaos Tian (VirtualDisplayExp, 2021)
- Included unchanged as `third_party/deskpad/CGVirtualDisplayPrivate.h`
  (used as the reference for the private CoreGraphics virtual display interface)
- License: MIT (full text in `third_party/deskpad/LICENSE`; 条項の本文は §2 の MIT License に
  1回だけ掲載しています)

Copyright (c) 2022 Bastian Andelefski

## 6. 一覧の作り直し方

依存を足し引きしたら、次の3つで通常依存を洗い出し、§1 を更新します(ビルドはしません)。

```sh
cargo tree --locked -e normal -p knit-mac
cargo tree --locked -e normal -p knit-win --target x86_64-pc-windows-gnu
cargo tree --locked -e normal -p knit-android-bridge --target aarch64-linux-android
```

ライセンス識別子・著作権表示・リポジトリは、ローカルのレジストリ
(`~/.cargo/registry/src/*/<name>-<version>/` の `Cargo.toml` と `LICENSE*` / `COPYING*`)だけを
根拠にしています。本文をローカルで確認できないものは「要確認」と明記し、本文を作りません。
