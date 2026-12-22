# Miru

[한국어](README.md)

A Windows launcher for Android mirroring that runs the stock [scrcpy](https://github.com/Genymobile/scrcpy) unchanged and adds a Korean UI and Korean input assistance.

| Item | Details |
|---|---|
| Version | 0.1.2 |
| OS | Windows 10/11 x64 |
| Mirroring engine | Stock scrcpy 5.0.1 · adb 37.0.1 (bundled, unmodified) |
| Mirror window | Separate scrcpy window (Miru is the control window and tray icon) |
| License | Apache-2.0 |

## 1. Features

| Area | Feature | Details |
|---|---|---|
| Devices | USB and wireless detection | Live `adb track-devices` watch; duplicate wireless rows of the same phone merged into one |
| Wireless | QR pairing | Scan with the phone's "Pair device with QR code" → automatic pair and connect |
| Wireless | Manual connection | 6-digit pairing code and `IP:port` (for networks where QR fails); reconnect recent wireless devices with automatic mDNS port recovery |
| Mirroring | One-click mirroring | Independent scrcpy window per device; resolution, FPS and bit-rate settings |
| Mirroring | Auto screen-off | Turns the phone screen off when mirroring starts and keeps it off afterwards (on by default) |
| Korean input | Input assist | UHID physical-keyboard mode plus automatic switch of the Windows IME to English while the mirror window is focused |
| Korean input | PC Han/Eng key | While the mirror window is active, the PC or remote desktop Han/Eng key is sent to the phone as Shift+Space (can be turned off) |
| File explorer | Phone storage | Limited to `/sdcard`; favorites (Download, DCIM/Camera, Pictures, Documents) |
| File explorer | Transfer and edit | Upload (file picker, drag and drop, conflict choice), download, file-size-based % progress, new folder, rename, delete with confirmation, cancel |
| File explorer | View | Icons by file type; image thumbnails (jpg, png, webp, gif, bmp up to 20 MiB); click a thumbnail for a larger preview |
| App | System tray | Close button minimizes to tray (on by default); tray menu to start/stop mirroring (up to 5 devices); Quit |

- Miru does not register itself to start at boot

## 2. Install

| Type | File | Notes |
|---|---|---|
| Installer | `Miru_0.1.2_x64-setup.exe` | Per-user install (no admin rights); Korean/English installer UI |
| Portable | `Miru_0.1.2_x64-portable.zip` | Extract and run `miru.exe`; keep `miru.exe` and the `resources\bin` folder together |

| Requirement | Details |
|---|---|
| WebView2 runtime | Included in Windows 11; on Windows 10 the installer downloads and installs it if missing (internet required) |
| Phone | Android 11 or later (wireless debugging, audio); `USB debugging` or `Wireless debugging` enabled in Developer options |
| Settings file | `%APPDATA%\Miru\config.json` (also for the portable build) |

- If Windows Firewall prompts on the first QR pairing, allow `miru.exe`; if blocked, QR pairing times out and the manual connection must be used
- Updating or uninstalling with the installer first closes a running Miru
- If the bundled `adb.exe` in the install folder is running, the installer runs `adb kill-server`, which stops the shared ADB server (port 5037)
- Other tools using that ADB server, such as scrcpy or Android Studio, lose their connection and must reconnect

## 3. Usage

| Task | How |
|---|---|
| USB | Connect the cable and accept "Allow USB debugging" on the phone; the device appears in the Devices tab |
| Wireless (QR) | Devices tab `+ QR 무선 연결` → on the phone, Settings > Developer options > Wireless debugging > Pair device with QR code |
| Wireless (manual) | `수동 코드 입력` tab in the QR window → enter the address and code from "Pair device with pairing code" and the `IP:port` from the Wireless debugging screen |
| Mirroring | `미러링 시작` on the device card; while running, toggle the phone screen or `종료` |
| File transfer | In the File explorer tab, open a folder → `PC 파일 업로드` or drag PC files in; `다운로드` per row |
| Tray | Left click shows the window; right click opens per-device mirroring and Quit |
| Quit | Tray menu `종료` (with default settings the window close button only hides to tray); asks for confirmation while files are being transferred |

- After disconnecting a wireless device, adb may reconnect automatically while wireless debugging stays on; turn wireless debugging off on the phone to disconnect completely

## 4. Korean input tips

| Situation | What to do |
|---|---|
| Switch phone language | PC Han/Eng key (when enabled) or Shift+Space |
| Han/Eng key does nothing | Settings tab `폰 물리 키보드 설정 열기` → check the language-switch shortcut of the phone's physical keyboard |
| On-screen keyboard hidden | Turn on "Show on-screen keyboard" in the phone's physical keyboard settings |
| Keep Korean when returning to the PC | Setting `미러링 창에서 나올 때 한글 상태 복원` on (default) |
| Security software warns about a keyboard hook | Turn off only `PC 한/영 키로 폰 언어 전환` and use Shift+Space |

- Entering the mirror window switches the Windows IME to English so key presses reach the phone as-is; Hangul composition is done by the phone keyboard

## 5. Known limitations

| Item | Details |
|---|---|
| Keep mirroring on exit (setting off) | Remaining scrcpy windows lose input assist and Han/Eng key mapping and are not managed on the next launch |
| File names | Names containing a newline are not supported |
| Upload name conflicts | Folders cannot be overwritten (rename or skip only); overwriting a folder with a file of the same name, or vice versa, is rejected |
| Transfer progress | Folder transfers and uploads of files under 1 MiB show no intermediate % (per-item completion only) |
| Upload temp files | If the app is killed during an overwrite upload, a `.miru_upload_*.tmp` file may remain in the target folder (delete it manually) |
| Download temp files | Downloads are saved as `.miru_download_*.tmp` in the destination folder until complete; the temp file or folder may remain if the app is killed during a download (delete it manually) |
| Failed folder downloads | Files received before the failure are kept in a `name (일부)` folder; if the phone does not respond, Miru cannot tell whether the last file is truncated and names it in the error message |
| Injected Han/Eng key | Conversion of Han/Eng keys injected by remote desktop or macro tools has not been measured per tool |
| Wireless reconnect | If the saved IP is reassigned to another phone, Miru disconnects it; connect manually with `IP:port` |
| Wireless network | AP isolation or blocked multicast makes QR pairing and automatic port recovery fail; use the manual connection |

## 6. Build

| Step | Command |
|---|---|
| Prerequisites | Node.js 20.19 or later, Rust stable (MSVC), `npm install` |
| Fetch bundled binaries | `powershell -ExecutionPolicy Bypass -File scripts/fetch-binaries.ps1` |
| Dev run | `npm run tauri dev` |
| Frontend checks | `npx tsc --noEmit`, `npm run build` |
| Backend checks | `cd src-tauri` → `cargo check --all-targets`, `cargo test` |
| Release build | `powershell -ExecutionPolicy Bypass -File scripts/build-release.ps1` → `artifacts/v0.1.2/` |
| Refresh third-party notices | After dependency changes: `node scripts/gen-third-party.mjs` |

| Release asset | Contents |
|---|---|
| `Miru_0.1.2_x64-setup.exe` | NSIS installer |
| `Miru_0.1.2_x64-portable.zip` | `miru.exe`, `LICENSE`, `NOTICE`, `THIRD_PARTY_NOTICES.md`, `LICENSES/`, `resources/bin/` (15 files) |
| `ffmpeg-9.0.2.tar.xz`, `libusb-1.0.30.tar.gz` | LGPL corresponding source (upstream archives, SHA-256 verified) |
| `SHA256SUMS.txt` | SHA-256 of the files above |

- The 13 scrcpy and adb binaries are not stored in the repository; `fetch-binaries.ps1` downloads the official scrcpy v5.0.1 ZIP, verifies it against the SHA-256 in `SOURCE.txt` and extracts the files unmodified
- `npm run tauri dev` and the release build fail until the binaries are fetched
- `build-release.ps1` builds with `--remap-path-prefix` for the cargo registry and workspace paths and aborts if a local path remains in `miru.exe`
- The first installer build downloads the NSIS tools from GitHub through Tauri

## 7. License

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

- Versions, sources, SHA-256 values and the LGPL corresponding-source details are in [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)
- The bundled binaries come from the official scrcpy v5.0.1 release (`scrcpy-win64-v5.0.1.zip`)
- The FFmpeg and libusb corresponding sources are attached to the same GitHub release
