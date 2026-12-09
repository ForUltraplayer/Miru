//! @file commands.rs
//! @brief 프런트엔드에서 호출하는 Tauri IPC 명령

use crate::AppState;
use crate::adb::{ConnectionKind, DeviceInfo, client, files, is_mdns_serial};
use crate::adb::tracker::TrackerStatus;
use crate::config::store::{AppConfig, RecentWirelessDevice};
use crate::ime::ImeStatus;
use crate::scrcpy::manager::{MirrorStatus, StartedMirror};
use crate::wireless::{self, qr};
use serde::Serialize;
use tauri::{AppHandle, Emitter, State};

#[tauri::command]
pub fn list_devices(state: State<'_, AppState>) -> Vec<DeviceInfo> {
    state.devices.lock().unwrap().clone()
}

#[tauri::command]
pub fn get_tracker_status(state: State<'_, AppState>) -> TrackerStatus {
    state.tracker_status.lock().unwrap().clone()
}

/// 자동 재시도 5회 소진 후(또는 대기 중) 즉시 재연결한다. 설계서 IPC 표 대비 추가 명령.
#[tauri::command]
pub fn retry_tracker(state: State<'_, AppState>) {
    state.tracker_retry.notify_one();
}

#[tauri::command]
pub fn get_config(state: State<'_, AppState>) -> AppConfig {
    state.config.lock().unwrap().clone()
}

/// 파일 쓰기와 메모리 반영을 설정 잠금 안에서 함께 해 동시 저장 시 둘이 어긋나지 않게 한다.
#[tauri::command]
pub fn save_config(app: AppHandle, state: State<'_, AppState>, config: AppConfig) -> Result<AppConfig, String> {
    let config = {
        let mut current = state.config.lock().unwrap();
        let config = config.with_backend_fields_from(&current);
        state.store.save(&config)?;
        *current = config.clone();
        config
    };
    crate::ime::refresh(&app);
    Ok(config)
}

/// Windows IME 자동 보정 훅 상태. 설계서 IPC 표 대비 추가 명령.
#[tauri::command]
pub fn get_ime_status(state: State<'_, AppState>) -> ImeStatus {
    state.ime.status()
}

#[tauri::command]
pub fn list_mirrors(state: State<'_, AppState>) -> Vec<MirrorStatus> {
    state.mirrors.list()
}

#[tauri::command]
pub fn start_mirror(app: AppHandle, state: State<'_, AppState>, serial: String) -> Result<StartedMirror, String> {
    let device = state
        .devices
        .lock()
        .unwrap()
        .iter()
        .find(|d| d.serial == serial)
        .cloned()
        .ok_or("연결된 기기 목록에 없는 기기입니다")?;
    if device.state != "device" {
        return Err(format!("미러링할 수 없는 기기 상태입니다: {}", device.state));
    }
    let title = format!("Miru - {}", device.model.as_deref().unwrap_or(&device.serial));
    let config = state.config.lock().unwrap().clone();
    let started = state.mirrors.start(&app, &state.bins, &serial, &title, &config, device.connection)?;
    crate::ime::refresh(&app);
    Ok(started)
}

#[tauri::command]
pub fn stop_mirror(state: State<'_, AppState>, serial: String) -> Result<(), String> {
    state.mirrors.stop(&serial)
}

/// 미러링 중 폰 화면 켜기(`on=true`) / 끄기. 설계서 IPC 표 대비 추가 명령.
#[tauri::command]
pub fn set_phone_screen(app: AppHandle, state: State<'_, AppState>, serial: String, on: bool) -> Result<(), String> {
    state.mirrors.set_screen(&app, &serial, on)
}

#[tauri::command]
pub async fn open_hard_keyboard_settings(state: State<'_, AppState>, serial: String) -> Result<(), String> {
    online_serial(&state, &serial)?;
    client::open_hard_keyboard_settings(&state.bins.adb, &serial).await
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct BundleInfo {
    bin_dir: String,
    scrcpy_version: String,
    adb_version: String,
}

#[tauri::command]
pub async fn get_bundle_info(state: State<'_, AppState>) -> Result<BundleInfo, String> {
    let scrcpy_out = client::run_command(&state.bins.scrcpy, &["--version"]).await?;
    let scrcpy_version = scrcpy_out
        .lines()
        .next()
        .and_then(|l| l.split_whitespace().nth(1))
        .unwrap_or("확인 불가")
        .to_string();
    Ok(BundleInfo {
        // Tauri 리소스 경로의 확장 경로 접두사(`\\?\`)는 화면 표시에서만 뺀다.
        bin_dir: state.bins.dir.display().to_string().trim_start_matches(r"\\?\").to_string(),
        scrcpy_version,
        adb_version: client::adb_version(&state.bins.adb).await?,
    })
}

/// QR 무선 페어링 세션 시작(진행 중 세션은 먼저 정리). 진행 상황은 `qr:status`로 알린다.
#[tauri::command]
pub async fn start_qr_pairing(app: AppHandle, state: State<'_, AppState>) -> Result<qr::StartedPairing, String> {
    let adb = qr::BundledAdb(state.bins.adb.clone());
    state.wireless.start(adb, qr::Timing::DEFAULT, move |session_id: &str, stage: &qr::Stage| {
        if let qr::Stage::Connected { addr, model, hardware_serial, .. } = stage {
            wireless::record_recent(&app, addr, model.clone(), hardware_serial.clone());
        }
        let _ = app.emit("qr:status", qr::QrStatus::new(session_id, stage));
    })
    .await
}

#[tauri::command]
pub async fn cancel_qr_pairing(state: State<'_, AppState>, session_id: String) -> Result<(), String> {
    state.wireless.cancel(&session_id);
    Ok(())
}

/// 수동 페어링 · 연결. `pairAddr`·`code`가 함께 있으면 먼저 `adb pair`, 이어서 `adb connect`.
#[tauri::command]
pub async fn manual_pair_connect(
    app: AppHandle,
    state: State<'_, AppState>,
    pair_addr: Option<String>,
    code: Option<String>,
    connect_addr: String,
) -> Result<DeviceInfo, String> {
    let adb = &state.bins.adb;
    wireless::validate_addr(&connect_addr, "연결 주소")?;
    match (pair_addr.filter(|s| !s.is_empty()), code.filter(|s| !s.is_empty())) {
        (Some(pair_addr), Some(code)) => {
            wireless::validate_addr(&pair_addr, "페어링 주소")?;
            wireless::validate_pairing_code(&code)?;
            client::pair(adb, &pair_addr, &code).await?;
        }
        (None, None) => {}
        (Some(_), None) => return Err("최초 페어링에는 6자리 페어링 코드도 함께 입력하세요".into()),
        (None, Some(_)) => return Err("최초 페어링에는 페어링 주소(IP:포트)도 함께 입력하세요".into()),
    }
    client::connect(adb, &connect_addr).await?;
    let model = client::product_model(adb, &connect_addr).await;
    let hardware_serial = client::hardware_serial(adb, &connect_addr).await;
    let device_state = client::device_state(adb, &connect_addr).await.unwrap_or_else(|| "connecting".into());
    wireless::record_recent(&app, &connect_addr, model.clone(), hardware_serial);
    Ok(DeviceInfo {
        serial: connect_addr,
        state: device_state,
        model,
        connection: ConnectionKind::Wifi,
        alias_serials: Vec::new(),
    })
}

/// 최근 무선 기기 재연결: 저장된 `addr` 실패 시 `adb mdns services`에서 새 포트를 찾아 자동 재시도하고 목록을 갱신한다.
#[tauri::command]
pub async fn reconnect_recent_wireless_device(
    app: AppHandle,
    state: State<'_, AppState>,
    addr: String,
    hardware_serial: Option<String>,
) -> Result<DeviceInfo, String> {
    let known_hw = hardware_serial.filter(|s| !s.is_empty()).or_else(|| {
        state
            .config
            .lock()
            .unwrap()
            .recent_wireless_devices
            .iter()
            .find(|d| d.addr == addr)
            .and_then(|d| d.hardware_serial.clone())
    });
    let res = wireless::reconnect_recent(&state.bins.adb, &addr, known_hw.as_deref()).await?;
    wireless::record_recent(&app, &res.addr, res.model.clone(), res.hardware_serial.clone());
    Ok(DeviceInfo {
        serial: res.serial,
        state: res.state,
        model: res.model,
        connection: ConnectionKind::Wifi,
        alias_serials: Vec::new(),
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DisconnectResult {
    disconnected: Vec<String>,
    /// mDNS 시리얼(`…._adb-tls-connect._tcp`)을 끊었음. 폰 무선 디버깅이 켜져 있고 페어링이 유지되면
    /// adb 서버가 다시 자동 연결할 수 있다.
    auto_reconnect_possible: bool,
}

/// Wi-Fi 기기 `adb disconnect <serial>`. 같은 폰으로 합쳐진 보조 시리얼(`aliasSerials`)도 함께 끊는다.
/// 보조 시리얼 실패(이미 끊김 등)는 무시하고, 하나도 못 끊었을 때만 오류. 설계서 IPC 표 대비 추가 명령.
#[tauri::command]
pub async fn disconnect_device(state: State<'_, AppState>, serial: String) -> Result<DisconnectResult, String> {
    wireless::validate_wifi_serial(&serial)?;
    let aliases = state
        .devices
        .lock()
        .unwrap()
        .iter()
        .find(|d| d.serial == serial)
        .map(|d| d.alias_serials.clone())
        .unwrap_or_default();
    let targets: Vec<String> = std::iter::once(serial)
        .chain(aliases.into_iter().filter(|a| wireless::validate_wifi_serial(a).is_ok()))
        .collect();
    let mut disconnected = Vec::new();
    let mut first_error = None;
    for target in &targets {
        match client::disconnect(&state.bins.adb, target).await {
            Ok(()) => disconnected.push(target.clone()),
            Err(e) => {
                first_error.get_or_insert(e);
            }
        }
    }
    if disconnected.is_empty() {
        return Err(first_error.unwrap_or_else(|| "연결 해제할 기기가 없습니다".into()));
    }
    let auto_reconnect_possible = targets.iter().any(|t| is_mdns_serial(t));
    Ok(DisconnectResult { disconnected, auto_reconnect_possible })
}

/// 최근 무선 기기에서 삭제하고 갱신된 목록을 돌려준다. 설계서 IPC 표 대비 추가 명령.
#[tauri::command]
pub fn remove_recent_wireless_device(
    app: AppHandle,
    state: State<'_, AppState>,
    addr: String,
) -> Result<Vec<RecentWirelessDevice>, String> {
    let list = {
        let mut config = state.config.lock().unwrap();
        let mut next = config.clone();
        if next.remove_recent_wireless(&addr) {
            state.store.save(&next)?;
            *config = next;
        }
        config.recent_wireless_devices.clone()
    };
    wireless::emit_recent(&app, list.clone());
    Ok(list)
}

// ---------------------------------------------------------------------------
// 파일 탐색기(`/sdcard`)
// ---------------------------------------------------------------------------

/// 화면이 보낸 시리얼이 현재 온라인 기기(대표 · 보조 시리얼)인지 확인한다. `adb -s` 인자 주입 방지 경계(파일 탐색기 · 키보드 설정).
fn online_serial(state: &AppState, serial: &str) -> Result<(), String> {
    let devices = state.devices.lock().unwrap();
    match devices.iter().find(|d| d.serial == serial || d.alias_serials.iter().any(|a| a == serial)) {
        Some(d) if d.state == "device" => Ok(()),
        Some(d) => Err(format!("사용할 수 없는 기기 상태입니다: {}", d.state)),
        None => Err("연결된 기기 목록에 없는 기기입니다".into()),
    }
}

fn progress_sink(app: AppHandle) -> files::ProgressSink {
    std::sync::Arc::new(move |p| {
        let _ = app.emit("fs:progress", p);
    })
}

#[derive(Serialize)]
#[serde(rename_all = "camelCase")]
pub struct TransferStarted {
    job_id: String,
}

#[tauri::command]
pub async fn fs_list(state: State<'_, AppState>, serial: String, path: String) -> Result<Vec<files::FileEntry>, String> {
    online_serial(&state, &serial)?;
    files::list(&state.bins.adb, &serial, &path).await
}

#[tauri::command]
pub fn fs_upload(
    app: AppHandle,
    state: State<'_, AppState>,
    serial: String,
    local_paths: Vec<String>,
    remote_dir: String,
    conflict_policy: Option<files::ConflictPolicy>,
) -> Result<TransferStarted, String> {
    online_serial(&state, &serial)?;
    let job_id = state.files.start_upload(
        progress_sink(app),
        state.bins.adb.clone(),
        serial,
        &local_paths,
        &remote_dir,
        conflict_policy.unwrap_or_default(),
    )?;
    Ok(TransferStarted { job_id })
}

#[tauri::command]
pub fn fs_download(
    app: AppHandle,
    state: State<'_, AppState>,
    serial: String,
    remote_paths: Vec<String>,
    local_dir: String,
) -> Result<TransferStarted, String> {
    online_serial(&state, &serial)?;
    let job_id = state.files.start_download(progress_sink(app), state.bins.adb.clone(), serial, &remote_paths, &local_dir)?;
    Ok(TransferStarted { job_id })
}

/// 진행 중 전송 취소. 이미 끝난 작업이면 `false`.
#[tauri::command]
pub fn fs_cancel_transfer(state: State<'_, AppState>, job_id: String) -> bool {
    state.files.cancel(&job_id)
}

/// 만든 폴더 경로를 돌려준다.
#[tauri::command]
pub async fn fs_mkdir(state: State<'_, AppState>, serial: String, parent_path: String, name: String) -> Result<String, String> {
    online_serial(&state, &serial)?;
    files::mkdir(&state.bins.adb, &serial, &parent_path, &name).await
}

/// 바뀐 경로를 돌려준다.
#[tauri::command]
pub async fn fs_rename(state: State<'_, AppState>, serial: String, path: String, new_name: String) -> Result<String, String> {
    online_serial(&state, &serial)?;
    files::rename(&state.bins.adb, &serial, &path, &new_name).await
}

/// 이미지 썸네일(`maxPx` 96) · 확대 미리보기(`maxPx` 1280) data URL. 미지원 · 20 MiB 초과 · 실패는 `null`.
#[tauri::command]
pub async fn fs_thumbnail(
    state: State<'_, AppState>,
    serial: String,
    path: String,
    size: Option<u64>,
    modified_at: Option<String>,
    max_px: Option<u32>,
) -> Result<Option<String>, String> {
    online_serial(&state, &serial)?;
    state.thumbnails.get(&state.bins.adb, &serial, &path, size, modified_at, max_px).await
}

#[tauri::command]
pub async fn fs_delete(state: State<'_, AppState>, serial: String, paths: Vec<String>) -> Result<(), String> {
    online_serial(&state, &serial)?;
    files::delete(&state.bins.adb, &serial, &paths).await
}
