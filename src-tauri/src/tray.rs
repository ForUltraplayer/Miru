//! @file tray.rs
//! @brief 시스템 트레이: 메뉴(Miru 열기 · 기기별 미러링 시작/종료 최대 5대 · 종료) · 좌클릭 창 표시 ·
//! 창 닫기 정책(트레이로 숨김 / 종료) · 전송 중 종료 확인 · 종료 정리

use crate::AppState;
use crate::adb::{ConnectionKind, DeviceInfo};
use crate::scrcpy::manager::{MirrorState, MirrorStatus};
use std::sync::atomic::Ordering;
use tauri::menu::{Menu, MenuItem, PredefinedMenuItem};
use tauri::tray::{MouseButton, MouseButtonState, TrayIconBuilder, TrayIconEvent};
use tauri::{AppHandle, Emitter, Listener, Manager, Window, WindowEvent, Wry};
use tauri_plugin_dialog::{DialogExt, MessageDialogButtons, MessageDialogKind};

const TRAY_ID: &str = "main";
const MENU_OPEN: &str = "open";
const MENU_QUIT: &str = "quit";
const MIRROR_PREFIX: &str = "mirror:";
pub const MAX_TRAY_DEVICES: usize = 5;

// ---------------------------------------------------------------------------
// 순수 판단 (단위 테스트 대상)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CloseAction {
    /// 닫기를 막고 창만 숨긴다(미러링 · IME 훅 · 기기 감시 유지).
    HideToTray,
    /// 닫기를 막고 전송을 중단하고 끝낼지 묻는다.
    ConfirmQuit,
    /// 그대로 닫혀 앱이 종료된다(`RunEvent::Exit`에서 정리).
    Exit,
}

/// 트레이 `종료`로 이미 종료 중이면 숨기지 않는다.
pub fn close_action(minimize_to_tray_on_close: bool, quitting: bool, transferring: bool) -> CloseAction {
    match (quitting, minimize_to_tray_on_close, transferring) {
        (true, _, _) | (false, false, false) => CloseAction::Exit,
        (false, true, _) => CloseAction::HideToTray,
        (false, false, true) => CloseAction::ConfirmQuit,
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TrayDeviceItem {
    pub id: String,
    pub label: String,
}

/// 온라인(`device`) 기기 최대 5대. 미러링 중이면 `종료`, 아니면 `시작` 항목.
pub fn tray_device_items(devices: &[DeviceInfo], mirrors: &[MirrorStatus]) -> Vec<TrayDeviceItem> {
    devices
        .iter()
        .filter(|d| d.state == "device")
        .take(MAX_TRAY_DEVICES)
        .map(|d| {
            let mirroring = mirrors
                .iter()
                .any(|m| m.serial == d.serial && matches!(m.state, MirrorState::Starting | MirrorState::Running));
            let kind = if d.connection == ConnectionKind::Usb { "USB" } else { "Wi-Fi" };
            let name = d.model.as_deref().unwrap_or(&d.serial);
            let action = if mirroring { "미러링 종료" } else { "미러링 시작" };
            TrayDeviceItem { id: format!("{MIRROR_PREFIX}{}", d.serial), label: format!("{name} ({kind}) · {action}") }
        })
        .collect()
}

// ---------------------------------------------------------------------------
// Tauri 연동
// ---------------------------------------------------------------------------

pub fn show_main_window(app: &AppHandle) {
    if let Some(window) = app.get_webview_window("main") {
        let _ = window.show();
        let _ = window.unminimize();
        let _ = window.set_focus();
    }
}

fn build_menu(app: &AppHandle) -> tauri::Result<Menu<Wry>> {
    let state = app.state::<AppState>();
    let devices = state.devices.lock().unwrap().clone();
    let items = tray_device_items(&devices, &state.mirrors.list());
    let menu = Menu::new(app)?;
    menu.append(&MenuItem::with_id(app, MENU_OPEN, "Miru 열기", true, None::<&str>)?)?;
    menu.append(&PredefinedMenuItem::separator(app)?)?;
    if items.is_empty() {
        menu.append(&MenuItem::with_id(app, "none", "연결된 기기 없음", false, None::<&str>)?)?;
    }
    for item in items {
        menu.append(&MenuItem::with_id(app, item.id, item.label, true, None::<&str>)?)?;
    }
    menu.append(&PredefinedMenuItem::separator(app)?)?;
    menu.append(&MenuItem::with_id(app, MENU_QUIT, "종료", true, None::<&str>)?)?;
    Ok(menu)
}

/// 기기 · 미러링 상태가 바뀌면 메뉴를 다시 만든다.
pub fn refresh(app: &AppHandle) {
    if let (Some(tray), Ok(menu)) = (app.tray_by_id(TRAY_ID), build_menu(app)) {
        let _ = tray.set_menu(Some(menu));
    }
}

fn toggle_mirror(app: &AppHandle, serial: &str) {
    let state = app.state::<AppState>();
    let mirroring = state
        .mirrors
        .list()
        .iter()
        .any(|m| m.serial == serial && matches!(m.state, MirrorState::Starting | MirrorState::Running));
    let result = if mirroring {
        state.mirrors.stop(serial)
    } else {
        crate::commands::start_mirror(app.clone(), app.state::<AppState>(), serial.to_string()).map(|_| ())
    };
    if let Err(e) = result {
        // 창이 숨겨져 있으면 안내가 보이지 않으므로 창을 띄운 뒤 알린다.
        show_main_window(app);
        let _ = app.emit("app:notice", e);
    }
}

pub fn setup(app: &AppHandle) -> tauri::Result<()> {
    let mut builder = TrayIconBuilder::with_id(TRAY_ID)
        .tooltip("Miru")
        .menu(&build_menu(app)?)
        .show_menu_on_left_click(false)
        .on_menu_event(|app, event| match event.id().as_ref() {
            MENU_OPEN => show_main_window(app),
            MENU_QUIT => quit(app),
            id => {
                if let Some(serial) = id.strip_prefix(MIRROR_PREFIX) {
                    toggle_mirror(app, serial);
                }
            }
        })
        .on_tray_icon_event(|tray, event| {
            if let TrayIconEvent::Click { button: MouseButton::Left, button_state: MouseButtonState::Up, .. } = event {
                show_main_window(tray.app_handle());
            }
        });
    if let Some(icon) = app.default_window_icon() {
        builder = builder.icon(icon.clone());
    }
    builder.build(app)?;
    // `emit`은 Rust 수신기를 호출부 스레드에서 바로 부르고, 미러링 관리자는 잠금을 쥔 채 emit하는 곳이 있어
    // 메뉴 갱신(미러링 목록 조회)을 별도 태스크로 미룬다.
    for event in ["devices:changed", "mirror:status"] {
        let handle = app.clone();
        app.listen_any(event, move |_| {
            let handle = handle.clone();
            tauri::async_runtime::spawn(async move { refresh(&handle) });
        });
    }
    Ok(())
}

/// 트레이 `종료`: 파일 전송 중이면 먼저 확인한다.
pub fn quit(app: &AppHandle) {
    if app.state::<AppState>().files.is_active() { confirm_quit(app) } else { quit_now(app) }
}

/// 실제 종료(정리는 `RunEvent::Exit`의 `shutdown`).
fn quit_now(app: &AppHandle) {
    app.state::<AppState>().quitting.store(true, Ordering::SeqCst);
    app.exit(0);
}

/// 전송을 중단하고 끝낼지 묻는다. 메인 스레드에서 불리므로 응답은 콜백으로 받는다.
fn confirm_quit(app: &AppHandle) {
    // 확인 창이 떠 있는 동안 트레이 `종료`를 다시 눌러도 하나만 띄운다.
    if app.state::<AppState>().quit_prompt.swap(true, Ordering::SeqCst) {
        return;
    }
    // 창이 숨겨져 있으면 확인 창이 다른 창 뒤에 가려질 수 있으므로 창을 띄우고 그 위에 묻는다.
    show_main_window(app);
    let mut dialog = app
        .dialog()
        .message("파일을 전송하고 있습니다. 지금 종료하면 전송이 중단되고, 다 옮기지 못한 파일은 저장되지 않습니다.\n\n종료하시겠습니까?")
        .title("Miru 종료")
        .kind(MessageDialogKind::Warning)
        .buttons(MessageDialogButtons::OkCancelCustom("종료".into(), "계속 전송".into()));
    if let Some(window) = app.get_webview_window("main") {
        dialog = dialog.parent(&window);
    }
    let handle = app.clone();
    dialog.show(move |confirmed| {
        handle.state::<AppState>().quit_prompt.store(false, Ordering::SeqCst);
        if confirmed {
            quit_now(&handle);
        }
    });
}

pub fn on_window_event(window: &Window, event: &WindowEvent) {
    let WindowEvent::CloseRequested { api, .. } = event else { return };
    if window.label() != "main" {
        return;
    }
    let state = window.state::<AppState>();
    let minimize = state.config.lock().unwrap().minimize_to_tray_on_close;
    match close_action(minimize, state.quitting.load(Ordering::SeqCst), state.files.is_active()) {
        CloseAction::HideToTray => {
            api.prevent_close();
            let _ = window.hide();
        }
        CloseAction::ConfirmQuit => {
            api.prevent_close();
            confirm_quit(window.app_handle());
        }
        CloseAction::Exit => {}
    }
}

/// 종료 정리: `stopMirrorsOnExit`에 따라 scrcpy 종료 · IME 훅 · QR mDNS · 전송 작업 · 기기 감시 정리.
pub fn shutdown(app: &AppHandle) {
    let Some(state) = app.try_state::<AppState>() else { return };
    if state.config.lock().unwrap().stop_mirrors_on_exit {
        state.mirrors.stop_all();
    }
    state.ime.shutdown();
    state.wireless.shutdown();
    state.files.shutdown();
    let pid = state.tracker_pid.swap(0, Ordering::SeqCst);
    if pid != 0 {
        crate::proc::kill_pid(pid);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dev(serial: &str, state: &str, model: Option<&str>, connection: ConnectionKind) -> DeviceInfo {
        DeviceInfo { serial: serial.into(), state: state.into(), model: model.map(Into::into), connection, alias_serials: Vec::new() }
    }

    fn mirror(serial: &str, state: MirrorState) -> MirrorStatus {
        MirrorStatus { serial: serial.into(), state, pid: Some(1), screen_on: false, error: None, warning: None }
    }

    #[test]
    fn close_hides_only_when_enabled_and_not_quitting() {
        assert_eq!(close_action(true, false, false), CloseAction::HideToTray);
        assert_eq!(close_action(false, false, false), CloseAction::Exit);
        assert_eq!(close_action(true, true, false), CloseAction::Exit);
        assert_eq!(close_action(false, true, false), CloseAction::Exit);
    }

    #[test]
    fn close_asks_only_when_it_would_exit_during_transfer() {
        assert_eq!(close_action(false, false, true), CloseAction::ConfirmQuit);
        // 트레이로 숨기면 전송이 계속되고, 종료를 확인한 뒤에는 다시 묻지 않는다.
        assert_eq!(close_action(true, false, true), CloseAction::HideToTray);
        assert_eq!(close_action(true, true, true), CloseAction::Exit);
        assert_eq!(close_action(false, true, true), CloseAction::Exit);
    }

    #[test]
    fn tray_lists_online_devices_up_to_five_with_mirror_action() {
        let mut devices = vec![
            dev("TESTSERIAL001", "device", Some("DemoPhone"), ConnectionKind::Usb),
            dev("ABC", "unauthorized", None, ConnectionKind::Usb),
            dev("192.168.0.7:41234", "device", None, ConnectionKind::Wifi),
        ];
        devices.extend((1..=5).map(|i| dev(&format!("S{i}"), "device", Some("Pixel"), ConnectionKind::Usb)));
        let mirrors = vec![mirror("TESTSERIAL001", MirrorState::Running), mirror("S1", MirrorState::Stopped)];
        let items = tray_device_items(&devices, &mirrors);
        assert_eq!(items.len(), MAX_TRAY_DEVICES);
        assert_eq!(items[0], TrayDeviceItem { id: "mirror:TESTSERIAL001".into(), label: "DemoPhone (USB) · 미러링 종료".into() });
        assert_eq!(items[1].label, "192.168.0.7:41234 (Wi-Fi) · 미러링 시작");
        assert_eq!(items[2].label, "Pixel (USB) · 미러링 시작");
        assert!(!items.iter().any(|i| i.id == "mirror:ABC"));
        assert!(tray_device_items(&[], &[]).is_empty());
    }
}
