//! @file scrcpy/manager.rs
//! @brief 순정 scrcpy 인자 조립 · 기기별 프로세스(PID) 관리 · 로그 파싱 · `mirror:status` 발행

use super::window;
use crate::adb::ConnectionKind;
use crate::config::store::AppConfig;
use crate::paths::BinPaths;
use crate::proc::{hidden_command, kill_pid};
use serde::Serialize;
use std::collections::HashMap;
use std::process::Stdio;
use std::sync::Mutex;
use tauri::{AppHandle, Emitter, Manager};
use tokio::io::{AsyncBufReadExt, AsyncRead, BufReader};

// ---------------------------------------------------------------------------
// 인자 조립 (단위 테스트 대상)
// ---------------------------------------------------------------------------

pub fn build_args(serial: &str, window_title: &str, config: &AppConfig, connection: ConnectionKind) -> Vec<String> {
    let mut args = vec![format!("--serial={serial}"), format!("--window-title={window_title}")];
    if config.korean_ime_assist {
        args.push("--keyboard=uhid".into());
    }
    if config.turn_screen_off_on_start {
        args.push("--turn-screen-off".into());
        if config.power_off_on_close {
            args.push("--power-off-on-close".into());
        }
    }
    if connection == ConnectionKind::Usb {
        args.push("--stay-awake".into());
    }
    args.push(if config.audio_enabled { "--audio-codec=opus" } else { "--no-audio" }.into());
    if config.always_on_top {
        args.push("--always-on-top".into());
    }
    if let Some(size) = config.max_size {
        args.push(format!("--max-size={size}"));
    }
    args.push(format!("--max-fps={}", config.max_fps));
    args.push(format!("--video-bit-rate={}", config.video_bit_rate));
    args
}

// ---------------------------------------------------------------------------
// 로그 해석 (단위 테스트 대상) — 문구는 scrcpy v5.0.1 바이너리 · 서버 dex에서 확인한 원문 기준
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LogSignal {
    /// 서버 연결 · 렌더러 준비(미러링 시작됨).
    Running,
    /// 미러링은 계속되는 경고(오디오 미지원 등).
    Warning(String),
    /// 미러링 실패 원인.
    Error(String),
}

pub fn classify_line(line: &str) -> Option<LogSignal> {
    let msg_unauthorized = "기기에서 USB 디버깅 권한을 승인해 주세요(폰 화면의 허용 팝업 확인)";
    let msg_disconnected = "기기 연결이 끊어졌습니다";
    let msg_no_audio = "이 기기는 오디오 전달을 지원하지 않아 영상만 미러링합니다(Android 11 이상 필요)";
    if line.contains("Device is unauthorized") || line.contains("popup should open on the device") {
        Some(LogSignal::Error(msg_unauthorized.into()))
    } else if line.contains("Audio disabled") || line.contains("Failed to start audio capture") || line.contains("Audio capture error") {
        Some(LogSignal::Warning(msg_no_audio.into()))
    } else if line.contains("audio capture must be started in the foreground") {
        Some(LogSignal::Warning("Android 11은 폰 잠금을 해제한 상태에서 시작해야 오디오가 전달됩니다".into()))
    } else if line.contains("Device disconnected") || line.contains("Server connection failed") {
        Some(LogSignal::Error(msg_disconnected.into()))
    } else if line.contains("Could not find ADB device") || line.contains("Could not find any ADB device") {
        Some(LogSignal::Error("adb에서 기기를 찾지 못했습니다. 연결 상태를 확인해 주세요".into()))
    } else if line.contains("INFO: Renderer:") || line.contains("[server] INFO: Device:") {
        Some(LogSignal::Running)
    } else if let Some(rest) = line.trim_start().strip_prefix("ERROR:") {
        Some(LogSignal::Error(format!("scrcpy 오류: {}", rest.trim())))
    } else {
        None
    }
}

/// scrcpy 종료 코드(0 정상 · 1 시작 실패 · 2 실행 중 연결 끊김)를 최종 오류 문구로 바꾼다.
pub fn exit_error(code: Option<i32>, stop_requested: bool, last_error: Option<&str>) -> Option<String> {
    match (stop_requested, code) {
        (true, _) | (false, Some(0)) => None,
        (false, Some(2)) => Some("기기 연결이 끊어졌습니다".into()),
        (false, Some(1)) => Some(last_error.unwrap_or("scrcpy 시작에 실패했습니다").to_string()),
        (false, other) => Some(last_error.map(str::to_string).unwrap_or_else(|| {
            format!("scrcpy가 비정상 종료되었습니다(종료 코드 {})", other.map_or("없음".into(), |c| c.to_string()))
        })),
    }
}

// ---------------------------------------------------------------------------
// 프로세스 관리
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum MirrorState {
    Starting,
    Running,
    Stopped,
    Error,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct MirrorStatus {
    pub serial: String,
    pub state: MirrorState,
    pub pid: Option<u32>,
    pub screen_on: bool,
    pub error: Option<String>,
    pub warning: Option<String>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StartedMirror {
    pub pid: u32,
    pub serial: String,
}

struct Entry {
    pid: u32,
    state: MirrorState,
    screen_on: bool,
    stop_requested: bool,
    /// 시작 인자에 `--power-off-on-close`가 들어갔는지(종료 후 화면 꺼짐 보정 대상).
    power_off_on_close: bool,
    /// `--keyboard=uhid`로 시작했는지(Windows IME 자동 보정 대상).
    uhid: bool,
    warning: Option<String>,
    last_error: Option<String>,
}

impl Entry {
    fn status(&self, serial: &str) -> MirrorStatus {
        MirrorStatus {
            serial: serial.to_string(),
            state: self.state,
            pid: Some(self.pid),
            screen_on: self.screen_on,
            error: None,
            warning: self.warning.clone(),
        }
    }
}

/// 종료 후 화면 끄기 보정 태스크(기기별 1개). 같은 기기 재시작 · 앱 종료 시 중단해
/// 새 미러링 세션 중 `KEYCODE_SLEEP`이 전송되지 않게 한다(진행 중 adb 자식은 `kill_on_drop`으로 종료).
#[derive(Default)]
struct ScreenFixups(Mutex<HashMap<String, tauri::async_runtime::JoinHandle<()>>>);

impl ScreenFixups {
    fn replace(&self, serial: &str, task: tauri::async_runtime::JoinHandle<()>) {
        if let Some(old) = self.0.lock().unwrap().insert(serial.to_string(), task) {
            old.abort();
        }
    }

    fn cancel(&self, serial: &str) {
        if let Some(task) = self.0.lock().unwrap().remove(serial) {
            task.abort();
        }
    }

    fn cancel_all(&self) {
        self.0.lock().unwrap().drain().for_each(|(_, task)| task.abort());
    }
}

#[derive(Default)]
pub struct MirrorManager {
    entries: Mutex<HashMap<String, Entry>>,
    screen_fixups: ScreenFixups,
}

impl MirrorManager {
    pub fn list(&self) -> Vec<MirrorStatus> {
        self.entries.lock().unwrap().iter().map(|(serial, e)| e.status(serial)).collect()
    }

    /// UHID로 시작한 scrcpy PID(IME 자동 보정 대상). SDK 키보드 창은 IME 조합 텍스트를 쓰므로 제외한다.
    pub fn uhid_pids(&self) -> Vec<u32> {
        self.entries.lock().unwrap().values().filter(|e| e.uhid).map(|e| e.pid).collect()
    }

    pub fn start(
        &self,
        app: &AppHandle,
        bins: &BinPaths,
        serial: &str,
        window_title: &str,
        config: &AppConfig,
        connection: ConnectionKind,
    ) -> Result<StartedMirror, String> {
        let mut entries = self.entries.lock().unwrap();
        if entries.contains_key(serial) {
            return Err("이미 미러링 중인 기기입니다".into());
        }
        self.screen_fixups.cancel(serial);
        let mut child = hidden_command(&bins.scrcpy)
            .args(build_args(serial, window_title, config, connection))
            .current_dir(&bins.dir)
            .env("ADB", &bins.adb)
            .env("SCRCPY_SERVER_PATH", &bins.server)
            .env("SCRCPY_ICON_DIR", &bins.dir)
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
            .map_err(|e| format!("scrcpy 실행 실패({}): {e}", bins.scrcpy.display()))?;
        let pid = child.id().ok_or("scrcpy PID를 확인하지 못했습니다")?;
        let entry = Entry {
            pid,
            state: MirrorState::Starting,
            screen_on: !config.turn_screen_off_on_start,
            stop_requested: false,
            power_off_on_close: config.turn_screen_off_on_start && config.power_off_on_close,
            uhid: config.korean_ime_assist,
            warning: None,
            last_error: None,
        };
        let _ = app.emit("mirror:status", entry.status(serial));
        entries.insert(serial.to_string(), entry);
        drop(entries);

        let stdout = child.stdout.take().expect("stdout piped");
        let stderr = child.stderr.take().expect("stderr piped");
        let (app_out, app_err, app_wait) = (app.clone(), app.clone(), app.clone());
        let (s_out, s_err, s_wait) = (serial.to_string(), serial.to_string(), serial.to_string());
        let adb = bins.adb.clone();
        tauri::async_runtime::spawn(async move { pump_lines(app_out, s_out, stdout).await });
        tauri::async_runtime::spawn(async move { pump_lines(app_err, s_err, stderr).await });
        tauri::async_runtime::spawn(async move {
            let code = child.wait().await.ok().and_then(|s| s.code());
            // 출력 펌프가 마지막 줄을 처리할 시간을 준다.
            tokio::time::sleep(std::time::Duration::from_millis(200)).await;
            let manager = &app_wait.state::<crate::AppState>().mirrors;
            // 항목 제거와 보정 태스크 등록을 같은 잠금 안에서 해, 그 사이 재시작(`start`의 `cancel`)이 끼지 않게 한다.
            let removed = {
                let mut entries = manager.entries.lock().unwrap();
                let removed = entries.remove(&s_wait);
                // 실행 중 연결 끊김(종료 코드 2)은 adb로 닿을 수 없으므로 보정하지 않는다.
                if removed.as_ref().is_some_and(|e| e.power_off_on_close) && code != Some(2) {
                    let serial = s_wait.clone();
                    let task = tauri::async_runtime::spawn(async move {
                        crate::adb::client::ensure_screen_asleep(&adb, &serial).await;
                    });
                    manager.screen_fixups.replace(&s_wait, task);
                }
                removed
            };
            crate::ime::refresh(&app_wait);
            let status = match removed {
                Some(e) => {
                    let error = exit_error(code, e.stop_requested, e.last_error.as_deref());
                    MirrorStatus {
                        serial: s_wait,
                        state: if error.is_some() { MirrorState::Error } else { MirrorState::Stopped },
                        pid: Some(e.pid),
                        screen_on: e.screen_on,
                        error,
                        warning: e.warning,
                    }
                }
                None => MirrorStatus {
                    serial: s_wait,
                    state: MirrorState::Stopped,
                    pid: None,
                    screen_on: false,
                    error: None,
                    warning: None,
                },
            };
            let _ = app_wait.emit("mirror:status", status);
        });
        Ok(StartedMirror { pid, serial: serial.to_string() })
    }

    pub fn stop(&self, serial: &str) -> Result<(), String> {
        let mut entries = self.entries.lock().unwrap();
        let entry = entries.get_mut(serial).ok_or("미러링 중인 기기가 아닙니다")?;
        entry.stop_requested = true;
        if kill_pid(entry.pid) {
            Ok(())
        } else {
            Err("scrcpy 프로세스를 종료하지 못했습니다".into())
        }
    }

    /// 앱 종료 시 우리가 띄운 scrcpy만 종료한다(adb 서버는 유지).
    pub fn stop_all(&self) {
        self.screen_fixups.cancel_all();
        self.entries.lock().unwrap().values_mut().for_each(|e| {
            e.stop_requested = true;
            kill_pid(e.pid);
        });
    }

    pub fn set_screen(&self, app: &AppHandle, serial: &str, turn_on: bool) -> Result<(), String> {
        let mut entries = self.entries.lock().unwrap();
        let entry = entries.get_mut(serial).ok_or("미러링 중인 기기가 아닙니다")?;
        let hwnd = window::find_window(entry.pid).ok_or("미러링 창을 아직 찾지 못했습니다. 잠시 후 다시 시도해 주세요")?;
        if !window::post_screen_shortcut(hwnd, turn_on) {
            return Err("미러링 창에 화면 전환 명령을 전달하지 못했습니다".into());
        }
        entry.screen_on = turn_on;
        let _ = app.emit("mirror:status", entry.status(serial));
        Ok(())
    }

    fn apply_signal(&self, app: &AppHandle, serial: &str, signal: LogSignal) {
        let mut entries = self.entries.lock().unwrap();
        let Some(entry) = entries.get_mut(serial) else { return };
        match signal {
            LogSignal::Running if entry.state == MirrorState::Starting => entry.state = MirrorState::Running,
            LogSignal::Running => return,
            LogSignal::Warning(w) => entry.warning = Some(w),
            LogSignal::Error(e) => {
                // 구체적인 원인(권한 · 끊김)을 일반 ERROR 줄이 덮어쓰지 않게 첫 원인을 유지한다.
                if entry.last_error.is_none() || !e.starts_with("scrcpy 오류:") {
                    entry.last_error = Some(e);
                }
                return;
            }
        }
        let _ = app.emit("mirror:status", entry.status(serial));
    }
}

async fn pump_lines(app: AppHandle, serial: String, stream: impl AsyncRead + Unpin) {
    let mut reader = BufReader::new(stream);
    let mut buf = Vec::new();
    while reader.read_until(b'\n', &mut buf).await.unwrap_or(0) > 0 {
        let line = String::from_utf8_lossy(&buf).trim_end().to_string();
        buf.clear();
        if let Some(signal) = classify_line(&line) {
            app.state::<crate::AppState>().mirrors.apply_signal(&app, &serial, signal);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const SERIAL: &str = "TESTSERIAL001";

    fn args(config: &AppConfig, conn: ConnectionKind) -> Vec<String> {
        build_args(SERIAL, "Miru - DemoPhone", config, conn)
    }

    #[test]
    fn default_usb_args() {
        let a = args(&AppConfig::default(), ConnectionKind::Usb);
        assert_eq!(
            a,
            vec![
                "--serial=TESTSERIAL001",
                "--window-title=Miru - DemoPhone",
                "--keyboard=uhid",
                "--turn-screen-off",
                "--power-off-on-close",
                "--stay-awake",
                "--audio-codec=opus",
                "--max-fps=60",
                "--video-bit-rate=8M",
            ]
        );
    }

    #[test]
    fn wifi_has_no_stay_awake() {
        let a = args(&AppConfig::default(), ConnectionKind::Wifi);
        assert!(!a.contains(&"--stay-awake".to_string()));
    }

    #[test]
    fn toggles_off_and_quality_options() {
        let c = AppConfig {
            turn_screen_off_on_start: false,
            korean_ime_assist: false,
            audio_enabled: false,
            always_on_top: true,
            max_size: Some(1600),
            max_fps: 120,
            video_bit_rate: "16M".into(),
            ..AppConfig::default()
        };
        let a = args(&c, ConnectionKind::Wifi);
        assert!(!a.iter().any(|s| s.starts_with("--keyboard")));
        assert!(!a.contains(&"--turn-screen-off".to_string()));
        assert!(!a.contains(&"--power-off-on-close".to_string()));
        assert!(a.contains(&"--no-audio".to_string()));
        assert!(!a.iter().any(|s| s.starts_with("--audio-codec")));
        assert!(a.contains(&"--always-on-top".to_string()));
        assert!(a.contains(&"--max-size=1600".to_string()));
        assert!(a.contains(&"--max-fps=120".to_string()));
        assert!(a.contains(&"--video-bit-rate=16M".to_string()));
    }

    #[test]
    fn power_off_on_close_requires_screen_off() {
        let c = AppConfig { power_off_on_close: false, ..AppConfig::default() };
        let a = args(&c, ConnectionKind::Usb);
        assert!(a.contains(&"--turn-screen-off".to_string()));
        assert!(!a.contains(&"--power-off-on-close".to_string()));
    }

    #[test]
    fn classifies_known_log_lines() {
        assert!(matches!(
            classify_line("ERROR: Device is unauthorized:"),
            Some(LogSignal::Error(m)) if m.contains("USB 디버깅")
        ));
        assert!(matches!(
            classify_line("[server] WARN: Audio disabled: it is not supported before Android 11"),
            Some(LogSignal::Warning(_))
        ));
        assert!(matches!(classify_line("WARN: Device disconnected"), Some(LogSignal::Error(m)) if m.contains("끊어")));
        assert_eq!(classify_line("INFO: Renderer: direct3d11"), Some(LogSignal::Running));
        assert_eq!(
            classify_line("[server] INFO: Device: [demo] demo DemoPhone (Android 17)"),
            Some(LogSignal::Running)
        );
        assert!(matches!(classify_line("ERROR: Something odd"), Some(LogSignal::Error(m)) if m.contains("Something odd")));
        assert_eq!(classify_line("INFO: Texture (D3D11VA): 1440x3120"), None);
    }

    fn entry(pid: u32, uhid: bool) -> Entry {
        Entry {
            pid,
            state: MirrorState::Running,
            screen_on: false,
            stop_requested: false,
            power_off_on_close: false,
            uhid,
            warning: None,
            last_error: None,
        }
    }

    #[test]
    fn uhid_pids_excludes_sdk_keyboard_mirrors() {
        let manager = MirrorManager::default();
        manager.entries.lock().unwrap().insert("A".into(), entry(11, true));
        manager.entries.lock().unwrap().insert("B".into(), entry(22, false));
        manager.entries.lock().unwrap().insert("C".into(), entry(33, true));
        let mut pids = manager.uhid_pids();
        pids.sort();
        assert_eq!(pids, vec![11, 33]);
    }

    #[test]
    fn exit_codes_map_to_errors() {
        assert_eq!(exit_error(Some(0), false, None), None);
        assert_eq!(exit_error(Some(1), true, None), None);
        assert_eq!(exit_error(Some(2), false, None).as_deref(), Some("기기 연결이 끊어졌습니다"));
        assert_eq!(exit_error(Some(1), false, Some("권한")).as_deref(), Some("권한"));
        assert!(exit_error(Some(1), false, None).unwrap().contains("시작에 실패"));
    }

    /// 같은 기기 보정 태스크 교체 · 기기별 취소 · 전체 취소 시 진행 중 태스크가 중단되어야 한다.
    #[test]
    fn screen_fixups_abort_replaced_cancelled_and_all() {
        let pending = || tauri::async_runtime::spawn(std::future::pending::<()>());
        let fixups = ScreenFixups::default();
        let (a1, a2, b) = (pending(), pending(), pending());
        let (a1_probe, a2_probe, b_probe) = (a1.inner().abort_handle(), a2.inner().abort_handle(), b.inner().abort_handle());
        fixups.replace("A", a1);
        fixups.replace("A", a2);
        fixups.replace("B", b);
        for _ in 0..200 {
            if a1_probe.is_finished() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(a1_probe.is_finished(), "교체된 태스크 미중단");
        assert!(!a2_probe.is_finished() && !b_probe.is_finished());
        fixups.cancel("A");
        fixups.cancel_all();
        for _ in 0..200 {
            if a2_probe.is_finished() && b_probe.is_finished() {
                break;
            }
            std::thread::sleep(std::time::Duration::from_millis(5));
        }
        assert!(a2_probe.is_finished() && b_probe.is_finished(), "취소된 태스크 미중단");
        assert!(fixups.0.lock().unwrap().is_empty());
    }
}
