# Third-party notices

The MIT license at the repository root applies to original Zeroframe material. Third-party content
and dependencies retain their own licenses.

- [Win11Debloat](https://github.com/Raphire/Win11Debloat): MIT. The copyright and permission notice for
  the app catalog reference is included below and retained in
  [known_apps.rs](crates/zeroframe-core/src/catalog/known_apps.rs).
- [docks-kit](https://github.com/DocksDocks/docks-kit): MIT, copyright 2026 DocksDocks. The copied agent-first
  checks in [agent-first-check.sh](scripts/agent-first-check.sh) are under that license. See the notice below.
- [NVIDIA Profile Inspector](https://github.com/Orbmu2k/nvidiaProfileInspector): MIT, copyright 2016 Orbmu2k. The `.nip`
  file that [nvidia_nip.rs](crates/zeroframe-core/src/scan/nvidia_nip.rs) writes (and tests) has the XML shape of its
  profile export. [nvidia_audit.rs](crates/zeroframe-core/src/scan/nvidia_audit.rs) takes the ID and the values of SILK
  Smoothness from its `Reference.xml`. See the notice below.
- [anomalyco/rune](https://github.com/anomalyco/rune) (`rev 4ce0eb7800e05c5a57cb05ca5437dd4ec06706e5`): MIT, copyright
  2026 Anomaly. The native desktop UI in `crates/zeroframe-app` is built on Rune. See the notice below.
- Rust crate dependencies are recorded in [Cargo.lock](Cargo.lock), and their consolidated runtime license and notice
  texts are generated into [assets/licenses/RUST_NOTICES.txt](assets/licenses/RUST_NOTICES.txt) and embedded directly
  into `Zeroframe.exe` (viewable via **Settings → Third-party licenses** or `Zeroframe.exe licenses`). Their respective
  license terms apply to components compiled into a release.
- SQLite journal and settings storage dynamically loads Windows' built-in `System32\winsqlite3.dll`
  ([winsqlite3.rs](crates/zeroframe-win/src/winsqlite3.rs)); Zeroframe does not ship or redistribute SQLite.

## anomalyco/rune MIT notice

MIT License

Copyright (c) 2026 Anomaly

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.

## docks-kit MIT notice

MIT License

Copyright (c) 2026 DocksDocks

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.

## NVIDIA Profile Inspector MIT notice

The MIT License (MIT)

Copyright (c) 2016 Orbmu2k

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.

## Win11Debloat MIT notice

MIT License

Copyright (c) 2020 Raphire (https://github.com/Raphire)

Permission is hereby granted, free of charge, to any person obtaining a copy
of this software and associated documentation files (the "Software"), to deal
in the Software without restriction, including without limitation the rights
to use, copy, modify, merge, publish, distribute, sublicense, and/or sell
copies of the Software, and to permit persons to whom the Software is
furnished to do so, subject to the following conditions:

The above copyright notice and this permission notice shall be included in all
copies or substantial portions of the Software.

THE SOFTWARE IS PROVIDED "AS IS", WITHOUT WARRANTY OF ANY KIND, EXPRESS OR
IMPLIED, INCLUDING BUT NOT LIMITED TO THE WARRANTIES OF MERCHANTABILITY,
FITNESS FOR A PARTICULAR PURPOSE AND NONINFRINGEMENT. IN NO EVENT SHALL THE
AUTHORS OR COPYRIGHT HOLDERS BE LIABLE FOR ANY CLAIM, DAMAGES OR OTHER
LIABILITY, WHETHER IN AN ACTION OF CONTRACT, TORT OR OTHERWISE, ARISING FROM,
OUT OF OR IN CONNECTION WITH THE SOFTWARE OR THE USE OR OTHER DEALINGS IN THE
SOFTWARE.
