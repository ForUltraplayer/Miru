//! @file adb/tracker.rs
//! @brief `adb track-devices -l` 장기 스트림 감시 · `devices:changed` / `tracker:status` 이벤트 발행

use super::{ConnectionKind, DeviceInfo, client};
use crate::AppState;
use crate::proc::hidden_command;
use serde::Serialize;
use std::collections::{HashMap, HashSet};
use std::path::Path;
use std::process::Stdio;
use std::sync::atomic::Ordering;
use std::time::Duration;
use tauri::{AppHandle, Emitter, Manager};
use tokio::io::AsyncReadExt;

pub const MAX_RETRIES: u32 = 5;
const BASE_DELAY: Duration = Duration::from_secs(1);

// ---------------------------------------------------------------------------
// 순수 파서 (단위 테스트 대상)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RawDevice {
    pub serial: String,
    pub state: String,
    pub has_usb_field: bool,
    /// `model:Demo_Phone` 형식 힌트(밑줄 치환 전 원문). getprop 실패 시 대체 표시용.
    pub model_hint: Option<String>,
}

/// `devices -l` 형식 줄 목록을 해석한다. 빈 줄 · 헤더는 건너뛴다.
pub fn parse_device_lines(text: &str) -> Vec<RawDevice> {
    text.lines()
        .filter(|l| !l.trim().is_empty() && !l.starts_with("List of devices"))
        .filter_map(|line| {
            let mut tokens = line.split_whitespace();
            let serial = tokens.next()?.to_string();
            let state = tokens.next()?.to_string();
            let props: HashMap<&str, &str> = tokens.filter_map(|t| t.split_once(':')).collect();
            Some(RawDevice {
                serial,
                state,
                has_usb_field: props.contains_key("usb"),
                model_hint: props.get("model").map(|m| m.to_string()),
            })
        })
        .collect()
}

/// track-devices 출력은 `4자리 16진 길이 + 본문` 블록의 연속이다. 읽기 경계와 무관하게 조립한다.
#[derive(Default)]
pub struct TrackParser {
    buf: Vec<u8>,
}

impl TrackParser {
    /// 완성된 스냅숏(블록)들을 돌려준다. 길이 머리가 16진이 아니면 프로토콜 오류.
    pub fn push(&mut self, bytes: &[u8]) -> Result<Vec<Vec<RawDevice>>, String> {
        self.buf.extend_from_slice(bytes);
        let mut snapshots = Vec::new();
        loop {
            if self.buf.len() < 4 {
                break;
            }
            let header = std::str::from_utf8(&self.buf[..4]).map_err(|_| self.protocol_error())?;
            let len = usize::from_str_radix(header, 16).map_err(|_| self.protocol_error())?;
            if self.buf.len() < 4 + len {
                break;
            }
            let body: Vec<u8> = self.buf.drain(..4 + len).skip(4).collect();
            snapshots.push(parse_device_lines(&String::from_utf8_lossy(&body)));
        }
        Ok(snapshots)
    }

    fn protocol_error(&self) -> String {
        let preview = String::from_utf8_lossy(&self.buf[..self.buf.len().min(80)]).to_string();
        format!("track-devices 응답 형식 오류: {preview}")
    }
}

/// 재시도 n회차(1부터) 대기 시간: 1 · 2 · 4 · 8 · 16초.
pub fn backoff_delay(attempt: u32) -> Duration {
    BASE_DELAY * 2u32.pow(attempt.saturating_sub(1).min(10))
}

// ---------------------------------------------------------------------------
// 감시 루프 (Tauri 연동)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TrackerStatus {
    /// `connecting` · `running` · `retrying` · `failed`(수동 재시도 대기)
    pub state: &'static str,
    pub attempt: u32,
    pub max_attempts: u32,
    pub message: Option<String>,
}

fn emit_status(app: &AppHandle, state: &'static str, attempt: u32, message: Option<String>) {
    let status = TrackerStatus { state, attempt, max_attempts: MAX_RETRIES, message };
    *app.state::<AppState>().tracker_status.lock().unwrap() = status.clone();
    let _ = app.emit("tracker:status", status);
}

fn publish_devices(app: &AppHandle, devices: Vec<DeviceInfo>) {
    *app.state::<AppState>().devices.lock().unwrap() = devices.clone();
    let _ = app.emit("devices:changed", devices);
}

pub async fn run(app: AppHandle) {
    let adb = app.state::<AppState>().bins.adb.clone();
    let mut cache = Lookups::default();
    let mut attempt = 0u32;
    loop {
        let (connected, reason) = stream_once(&app, &adb, &mut cache).await;
        publish_devices(&app, Vec::new());
        if connected {
            attempt = 0;
        }
        attempt += 1;
        let retry = app.state::<AppState>().tracker_retry.clone();
        if attempt > MAX_RETRIES {
            emit_status(&app, "failed", MAX_RETRIES, Some(reason));
            retry.notified().await;
            attempt = 0;
            continue;
        }
        emit_status(&app, "retrying", attempt, Some(reason));
        tokio::select! {
            _ = tokio::time::sleep(backoff_delay(attempt)) => {}
            _ = retry.notified() => { attempt = 0; }
        }
    }
}

/// 스트림 1회 수명. (스냅숏을 한 번이라도 받았는지, 종료 사유)를 돌려준다.
async fn stream_once(app: &AppHandle, adb: &Path, cache: &mut Lookups) -> (bool, String) {
    let spawned = hidden_command(adb)
        .args(["track-devices", "-l"])
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .kill_on_drop(true)
        .spawn();
    let mut child = match spawned {
        Ok(child) => child,
        Err(e) => return (false, format!("adb 실행 실패({}): {e}", adb.display())),
    };
    let state = app.state::<AppState>();
    state.tracker_pid.store(child.id().unwrap_or(0), Ordering::SeqCst);

    let mut stderr = child.stderr.take().expect("stderr piped");
    let stderr_task = tokio::spawn(async move {
        let mut text = String::new();
        let _ = stderr.read_to_string(&mut text).await;
        text
    });
    let mut stdout = child.stdout.take().expect("stdout piped");
    let mut parser = TrackParser::default();
    let mut connected = false;
    let mut chunk = [0u8; 4096];
    let mut failure = None;
    loop {
        let n = match stdout.read(&mut chunk).await {
            Ok(0) => break,
            Ok(n) => n,
            Err(e) => {
                failure = Some(format!("track-devices 읽기 실패: {e}"));
                break;
            }
        };
        let snapshots = match parser.push(&chunk[..n]) {
            Ok(s) => s,
            Err(e) => {
                failure = Some(e);
                break;
            }
        };
        for raw in snapshots {
            if !connected {
                connected = true;
                emit_status(app, "running", 0, None);
            }
            let devices = enrich(app, adb, raw, cache).await;
            publish_devices(app, devices);
        }
    }
    let _ = child.start_kill();
    let _ = child.wait().await;
    state.tracker_pid.store(0, Ordering::SeqCst);
    let stderr_text = stderr_task.await.unwrap_or_default();
    let reason = failure.unwrap_or_else(|| {
        let detail = stderr_text.trim();
        if detail.is_empty() {
            "adb 서버 연결이 끊어졌습니다".to_string()
        } else {
            format!("adb 서버 연결이 끊어졌습니다: {detail}")
        }
    });
    (connected, reason)
}

/// 기기별 조회 결과 캐시(모델명 · 하드웨어 시리얼). 하드웨어 시리얼은 같은 `IP:포트`를 다른 폰이 다시 쓸 수
/// 있으므로 목록에서 사라진 시리얼을 지운다.
#[derive(Default)]
struct Lookups {
    models: HashMap<String, String>,
    serialnos: HashMap<String, String>,
}

async fn enrich(app: &AppHandle, adb: &Path, raw: Vec<RawDevice>, cache: &mut Lookups) -> Vec<DeviceInfo> {
    cache.serialnos.retain(|serial, _| raw.iter().any(|d| d.serial == *serial));
    let mut rows = Vec::with_capacity(raw.len());
    for d in raw {
        let connection = ConnectionKind::detect(&d.serial, d.has_usb_field);
        if d.state == "device" && !cache.models.contains_key(&d.serial) {
            if let Some(model) = client::product_model(adb, &d.serial).await {
                cache.models.insert(d.serial.clone(), model);
            }
        }
        if d.state == "device" && connection == ConnectionKind::Wifi && !cache.serialnos.contains_key(&d.serial) {
            if let Some(serialno) = client::hardware_serial(adb, &d.serial).await {
                cache.serialnos.insert(d.serial.clone(), serialno);
            }
        }
        let device = DeviceInfo {
            connection,
            model: cache.models.get(&d.serial).cloned().or(d.model_hint),
            state: d.state,
            serial: d.serial,
            alias_serials: Vec::new(),
        };
        let serialno = cache.serialnos.get(&device.serial).cloned();
        rows.push((device, serialno));
    }
    // Wi-Fi 행이 2개 이상이고 하드웨어 시리얼을 모르는 `IP:포트` 행이 있을 때만 adb 내장 mDNS 대응표를 조회한다
    // (mDNS 이름 행은 인스턴스 이름에서 시리얼을 얻음).
    let wifi_rows = rows.iter().filter(|(d, _)| d.connection == ConnectionKind::Wifi).count();
    let unresolved_ip = rows
        .iter()
        .any(|(d, hw)| d.connection == ConnectionKind::Wifi && hw.is_none() && !super::is_mdns_serial(&d.serial));
    let mdns = if wifi_rows >= 2 && unresolved_ip { client::mdns_services(adb).await } else { Vec::new() };
    let mirroring: HashSet<String> = app.state::<AppState>().mirrors.list().into_iter().map(|m| m.serial).collect();
    super::merge_wireless_duplicates(rows, &mirroring, &mdns)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn block(body: &str) -> Vec<u8> {
        format!("{:04x}{body}", body.len()).into_bytes()
    }

    #[test]
    fn parses_long_device_lines() {
        let text = "TESTSERIAL001            device usb:1-4 product:demo_product model:Demo_Phone device:demo_codename transport_id:3\n\
                    adb-TESTSERIAL001-AbCdEf._adb-tls-connect._tcp device product:demo_product model:Demo_Phone device:demo_codename transport_id:1\n";
        let d = parse_device_lines(text);
        assert_eq!(d.len(), 2);
        assert_eq!(d[0].serial, "TESTSERIAL001");
        assert_eq!(d[0].state, "device");
        assert!(d[0].has_usb_field);
        assert_eq!(d[0].model_hint.as_deref(), Some("Demo_Phone"));
        assert!(!d[1].has_usb_field);
    }

    #[test]
    fn parses_unauthorized_and_offline() {
        let text = "ABC123 unauthorized usb:1-2 transport_id:5\n192.168.0.7:5555 offline transport_id:6\n";
        let d = parse_device_lines(text);
        assert_eq!(d[0].state, "unauthorized");
        assert_eq!(d[0].model_hint, None);
        assert_eq!(d[1].serial, "192.168.0.7:5555");
        assert_eq!(d[1].state, "offline");
    }

    #[test]
    fn empty_block_means_no_devices() {
        let mut p = TrackParser::default();
        let snaps = p.push(b"0000").unwrap();
        assert_eq!(snaps, vec![Vec::<RawDevice>::new()]);
    }

    #[test]
    fn handles_split_header_and_body() {
        let data = block("ABC123\tdevice usb:1-1\n");
        let mut p = TrackParser::default();
        assert!(p.push(&data[..2]).unwrap().is_empty());
        assert!(p.push(&data[2..7]).unwrap().is_empty());
        let snaps = p.push(&data[7..]).unwrap();
        assert_eq!(snaps.len(), 1);
        assert_eq!(snaps[0][0].serial, "ABC123");
    }

    #[test]
    fn handles_multiple_blocks_in_one_read() {
        let mut data = block("ABC123\tunauthorized usb:1-1\n");
        data.extend(block("ABC123\tdevice usb:1-1\n"));
        data.extend(b"0000");
        let snaps = TrackParser::default().push(&data).unwrap();
        assert_eq!(snaps.len(), 3);
        assert_eq!(snaps[0][0].state, "unauthorized");
        assert_eq!(snaps[1][0].state, "device");
        assert!(snaps[2].is_empty());
    }

    #[test]
    fn rejects_non_hex_header() {
        assert!(TrackParser::default().push(b"* daemon not running").is_err());
    }

    #[test]
    fn backoff_doubles_from_one_second() {
        let secs: Vec<u64> = (1..=MAX_RETRIES).map(|a| backoff_delay(a).as_secs()).collect();
        assert_eq!(secs, vec![1, 2, 4, 8, 16]);
    }
}
