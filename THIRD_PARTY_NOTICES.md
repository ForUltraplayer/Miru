# Third-Party Notices

Miru is licensed under the Apache License 2.0 (`LICENSE`, `NOTICE`).
Miru distributions (installer and portable ZIP) also contain third-party software listed below.
Full license texts are in the `LICENSES/` folder next to this file.

## 1. Bundled binaries (`resources/bin`)

All files in `resources/bin` are redistributed **unmodified** from the official scrcpy v5.0.1 Windows release
`scrcpy-win64-v5.0.1.zip` (SHA-256 `b12a2c4ee8be317422451fc7dcf8ee20a71b5ea7ef9ad73ddd825a25316227a5`,
<https://github.com/Genymobile/scrcpy/releases/tag/v5.0.1>).
The repository does not contain these binaries; `scripts/fetch-binaries.ps1` downloads and verifies them.

| Component | Version | Files | License | Upstream source |
|---|---|---|---|---|
| scrcpy | 5.0.1 | `scrcpy.exe` · `scrcpy-server` · `scrcpy.png` · `disconnected.png` | Apache-2.0 (`resources/bin/LICENSE.txt`) | <https://github.com/Genymobile/scrcpy/tree/v5.0.1> |
| Android Debug Bridge (Android SDK Platform-Tools) | 37.0.1-15733141 | `adb.exe` · `AdbWinApi.dll` · `AdbWinUsbApi.dll` | Apache-2.0 and the third-party licenses in `LICENSES/Android-platform-tools-NOTICE.txt` | <https://dl.google.com/android/repository/platform-tools_r37.0.1-win.zip> (SHA-256 `45f4d63113e895ebde0c90f194099a4676b6ac653bd28d54314a9e022bbc1a99`) · source <https://android.googlesource.com/platform/packages/modules/adb> |
| FFmpeg | 9.0.2 | `avcodec-63.dll` · `avformat-63.dll` · `avutil-61.dll` · `swresample-7.dll` | LGPL-2.1-or-later (`LICENSES/LGPL-2.1.txt`) | <https://ffmpeg.org/releases/ffmpeg-9.0.2.tar.xz> (SHA-256 `8c3850283eb25fa026482078a04051e0be17347b09ef81a0849bec15a96e002e`) |
| dav1d (static, inside `avcodec-63.dll`) | 1.5.4 | — | BSD-2-Clause (§3.1) | <https://downloads.videolan.org/pub/videolan/dav1d/1.5.4/dav1d-1.5.4.tar.xz> (SHA-256 `686616b7c69eb88d44459391ab25cac13b6647a3b288835c5784e71c1514a5c5`) |
| zlib (static, inside the FFmpeg DLLs) | 1.3.1 | — | Zlib (§3.2) | <https://github.com/madler/zlib/tree/v1.3.1> |
| libusb | 1.0.30 | `libusb-1.0.dll` | LGPL-2.1-or-later (`LICENSES/LGPL-2.1.txt`) | <https://github.com/libusb/libusb/archive/refs/tags/v1.0.30.tar.gz> (SHA-256 `2ae28adb0bb9558c86135c4e1c11b320b0805461e207a64a6e520a114094bf07`) |
| SDL | 3.4.18 | `SDL3.dll` | Zlib (§3.3) | <https://github.com/libsdl-org/SDL/archive/refs/tags/release-3.4.18.tar.gz> (SHA-256 `c4b08b950bd29d83caae0ab8d884298d27046a9d30700fb42841c50992665c90`) |

- The `adb.exe` shipped in the scrcpy release is byte-identical to `adb.exe` in the official Platform-Tools r37.0.1 package; its notice file (`NOTICE.txt` of that package) is reproduced as `LICENSES/Android-platform-tools-NOTICE.txt`. It also covers the zlib copy inside `adb.exe`.
- Versions, download URLs and SHA-256 values of the libraries above are those pinned by scrcpy v5.0.1 in `app/deps/*.sh` (<https://github.com/Genymobile/scrcpy/tree/v5.0.1/app/deps>).

## 2. LGPL-2.1 components (FFmpeg, libusb)

| Item | Detail |
|---|---|
| Modification | None. The DLLs are the files built and released by the scrcpy project |
| Linking | Dynamic. The libraries are separate DLLs loaded by `scrcpy.exe`; Miru itself does not link them and only starts `scrcpy.exe` as a separate process |
| Replacement | Users may replace the DLLs in `resources/bin` with compatible builds of the same library |
| Build scripts | scrcpy v5.0.1 `app/deps/ffmpeg.sh` · `app/deps/libusb.sh` · `app/deps/dav1d.sh` (cross-compiled with `x86_64-w64-mingw32`) |
| Corresponding source | Attached to the Miru GitHub release that ships these binaries: `ffmpeg-9.0.2.tar.xz` and `libusb-1.0.30.tar.gz`, byte-identical to the upstream archives listed in §1 (same SHA-256) |
| Release page | <https://github.com/ForUltraplayer/Miru/releases> |

FFmpeg configuration embedded in `avcodec-63.dll` (as built by the scrcpy release CI):

```text
--prefix=/home/runner/work/scrcpy/scrcpy/app/deps/work/install/win64-cross-shared --pkg-config-flags=--static
--extra-cflags='-O2 -fPIC' --disable-programs --disable-doc --disable-swscale --disable-avfilter --disable-network
--disable-everything --disable-vulkan --disable-vdpau --enable-swresample --enable-libdav1d --enable-decoder=h264
--enable-decoder=hevc --enable-decoder=av1 --enable-decoder=vp8 --enable-decoder=vp9 --enable-decoder=libdav1d
--enable-decoder=pcm_s16le --enable-decoder=opus --enable-decoder=aac --enable-decoder=flac --enable-decoder=png
--enable-protocol=file --enable-demuxer=image2 --enable-parser=png --enable-zlib --enable-muxer=matroska
--enable-muxer=mp4 --enable-muxer=opus --enable-muxer=flac --enable-muxer=wav --disable-avdevice --disable-vaapi
--enable-d3d11va --enable-hwaccel=h264_d3d11va --enable-hwaccel=h264_d3d11va2 --enable-hwaccel=hevc_d3d11va
--enable-hwaccel=hevc_d3d11va2 --enable-hwaccel=av1_d3d11va --enable-hwaccel=av1_d3d11va2 --enable-hwaccel=vp9_d3d11va
--enable-hwaccel=vp9_d3d11va2 --disable-static --enable-shared --enable-cross-compile
--cross-prefix=x86_64-w64-mingw32- --cc=x86_64-w64-mingw32-gcc --target-os=mingw32 --arch=x86_64
```

- `--enable-gpl`, `--enable-version3` and `--enable-nonfree` are not used, so the FFmpeg build is LGPL-2.1-or-later.

## 3. Short license notices

### 3.1 dav1d (BSD-2-Clause)

```text
Copyright © 2018-2025, VideoLAN and dav1d authors
All rights reserved.

Redistribution and use in source and binary forms, with or without
modification, are permitted provided that the following conditions are met:

1. Redistributions of source code must retain the above copyright notice, this
   list of conditions and the following disclaimer.

2. Redistributions in binary form must reproduce the above copyright notice,
   this list of conditions and the following disclaimer in the documentation
   and/or other materials provided with the distribution.

THIS SOFTWARE IS PROVIDED BY THE COPYRIGHT HOLDERS AND CONTRIBUTORS "AS IS" AND
ANY EXPRESS OR IMPLIED WARRANTIES, INCLUDING, BUT NOT LIMITED TO, THE IMPLIED
WARRANTIES OF MERCHANTABILITY AND FITNESS FOR A PARTICULAR PURPOSE ARE
DISCLAIMED. IN NO EVENT SHALL THE COPYRIGHT OWNER OR CONTRIBUTORS BE LIABLE FOR
ANY DIRECT, INDIRECT, INCIDENTAL, SPECIAL, EXEMPLARY, OR CONSEQUENTIAL DAMAGES
(INCLUDING, BUT NOT LIMITED TO, PROCUREMENT OF SUBSTITUTE GOODS OR SERVICES;
LOSS OF USE, DATA, OR PROFITS; OR BUSINESS INTERRUPTION) HOWEVER CAUSED AND
ON ANY THEORY OF LIABILITY, WHETHER IN CONTRACT, STRICT LIABILITY, OR TORT
(INCLUDING NEGLIGENCE OR OTHERWISE) ARISING IN ANY WAY OUT OF THE USE OF THIS
SOFTWARE, EVEN IF ADVISED OF THE POSSIBILITY OF SUCH DAMAGE.
```

### 3.2 zlib (Zlib)

```text
 (C) 1995-2024 Jean-loup Gailly and Mark Adler

  This software is provided 'as-is', without any express or implied
  warranty.  In no event will the authors be held liable for any damages
  arising from the use of this software.

  Permission is granted to anyone to use this software for any purpose,
  including commercial applications, and to alter it and redistribute it
  freely, subject to the following restrictions:

  1. The origin of this software must not be misrepresented; you must not
     claim that you wrote the original software. If you use this software
     in a product, an acknowledgment in the product documentation would be
     appreciated but is not required.
  2. Altered source versions must be plainly marked as such, and must not be
     misrepresented as being the original software.
  3. This notice may not be removed or altered from any source distribution.

  Jean-loup Gailly        Mark Adler
  jloup@gzip.org          madler@alumni.caltech.edu
```

### 3.3 SDL (Zlib)

```text
Copyright (C) 1997-2026 Sam Lantinga <slouken@libsdl.org>

This software is provided 'as-is', without any express or implied
warranty.  In no event will the authors be held liable for any damages
arising from the use of this software.

Permission is granted to anyone to use this software for any purpose,
including commercial applications, and to alter it and redistribute it
freely, subject to the following restrictions:

1. The origin of this software must not be misrepresented; you must not
   claim that you wrote the original software. If you use this software
   in a product, an acknowledgment in the product documentation would be
   appreciated but is not required.
2. Altered source versions must be plainly marked as such, and must not be
   misrepresented as being the original software.
3. This notice may not be removed or altered from any source distribution.
```

## 4. Rust crates and npm packages

| Scope | Count | Notice file | Licenses |
|---|---|---|---|
| Rust crates linked into `miru.exe` | 259 | `LICENSES/THIRD_PARTY_RUST.txt` | MIT · Apache-2.0 · MPL-2.0 · BSD-3-Clause · Unicode-3.0 · Zlib (and dual-licensed variants) |
| npm packages bundled into the frontend | 6 | `LICENSES/THIRD_PARTY_NPM.txt` | MIT · Apache-2.0 OR MIT |

- Both notice files list every package with its version, license expression and repository, followed by the license files shipped in each package. They are generated by `scripts/gen-third-party.mjs`.
- Generic license texts: `LICENSES/Apache-2.0.txt`, `MIT.txt`, `MPL-2.0.txt`, `BSD-2-Clause.txt`, `BSD-3-Clause.txt`, `Unicode-3.0.txt`, `zlib.txt`.
- MPL-2.0 crates (`cssparser`, `cssparser-macros`, `dtoa-short`, `option-ext`, `selectors`) are used unmodified; their source code is available from crates.io and the repositories listed in `LICENSES/THIRD_PARTY_RUST.txt`.
