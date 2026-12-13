# Third-party notices

rust-aec is MIT-licensed (see `LICENSE`). The programs `rust-aec.exe` and `rust-aec-bench.exe` also
contain the libraries below, each under its own licence. This file carries the notices those
licences ask to be kept with copies of the software.

## sonora (the echo canceller)

The canceller is [sonora](https://github.com/dignifiedquire/sonora), a Rust port of the audio
processing of the WebRTC project. BSD 3-Clause licence. Crates: `sonora` 0.1.0, `sonora-aec3` 0.1.0, `sonora-agc2` 0.1.0, `sonora-common-audio` 0.1.0, `sonora-fft` 0.1.0, `sonora-ns` 0.1.0, `sonora-simd` 0.1.0.

`sonora-aec3` is included as a modified copy in `vendor/sonora-aec3` (a fix in
`adaptive_fir_filter.rs` and a hook for overriding the default configuration in `config.rs`).

```
Copyright (c) 2011, The WebRTC Project Authors. All rights reserved.
Copyright (c) 2016, Arun Raghavan and contributors. All rights reserved.
Copyright (c) 2026, dignifiedquire. All rights reserved.

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions are
met:

  * Redistributions of source code must retain the above copyright
    notice, this list of conditions and the following disclaimer.

  * Redistributions in binary form must reproduce the above copyright
    notice, this list of conditions and the following disclaimer in
    the documentation and/or other materials provided with the
    distribution.

  * Neither the name of Google nor the names of its contributors may
    be used to endorse or promote products derived from this software
    without specific prior written permission.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS
"AS IS" AND ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT
LIMITED TO, THE IMPLIED WARRANTIES OF MERCHANTABILITY AND FITNESS FOR
A PARTICULAR PURPOSE ARE DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT
HOLDER OR CONTRIBUTORS BE LIABLE FOR ANY DIRECT, INDIRECT, INCIDENTAL,
SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES (INCLUDING, BUT NOT
LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES; LOSS OF USE,
DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND ON ANY
THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
(INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE
OF THIS SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
```

## Libraries under the MIT licence

Where a library offers a choice of licences, it is used under the MIT licence.

| Library | Version | Copyright line in its licence file | Source |
|---|---|---|---|
| `anyhow` | 1.0.102 | none given; copyright the library's authors | https://github.com/dtolnay/anyhow |
| `bytemuck` | 1.25.0 | Copyright (c) 2019 Daniel "Lokathor" Gee | https://github.com/Lokathor/bytemuck |
| `cpufeatures` | 0.3.0 | Copyright (c) 2020-2025 The RustCrypto Project Developers | https://github.com/RustCrypto/utils |
| `crossbeam-channel` | 0.5.15 | Copyright (c) 2019 The Crossbeam Project Developers | https://github.com/crossbeam-rs/crossbeam |
| `crossbeam-utils` | 0.8.21 | Copyright (c) 2019 The Crossbeam Project Developers | https://github.com/crossbeam-rs/crossbeam |
| `derive_more` | 2.1.1 | Copyright (c) 2016 Jelte Fennema | https://github.com/JelteF/derive_more |
| `once_cell` | 1.21.4 | none given; copyright the library's authors | https://github.com/matklad/once_cell |
| `pin-project-lite` | 0.2.17 | none given; copyright the library's authors | https://github.com/taiki-e/pin-project-lite |
| `ringbuf` | 0.4.8 | Copyright (c) 2019 Alexey Gerasev | https://github.com/agerasev/ringbuf |
| `tracing` | 0.1.44 | Copyright (c) 2019 Tokio Contributors | https://github.com/tokio-rs/tracing |
| `tracing-core` | 0.1.36 | Copyright (c) 2019 Tokio Contributors | https://github.com/tokio-rs/tracing |
| `windows` | 0.58.0 | Copyright (c) Microsoft Corporation | https://github.com/microsoft/windows-rs |
| `windows-core` | 0.58.0 | Copyright (c) Microsoft Corporation | https://github.com/microsoft/windows-rs |
| `windows-result` | 0.2.0 | Copyright (c) Microsoft Corporation | https://github.com/microsoft/windows-rs |
| `windows-strings` | 0.1.0 | Copyright (c) Microsoft Corporation | https://github.com/microsoft/windows-rs |
| `windows-targets` | 0.52.6 | Copyright (c) Microsoft Corporation | https://github.com/microsoft/windows-rs |
| `windows_x86_64_msvc` | 0.52.6 | Copyright (c) Microsoft Corporation | https://github.com/microsoft/windows-rs |

The programs also contain parts of the Rust standard library (MIT licence, copyright The Rust
Project Contributors, https://github.com/rust-lang/rust).

The MIT licence, which applies to each of them with its own copyright line:

```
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
```
