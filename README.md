<p align="center">
  <img src="src-tauri/icons/icon.png" alt="Miru" width="96" height="96">
</p>

<h1 align="center">Miru</h1>

<p align="center">
  <strong>순정 scrcpy를 그대로 쓰면서 한국어 UI와 한글 입력 보정을 더한 Windows 안드로이드 미러링 런처</strong>
</p>

<p align="center">
  <a href="https://github.com/ForUltraplayer/Miru/releases/latest"><img src="https://img.shields.io/github/v/release/ForUltraplayer/Miru?label=Release&color=22c55e" alt="Latest Release"></a>
  <img src="https://img.shields.io/badge/Platform-Windows%2010%2F11%20x64-0078D4" alt="Windows 10/11 x64">
  <img src="https://img.shields.io/badge/Built%20with-Tauri%20v2%20%C2%B7%20Rust-orange" alt="Tauri v2 · Rust">
  <a href="LICENSE"><img src="https://img.shields.io/badge/License-Apache--2.0-blue" alt="Apache-2.0 License"></a>
</p>

<p align="center">
  한국어 · <a href="README.en.md">English</a><br>
  <a href="#특징">특징</a> ·
  <a href="#설치">설치</a> ·
  <a href="#빠른-시작">빠른 시작</a> ·
  <a href="#세부-레퍼런스">세부 레퍼런스</a> ·
  <a href="#소스에서-빌드">빌드</a> ·
  <a href="#라이선스">라이선스</a>
</p>

---

무수정 순정 [scrcpy](https://github.com/Genymobile/scrcpy) 5.0.1과 adb 37.0.1을 그대로 번들해, Windows에서 안드로이드 기기를 간편하게 미러링할 수 있는 런처입니다.

Miru는 제어창과 시스템 트레이를 맡고 실제 미러링 화면은 독립된 scrcpy 창으로 실행하며, 부팅 자동 실행은 등록하지 않습니다.

> [!NOTE]
> **방화벽 및 ADB 서버 안내**: 첫 QR 페어링 시 Windows 방화벽 경고가 뜨면 `miru.exe`를 허용해야 합니다(거부 시 대기 시간이 초과되므로 수동 연결을 사용하세요). 설치본 업데이트 또는 제거 시에는 실행 중인 Miru를 먼저 종료하고, 번들 `adb.exe`가 실행 중이면 `adb kill-server`로 공유 ADB 서버(포트 5037)를 종료하므로 같은 서버를 쓰는 scrcpy · Android Studio 등 다른 도구는 다시 연결해야 합니다.

## 특징

- **USB · 무선 자동 감지 및 간편 연결**: `adb track-devices`로 기기를 실시간 감지하고 같은 폰의 중복 무선 행을 하나로 합칩니다. QR 무선 페어링, 6자리 페어링 코드 · `IP:포트` 수동 연결, 최근 무선 기기 재연결(mDNS 포트 자동 복구)을 지원합니다.
- **원클릭 미러링 & 폰 화면 자동 끄기**: 기기마다 독립된 scrcpy 창을 열고 해상도 · FPS · 비트레이트를 조절할 수 있습니다. 시작할 때 폰 화면을 끄고 종료 후에도 유지하는 옵션을 기본으로 제공합니다(기본 ON).
- **한글 입력 보조 & PC 한/영 키 변환**: UHID 물리 키보드 모드에서 미러링 창 진입 시 Windows 입력기를 영문으로 자동 전환하고, 창이 활성화된 동안 PC · 원격 데스크톱 한/영 키를 폰 `Shift+Space`로 변환합니다(설정에서 OFF 가능).
- **`/sdcard` 파일 탐색기 내장**: 즐겨찾기(`Download`, `DCIM/Camera`, `Pictures`, `Documents`), 업로드(파일 선택 · 드래그 앤 드롭 · 이름 충돌 선택), 다운로드, 파일 크기 기반 `%` 진행률, 폴더 생성 · 이름 변경 · 삭제 · 취소, 파일 종류별 아이콘, 이미지 썸네일(`jpg`, `png`, `webp`, `gif`, `bmp`, 20 MiB 이하) 및 확대 미리보기를 지원합니다.
- **조용한 시스템 트레이 운영**: 창 닫기 시 트레이로 최소화되며(기본 ON), 트레이 메뉴에서 최대 5대의 기기 미러링 시작 · 종료와 완전 종료를 바로 조작할 수 있습니다.

## 설치

[GitHub Releases](https://github.com/ForUltraplayer/Miru/releases/latest)에서 원하는 배포판을 내려받으세요.

| 방식 | 파일 | 비고 |
|---|---|---|
| 설치본 | `Miru_0.1.3_x64-setup.exe` | 현재 사용자 설치(관리자 권한 불필요) · 한국어/영어 설치 화면 |
| 포터블 | `Miru_0.1.3_x64-portable.zip` | 압축 해제 후 `miru.exe` 실행 · `miru.exe`와 `resources\bin` 폴더 위치 유지 |

| 요구 사항 | 내용 |
|---|---|
| WebView2 런타임 | Windows 11 기본 포함 · Windows 10 미설치 시 설치본이 다운로드 · 설치(인터넷 연결 필요) |
| 안드로이드 기기 | Android 11 이상(무선 디버깅 · 오디오) · 개발자 옵션 `USB 디버깅` 또는 `무선 디버깅` ON |
| 설정 파일 | `%APPDATA%\Miru\config.json` (포터블판도 동일) |

무결성은 같은 릴리스의 `SHA256SUMS.txt`와 비교해 확인할 수 있습니다.

```powershell
Get-FileHash .\Miru_0.1.3_x64-setup.exe -Algorithm SHA256
Get-Content .\SHA256SUMS.txt
```

## 빠른 시작

| 작업 | 방법 |
|---|---|
| USB 연결 | USB 연결 후 폰의 `USB 디버깅 허용` 승인 → 기기 탭 목록 표시 |
| 무선 연결(QR) | 기기 탭 `+ QR 무선 연결` → 폰 `설정 > 개발자 옵션 > 무선 디버깅 > QR 코드로 기기 페어링` 스캔 |
| 무선 연결(수동) | QR 창 `수동 코드 입력` 탭 → 폰 `페어링 코드로 기기 페어링`의 주소 · 코드와 무선 디버깅 화면의 `IP:포트` 입력 |
| 미러링 시작 · 제어 | 기기 카드 `미러링 시작` · 실행 중 `폰 화면 켜기/끄기` · `종료` |
| 파일 전송 | 파일 탐색기 탭에서 폴더 이동 → `PC 파일 업로드` 또는 파일 끌어다 놓기 · 행별 `다운로드` |
| 트레이 제어 | 아이콘 좌클릭: 창 표시 · 우클릭: 기기별 미러링 시작/종료 · 종료 |
| 완전 종료 | 트레이 메뉴 `종료` (기본값에서 창 X 버튼은 트레이로 숨김) · 파일 전송 중이면 종료 전 확인 |

무선 연결을 해제한 뒤에도 폰의 무선 디버깅이 켜져 있으면 adb가 자동으로 다시 연결할 수 있습니다. 완전히 끊으려면 폰에서 무선 디버깅을 끄세요.

## 세부 레퍼런스

<details>
<summary><strong>한글 입력 팁</strong></summary>

미러링 창에 들어가면 Windows 입력기를 영문으로 바꾸어 키 입력을 폰에 그대로 전달하며, 한글 조합은 폰 키보드가 담당합니다.

| 상황 | 방법 |
|---|---|
| 폰 한/영 전환 | PC 한/영 키(설정 ON 시) 또는 `Shift+Space` |
| 한/영 키 미동작 | 설정 탭 `폰 물리 키보드 설정 열기` → 폰 물리 키보드 언어 전환 단축키 확인 |
| 화면 키보드 미표시 | 폰 물리 키보드 설정의 `화면 키보드 표시` ON |
| PC로 돌아올 때 한글 유지 | 설정 `미러링 창에서 나올 때 한글 상태 복원` ON(기본) |
| 보안 프로그램 키보드 훅 경고 | 설정 `PC 한/영 키로 폰 언어 전환`만 OFF · `Shift+Space` 사용 |

</details>

<details>
<summary><strong>알려진 한계</strong></summary>

| 항목 | 내용 |
|---|---|
| 앱 종료 시 미러링 유지(설정 OFF) | 남은 scrcpy 창의 한글 입력 보조 · 한/영 키 변환 중단 · 다음 실행 시 미관리 |
| 파일명 | 줄바꿈 포함 파일명 미지원 |
| 업로드 이름 충돌 | 폴더 덮어쓰기 미지원(새 이름 · 건너뜀만 가능) · 폴더 ↔ 파일 같은 이름 덮어쓰기 거부 |
| 전송 진행률 | 폴더 전송 · 1 MiB 미만 파일 업로드는 중간 % 미표시(항목 완료 단위) |
| 업로드 임시 파일 | 덮어쓰기 업로드 중 앱 강제 종료 시 대상 폴더에 `.miru_upload_*.tmp` 잔존 가능(수동 삭제) |
| 다운로드 임시 파일 | 완료 전까지 저장 폴더에 `.miru_download_*.tmp`로 저장 · 다운로드 중 앱 강제 종료 시 잔존 가능(수동 삭제) |
| 폴더 다운로드 실패 | 먼저 받은 파일은 `이름 (일부)` 폴더에 보존 · 폰이 응답하지 않으면 마지막 파일의 잘림 여부 미확인(실패 안내에 파일 이름 표시) |
| 주입 한/영 키 | 원격 데스크톱 · 매크로 도구가 주입한 한/영 키 변환은 도구별 미측정 |
| 무선 재연결 | 저장된 IP가 다른 폰에 재할당되면 연결 해제 · `IP:포트` 수동 연결 필요 |
| 무선 망 | AP 격리 · 멀티캐스트 차단 망은 QR · 무선 포트 자동 복구 실패 → 수동 연결 사용 |

</details>

<details>
<summary><strong>릴리스 산출물 구성</strong></summary>

| 릴리스 산출물 | 내용 |
|---|---|
| `Miru_0.1.3_x64-setup.exe` | NSIS 설치본 |
| `Miru_0.1.3_x64-portable.zip` | `miru.exe` · `LICENSE` · `NOTICE` · `THIRD_PARTY_NOTICES.md` · `LICENSES/` · `resources/bin/`(15개 파일) |
| `ffmpeg-9.0.2.tar.xz` · `libusb-1.0.30.tar.gz` | LGPL 대응 소스(상류 원본 · SHA-256 대조) |
| `SHA256SUMS.txt` | 위 파일의 SHA-256 체크섬 |

</details>

## 소스에서 빌드

Node.js 20.19 이상과 Rust stable(MSVC)이 필요합니다. scrcpy · adb 바이너리 13개는 저장소에 포함되어 있지 않으므로, 개발 실행이나 빌드 전에 반드시 먼저 받아야 합니다.

```powershell
# 1. 의존성 설치 및 번들 바이너리 확보(scrcpy v5.0.1 공식 ZIP · SOURCE.txt SHA-256 대조 후 무수정 압축 해제)
npm install
powershell -ExecutionPolicy Bypass -File scripts/fetch-binaries.ps1

# 2. 개발 실행
npm run tauri dev

# 3. 프런트엔드 · 백엔드 검사
npx tsc --noEmit
npm run build
cd src-tauri
cargo check --all-targets
cargo test
cd ..

# 4. 릴리스 빌드 (결과물: artifacts/v0.1.3/)
powershell -ExecutionPolicy Bypass -File scripts/build-release.ps1

# (선택) 의존성 변경 시 서드파티 고지 갱신
node scripts/gen-third-party.mjs
```

`build-release.ps1`은 cargo 레지스트리와 작업 폴더 경로를 `--remap-path-prefix`로 치환해 빌드하며, `miru.exe`에 로컬 경로가 남으면 빌드를 중단합니다. 첫 설치본 빌드 시 Tauri가 NSIS 도구를 GitHub에서 자동으로 다운로드합니다.

## 라이선스

Miru 소스는 [Apache-2.0](LICENSE)([NOTICE](NOTICE))으로 배포됩니다. 번들 바이너리는 scrcpy v5.0.1 공식 릴리스(`scrcpy-win64-v5.0.1.zip`)에서 무수정으로 가져왔으며, 구성 요소별 버전 · 출처 · SHA-256 · LGPL 대응 소스 안내는 [THIRD_PARTY_NOTICES.md](THIRD_PARTY_NOTICES.md)에 정리되어 있습니다.

| 대상 | 라이선스 |
|---|---|
| Miru 소스 | Apache-2.0 ([LICENSE](LICENSE) · [NOTICE](NOTICE)) |
| scrcpy 5.0.1 · scrcpy-server | Apache-2.0 (`src-tauri/resources/bin/LICENSE.txt`) |
| adb 37.0.1 · AdbWinApi · AdbWinUsbApi | Apache-2.0 외 (Platform-Tools 고지 `LICENSES/Android-platform-tools-NOTICE.txt`) |
| FFmpeg 9.0.2 (avcodec · avformat · avutil · swresample) | LGPL-2.1 이상 (무수정 · 동적 링크) |
| libusb 1.0.30 | LGPL-2.1 이상 (무수정 · 동적 링크) |
| SDL 3.4.18 · zlib 1.3.1 | Zlib |
| dav1d 1.5.4 (avcodec 내장) | BSD-2-Clause |
| Rust 크레이트 · npm 패키지 | MIT · Apache-2.0 · MPL-2.0 등 (`LICENSES/THIRD_PARTY_RUST.txt` · `LICENSES/THIRD_PARTY_NPM.txt`) |

FFmpeg와 libusb 대응 소스는 같은 [GitHub Releases](https://github.com/ForUltraplayer/Miru/releases) 첨부 파일(`ffmpeg-9.0.2.tar.xz`, `libusb-1.0.30.tar.gz`)로 함께 제공합니다.
