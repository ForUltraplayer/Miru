<p align="center">
  <img src="src-tauri/icons/icon.png" alt="Miru" width="96" height="96">
</p>

<h1 align="center">Miru</h1>

<p align="center">
  <strong>Lightweight Windows Android mirroring launcher built around stock scrcpy with Korean UI and Hangul input assist</strong>
</p>

<p align="center">
  <a href="https://github.com/ForUltraplayer/Miru/releases/latest"><img src="https://img.shields.io/github/v/release/ForUltraplayer/Miru?label=Release&color=22c55e" alt="Latest Release"></a>
  <img src="https://img.shields.io/badge/Platform-Windows%2010%2F11%20x64-0078D4" alt="Windows 10/11 x64">
  <img src="https://img.shields.io/badge/Built%20with-Tauri%20v2%20%C2%B7%20Rust-orange" alt="Tauri v2 · Rust">
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-Apache--2.0-blue" alt="Apache-2.0 License"></a>
</p>

<p align="center">
  <a href="README.md">한국어</a> · English<br>
  <a href="#highlights">Highlights</a> ·
  <a href="#installation">Installation</a> ·
  <a href="#quick-start">Quick Start</a> ·
  <a href="#reference">Reference</a> ·
  <a href="#building-from-source">Build</a> ·
  <a href="#license">License</a>
</p>

---

Miru bundles stock, unmodified [scrcpy](https://github.com/Genymobile/scrcpy) 5.0.1 and adb 37.0.1 inside a clean Windows desktop launcher with a Korean UI, Hangul input assistance, QR wireless pairing, and a built-in `/sdcard` file explorer.

Miru acts as the control window and system tray icon while each mirroring session runs in its own scrcpy window. It does not register itself to start at boot.

> [!NOTE]
> **Firewall & shared ADB server**: If Windows Firewall prompts during your first QR pairing, allow `miru.exe`; blocking it causes QR pairing to time out (use manual connection instead). Updating or uninstalling via the installer closes any running Miru first and runs `adb kill-server` if the bundled `adb.exe` is active, which stops the shared ADB server (port 5037) and disconnects other tools such as scrcpy or Android Studio until they reconnect.

## Highlights

- **USB & wireless detection with QR/manual pairing**: Watches devices live via `adb track-devices` and merges duplicate wireless rows for the same phone into one. Supports QR pairing, 6-digit pairing code + `IP:port` manual setup, and recent wireless reconnect with automatic mDNS port recovery.
- **One-click mirroring & auto screen-off**: Launches an independent scrcpy window per device with configurable resolution, FPS, and bit rate. Automatically turns the phone screen off when mirroring starts and keeps it off afterward (enabled by default).
- **Korean input assist & PC Han/Eng mapping**: Uses UHID physical-keyboard mode, switches the Windows IME to English while the mirror window is focused, and maps the PC or remote desktop Han/Eng key to `Shift+Space` on the phone (can be disabled in Settings).
- **Built-in `/sdcard` file explorer**: Provides favorites (`Download`, `DCIM/Camera`, `Pictures`, `Documents`), upload (picker, drag and drop, conflict resolution), download, file-size-based `%` progress, create folder / rename / delete / cancel, file-type icons, and image thumbnails (`jpg`, `png`, `webp`, `gif`, `bmp` up to 20 MiB) with click-to-zoom preview.
- **System tray workflow**: Minimizes to the tray on close by default and lets you start or stop mirroring (up to 5 devices) and quit cleanly from the tray menu.

## Installation

Download a build from [GitHub Releases](https://github.com/ForUltraplayer/Miru/releases/latest):

| Type | File | Notes |
|---|---|---|
| Installer | `Miru_0.1.2_x64-setup.exe` | Per-user install (no admin rights) · Korean/English installer UI |
| Portable | `Miru_0.1.2_x64-portable.zip` | Extract and run `miru.exe` · keep `miru.exe` and `resources\bin` together |

| Requirement | Details |
|---|---|
| WebView2 runtime | Included in Windows 11 · on Windows 10 the installer downloads and installs it if missing (internet required) |
| Phone | Android 11 or later (wireless debugging, audio) · `USB debugging` or `Wireless debugging` enabled in Developer options |
| Settings file | `%APPDATA%\Miru\config.json` (same for the portable build) |

Verify the download against `SHA256SUMS.txt` from the same release:

```powershell
Get-FileHash .\Miru_0.1.2_x64-setup.exe -Algorithm SHA256
Get-Content .\SHA256SUMS.txt
```

## Quick Start

| Task | How |
|---|---|
| USB | Connect the cable and accept "Allow USB debugging" on the phone; the device appears in the Devices tab |
| Wireless (QR) | Devices tab `+ QR 무선 연결` → on the phone, Settings > Developer options > Wireless debugging > Pair device with QR code |
| Wireless (manual) | `수동 코드 입력` tab in the QR window → enter the address and code from "Pair device with pairing code" plus the `IP:port` from the Wireless debugging screen |
| Mirroring | Click `미러링 시작` on the device card; while running, toggle the phone screen or click `종료` |
| File transfer | In the File explorer tab, open a folder → click `PC 파일 업로드` or drag PC files in; use `다운로드` per row |
| Tray | Left-click to show the window; right-click for per-device mirroring controls and Quit |
| Quit | Tray menu `종료` (by default the window close button hides to tray); prompts for confirmation while transfers are active |

After disconnecting a wireless device, adb may reconnect automatically while wireless debugging stays enabled on the phone. Turn wireless debugging off on the phone to disconnect completely.

## Reference

<details>
<summary><strong>Korean input tips</strong></summary>

Focusing the mirror window switches the Windows IME to English so key presses reach the phone as-is; Hangul composition is handled by the phone keyboard.

| Situation | What to do |
|---|---|
| Switch phone language | PC Han/Eng key (when enabled) or `Shift+Space` |
| Han/Eng key does nothing | Settings tab `폰 물리 키보드 설정 열기` → check the language-switch shortcut of the phone's physical keyboard |
| On-screen keyboard hidden | Turn on "Show on-screen keyboard" in the phone's physical keyboard settings |
| Keep Korean when returning to PC | Keep `미러링 창에서 나올 때 한글 상태 복원` on (default) |
| Security software warns about a keyboard hook | Turn off only `PC 한/영 키로 폰 언어 전환` and use `Shift+Space` |

</details>

<details>
<summary><strong>Known limitations</strong></summary>

| Item | Details |
|---|---|
| Keep mirroring on exit (setting off) | Remaining scrcpy windows lose input assist and Han/Eng key mapping and are not managed on the next launch |
| File names | Names containing a newline are not supported |
| Upload name conflicts | Folders cannot be overwritten (rename or skip only); overwriting a folder with a file of the same name, or vice versa, is rejected |
| Transfer progress | Folder transfers and uploads of files under 1 MiB show no intermediate `%` (per-item completion only) |
| Upload temp files | If the app is killed during an overwrite upload, a `.miru_upload_*.tmp` file may remain in the target folder (delete manually) |
| Download temp files | Downloads are saved as `.miru_download_*.tmp` in the destination folder until complete; the temp file or folder may remain if the app is killed during a download (delete manually) |
| Failed folder downloads | Files received before the failure are kept in a `name (일부)` folder; if the phone stops responding, Miru cannot verify whether the last file is truncated and names it in the error message |
| Injected Han/Eng key | Conversion of Han/Eng keys injected by remote desktop or macro tools has not been measured per tool |
| Wireless reconnect | If the saved IP is reassigned to another phone, Miru disconnects it; reconnect manually with `IP:port` |
| Wireless network | AP isolation or blocked multicast breaks QR pairing and automatic port recovery; use the manual connection |

</details>

<details>
<summary><strong>Release assets</strong></summary>

| Release asset | Contents |
|---|---|
| `Miru_0.1.2_x64-setup.exe` | NSIS installer |
| `Miru_0.1.2_x64-portable.zip` | `miru.exe`, `LICENSE`, `NOTICE`, `THIRD_PARTY_NOTICES.md`, `LICENSES/`, `resources/bin/` (15 files) |
| `ffmpeg-9.0.2.tar.xz`, `libusb-1.0.30.tar.gz` | LGPL corresponding source (upstream archives, SHA-256 verified) |
| `SHA256SUMS.txt` | SHA-256 checksums of the files above |

</details>

## Building from Source

Requires Node.js 20.19 or later and Rust stable (MSVC). The 13 scrcpy and adb binaries are not committed to the repository, so you must fetch them before running dev mode or building.

```powershell
# 1. Install dependencies and fetch unmodified binaries (scrcpy v5.0.1 ZIP verified against SOURCE.txt SHA-256)
npm install
powershell -ExecutionPolicy Bypass -File scripts/fetch-binaries.ps1

# 2. Run in development mode
npm run tauri dev

# 3. Frontend & backend checks
npx tsc --noEmit
npm run build
cd src-tauri
cargo check --all-targets
cargo test
cd ..

# 4. Build release artifacts (output: artifacts/v0.1.2/)
powershell -ExecutionPolicy Bypass -File scripts/build-release.ps1

# (Optional) Refresh third-party notices after dependency changes
node scripts/gen-third-party.mjs
```

`build-release.ps1` remaps the cargo registry and workspace paths via `--remap-path-prefix` and aborts if any local path remains inside `miru.exe`. On the first installer build, Tauri downloads the NSIS tools from GitHub.

## License

Miru source code is licensed under [Apache-2.0](LICENSE) ([NOTICE](NOTICE)). Bundled binaries come unmodified from the official scrcpy v5.0.1 release (`scrcpy-win64-v5.0.1.zip`); per-component versions, upstream sources, SHA-256 digests, and LGPL corresponding-source details are documented in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md).

| Component | License |
|---|---|
| Miru source | Apache-2.0 ([LICENSE](LICENSE), [NOTICE](NOTICE)) |
| scrcpy 5.0.1, scrcpy-server | Apache-2.0 (`src-tauri/resources/bin/LICENSE.txt`) |
| adb 37.0.1, AdbWinApi, AdbWinUsbApi | Apache-2.0 and others (Platform-Tools notice `LICENSES/Android-platform-tools-NOTICE.txt`) |
| FFmpeg 9.0.2 (avcodec, avformat, avutil, swresample) | LGPL-2.1-or-later (unmodified, dynamically linked) |
| libusb 1.0.30 | LGPL-2.1-or-later (unmodified, dynamically linked) |
| SDL 3.4.18, zlib 1.3.1 | Zlib |
| dav1d 1.5.4 (inside avcodec) | BSD-2-Clause |
| Rust crates, npm packages | MIT, Apache-2.0, MPL-2.0 and others (`LICENSES/THIRD_PARTY_RUST.txt`, `LICENSES/THIRD_PARTY_NPM.txt`) |

The FFmpeg and libusb corresponding sources (`ffmpeg-9.0.2.tar.xz`, `libusb-1.0.30.tar.gz`) are attached to the same [GitHub Releases](https://github.com/ForUltraplayer/Miru/releases) page.
