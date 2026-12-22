//! @file lib.rs
//! @brief Miru 앱 상태 구성 · Tauri 빌더 · 종료 정리

mod adb;
mod commands;
mod config;
mod ime;
mod paths;
mod proc;
mod scrcpy;
mod tray;
mod wireless;

use adb::DeviceInfo;
use adb::tracker::{self, TrackerStatus};
use config::store::{AppConfig, ConfigStore, default_config_path};
use ime::ImeController;
use paths::BinPaths;
use scrcpy::manager::MirrorManager;
use adb::files::TransferJobs;
use adb::thumbnail::ThumbnailService;
use std::sync::atomic::{AtomicBool, AtomicU32};
use std::sync::{Arc, Mutex};
use tauri::{Manager, RunEvent};
use tokio::sync::Notify;
use wireless::qr::PairingManager;

pub struct AppState {
    pub bins: BinPaths,
    pub store: ConfigStore,
    pub config: Mutex<AppConfig>,
    pub devices: Mutex<Vec<DeviceInfo>>,
    pub tracker_status: Mutex<TrackerStatus>,
    pub tracker_retry: Arc<Notify>,
    /// 실행 중인 `adb track-devices` 클라이언트 PID(0이면 없음). 종료 시 정리 대상.
    pub tracker_pid: AtomicU32,
    pub mirrors: MirrorManager,
    pub ime: ImeController,
    /// QR 무선 페어링 세션(mDNS 데몬 · 파이프라인 태스크).
    pub wireless: PairingManager,
    /// 파일 탐색기 push/pull 전송 작업.
    pub files: TransferJobs,
    /// 파일 탐색기 이미지 썸네일 캐시 · 동시 실행 제한.
    pub thumbnails: ThumbnailService,
    /// 트레이 `종료`로 종료 중(창 닫기를 트레이 숨김으로 바꾸지 않음).
    pub quitting: AtomicBool,
    /// 전송 중 종료 확인 창이 떠 있음(중복 표시 방지).
    pub quit_prompt: AtomicBool,
}

#[cfg_attr(mobile, tauri::mobile_entry_point)]
pub fn run() {
    let app = tauri::Builder::default()
        // 다른 플러그인보다 먼저 등록한다. 두 번째 실행은 즉시 종료되고 기존 창(트레이 숨김 포함)을 표시한다.
        .plugin(tauri_plugin_single_instance::init(|app, _args, _cwd| tray::show_main_window(app)))
        .setup(|app| {
            let bins = paths::resolve(app.path().resource_dir().ok())?;
            let store = ConfigStore::new(default_config_path());
            let config = store.load();
            app.manage(AppState {
                bins,
                store,
                config: Mutex::new(config),
                devices: Mutex::new(Vec::new()),
                tracker_status: Mutex::new(TrackerStatus {
                    state: "connecting",
                    attempt: 0,
                    max_attempts: tracker::MAX_RETRIES,
                    message: None,
                }),
                tracker_retry: Arc::new(Notify::new()),
                tracker_pid: AtomicU32::new(0),
                mirrors: MirrorManager::default(),
                ime: ImeController::default(),
                wireless: PairingManager::default(),
                files: TransferJobs::default(),
                thumbnails: ThumbnailService::default(),
                quitting: AtomicBool::new(false),
                quit_prompt: AtomicBool::new(false),
            });
            tray::setup(app.handle())?;
            tauri::async_runtime::spawn(tracker::run(app.handle().clone()));
            ime::refresh(app.handle());
            Ok(())
        })
        .plugin(tauri_plugin_dialog::init())
        .on_window_event(tray::on_window_event)
        .invoke_handler(tauri::generate_handler![
            commands::list_devices,
            commands::get_tracker_status,
            commands::retry_tracker,
            commands::get_config,
            commands::save_config,
            commands::get_ime_status,
            commands::list_mirrors,
            commands::start_mirror,
            commands::stop_mirror,
            commands::set_phone_screen,
            commands::open_hard_keyboard_settings,
            commands::get_bundle_info,
            commands::start_qr_pairing,
            commands::cancel_qr_pairing,
            commands::manual_pair_connect,
            commands::reconnect_recent_wireless_device,
            commands::disconnect_device,
            commands::remove_recent_wireless_device,
            commands::fs_list,
            commands::fs_upload,
            commands::fs_download,
            commands::fs_cancel_transfer,
            commands::fs_mkdir,
            commands::fs_rename,
            commands::fs_delete,
            commands::fs_thumbnail,
        ])
        .build(tauri::generate_context!())
        .expect("error while building tauri application");

    app.run(|handle, event| {
        if let RunEvent::Exit = event {
            tray::shutdown(handle);
        }
    });
}
