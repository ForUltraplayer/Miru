//! @file ime/mod.rs
//! @brief Windows 한글 IME 자동 보정: 전환·복원 상태 머신(플랫폼 무관) · 훅 수명 관리 · `ime:status` 발행
//!
//! scrcpy 창에서 Windows IME가 한글 모드(열림 + `IME_CMODE_NATIVE`)가 되면 키 입력이 IME 조합에
//! 먹혀 UHID로 폰에 전달되지 않는다(개발 PC · 시험 기기 실측). 그래서 scrcpy 창이 전경일 때 한글 모드를
//! 영문으로 바꾸고, 빠져나갈 때 직전 창이 한글이었는데 영문으로 바뀌어 있으면 되돌린다.
//!
//! PC 한/영 키는 scrcpy UHID로 폰에 전달되지 않으므로(Phase 2 실측), 설정 ON이면 scrcpy 창이 전경일 때만
//! `VK_HANGUL`을 삼키고 폰 언어 전환 키(Shift+Space)를 대신 보낸다(`HangulKeyRemap`).

#[cfg(target_os = "windows")]
mod win_ime;

use serde::Serialize;
use std::sync::Mutex;
use tauri::{AppHandle, Emitter, Manager};

/// `IME_CMODE_NATIVE`(한국어 IME에서는 한글 모드).
pub const IME_CMODE_NATIVE: u32 = 1;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct ImeMode {
    pub open: bool,
    pub conversion: u32,
}

impl ImeMode {
    /// 열림 상태이면서 한글 변환 모드일 때만 한글로 본다(열림 0 · 변환 1은 영문 입력으로 실측).
    pub fn is_hangul(self) -> bool {
        self.open && self.conversion & IME_CMODE_NATIVE != 0
    }
}

/// 창 IME 조회 · 변경 경계(Windows 구현과 단위 테스트 모의 구현).
pub trait ImeBackend {
    fn read(&self, hwnd: isize) -> Option<ImeMode>;
    /// 한글 모드를 영문으로 바꾸고 결과를 다시 읽어 확인한다.
    fn set_english(&self, hwnd: isize, current: ImeMode) -> bool;
    /// 영문 모드를 한글로 바꾸고 결과를 다시 읽어 확인한다.
    fn set_hangul(&self, hwnd: isize, current: ImeMode) -> bool;
}

/// 전경 창 변화에 따른 전환 · 복원 판단. 훅 스레드 하나에서만 쓴다.
#[derive(Debug, Default)]
pub struct Tracker {
    /// 직전 전경 창이 Miru가 띄운 scrcpy 창이었는지.
    in_mirror: bool,
    /// 마지막으로 전경이었던 scrcpy 외 창.
    last_other: Option<isize>,
    /// scrcpy 진입 직전 창과 그 창이 한글이었는지.
    entry: Option<(isize, bool)>,
}

impl Tracker {
    pub fn on_foreground(&mut self, backend: &impl ImeBackend, hwnd: isize, is_mirror: bool, restore: bool) {
        if hwnd == 0 {
            return;
        }
        if is_mirror {
            if !self.in_mirror {
                // 영문 전환 전에 읽어야 전역 상태형 IME에서도 직전 한글 여부가 남는다.
                self.entry = self.last_other.map(|w| (w, backend.read(w).is_some_and(ImeMode::is_hangul)));
                self.in_mirror = true;
            }
            self.force_english(backend, hwnd);
            return;
        }
        // 한/영 상태는 창별로 유지되므로(실측) 진입 직전 창으로 돌아왔고 그 창이 영문으로 바뀐 경우만 복원한다.
        if self.in_mirror && restore {
            if let Some((prev, true)) = self.entry {
                if prev == hwnd {
                    if let Some(mode) = backend.read(hwnd).filter(|m| !m.is_hangul()) {
                        backend.set_hangul(hwnd, mode);
                    }
                }
            }
        }
        self.in_mirror = false;
        self.entry = None;
        self.last_other = Some(hwnd);
    }

    /// 전경 scrcpy 창 안에서 한/영 키 등으로 IME 모드가 바뀐 경우.
    pub fn on_mirror_ime_change(&mut self, backend: &impl ImeBackend, hwnd: isize) {
        self.force_english(backend, hwnd);
    }

    fn force_english(&self, backend: &impl ImeBackend, hwnd: isize) {
        if let Some(mode) = backend.read(hwnd).filter(|m| m.is_hangul()) {
            backend.set_english(hwnd, mode);
        }
    }
}

// ---------------------------------------------------------------------------
// PC 한/영 키 → 폰 언어 전환 키 변환(WH_KEYBOARD_LL 판단부)
// ---------------------------------------------------------------------------

/// Windows `VK_HANGUL`(한/영 키, `kbd101a.dll` 배열에서는 오른쪽 Alt도 이 값).
pub const VK_HANGUL: u32 = 0x15;

/// Miru가 `SendInput`으로 주입한 키 이벤트를 식별하는 `dwExtraInfo` 표식(무한 루프 방지).
#[cfg(target_pointer_width = "64")]
pub const MIRU_INJECTED_EXTRA_INFO: usize = 0x4D49_5255_4B45_5901;
#[cfg(not(target_pointer_width = "64"))]
pub const MIRU_INJECTED_EXTRA_INFO: usize = 0x4D49_5201;

/// Miru 자신이 `SendInput`으로 주입한 키 이벤트인지 판별한다.
/// 원격 데스크톱(RDP · Parsec 등)이나 가상 키보드가 주입한 키는 `dwExtraInfo`가 달라 `false`다.
pub fn is_self_injected(injected: bool, extra_info: usize) -> bool {
    injected && extra_info == MIRU_INJECTED_EXTRA_INFO
}

/// 폰 언어 전환 단축키(PC Set 1 스캔코드). 삼성 키보드 기본 단축키 중 Shift+Space를 쓴다(Phase 2 실측).
pub struct PhoneSwitchKey {
    pub modifier: u16,
    pub key: u16,
}

pub const PHONE_SWITCH_KEY: PhoneSwitchKey = PhoneSwitchKey { modifier: 0x2A, key: 0x39 }; // KEY_LEFTSHIFT + KEY_SPACE

/// 키 업이 오지 않는 make 전용 한/영 키에서 눌림 상태가 굳지 않도록, 이 시간 넘게 다운이 끊기면 새 눌림으로 본다.
/// Windows 키 반복 지연 최대값(약 1초)보다 길게 잡아 길게 누른 키의 자동 반복은 계속 억제한다.
pub const KEY_HOLD_STALE_MS: u32 = 1_100;

/// Miru가 Shift+Space를 주입한 뒤 이 시간 안에 들어오는 외부 주입 `VK_HANGUL`은 변환하지 않고 통과시킨다.
/// Shift+Space를 한/영 키로 바꾸는 키 변환 도구와 서로 주입을 주고받는 무한 반복을 끊는다.
pub const SELF_SEND_COOLDOWN_MS: u32 = 150;

/// 한/영 키가 들어온 순간 함께 눌려 있던 수정자 키.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct HeldModifiers {
    pub shift: bool,
    /// Ctrl · Alt · Win 중 하나 이상.
    pub other: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum KeyAction {
    /// 다음 훅으로 넘긴다(Windows가 그대로 처리).
    Pass,
    /// 원본 키를 삼킨다.
    Swallow,
    /// 원본 키를 삼키고 폰 전환 키를 보낸다. `shift_held`면 Shift가 이미 눌려 있으므로 Space만 보낸다.
    SwallowAndSend { shift_held: bool },
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Held {
    Passed,
    Swallowed,
}

/// 한/영 키 다운에서 정한 처리(통과 · 삼킴)를 자동 반복 · 키 업까지 유지해 짝 없는 다운 · 업이 남지 않게 한다.
#[derive(Debug, Default)]
pub struct HangulKeyRemap {
    held: Option<(Held, u32)>,
    /// 마지막으로 폰 전환 키를 실제 주입한 시각(`GetTickCount` 기준 ms).
    last_send: Option<u32>,
    /// 쿨다운 안에 통과시킨 외부 주입 `VK_HANGUL` 다운의 짝 키 업도 통과시킨다.
    injected_pass: bool,
}

impl HangulKeyRemap {
    /// 폰 전환 키를 주입하는 순간 호출한다(`time`은 `KBDLLHOOKSTRUCT.time`과 같은 틱 시계).
    pub fn note_sent(&mut self, time: u32) {
        self.last_send = Some(time);
    }

    /// `time`은 `KBDLLHOOKSTRUCT.time`(ms). 전경 · 수정자 조회는 한/영 키 다운에서만 호출한다.
    pub fn on_key(
        &mut self,
        vk: u32,
        injected: bool,
        extra_info: usize,
        up: bool,
        time: u32,
        mirror_foreground: impl FnOnce() -> bool,
        modifiers: impl FnOnce() -> HeldModifiers,
    ) -> KeyAction {
        // Miru 자기 주입 키와 한/영 키 외 입력은 조회 없이 통과한다(무한 루프 방지 · 외부 주입 VK_HANGUL은 허용).
        if is_self_injected(injected, extra_info) || vk != VK_HANGUL {
            return KeyAction::Pass;
        }
        // Miru 주입 직후 외부 도구가 주입한 한/영 키(Shift+Space → VK_HANGUL 변환 도구)는 그대로 넘긴다. 물리 키는 대상 아님.
        if injected {
            if up && self.injected_pass {
                self.injected_pass = false;
                return KeyAction::Pass;
            }
            if !up && self.last_send.is_some_and(|t| time.wrapping_sub(t) <= SELF_SEND_COOLDOWN_MS) {
                self.injected_pass = true;
                return KeyAction::Pass;
            }
        }
        if up {
            return match self.held.take() {
                Some((Held::Swallowed, _)) => KeyAction::Swallow,
                _ => KeyAction::Pass,
            };
        }
        if let Some((held, last)) = self.held {
            if time.wrapping_sub(last) <= KEY_HOLD_STALE_MS {
                self.held = Some((held, time));
                return match held {
                    Held::Swallowed => KeyAction::Swallow,
                    Held::Passed => KeyAction::Pass,
                };
            }
        }
        if !mirror_foreground() {
            self.held = Some((Held::Passed, time));
            return KeyAction::Pass;
        }
        let mods = modifiers();
        if mods.other {
            // Ctrl · Alt · Win 조합은 Windows에 맡긴다(한글 모드가 되면 Phase 2 보정이 영문으로 되돌림).
            self.held = Some((Held::Passed, time));
            return KeyAction::Pass;
        }
        self.held = Some((Held::Swallowed, time));
        KeyAction::SwallowAndSend { shift_held: mods.shift }
    }
}

/// 폰 전환 키 입력 순서 `(스캔코드, 키 업)`. Shift가 이미 눌려 있으면 Shift 업을 보내지 않아 사용자 Shift 상태를 유지한다.
pub fn switch_sequence(shift_held: bool) -> Vec<(u16, bool)> {
    let PhoneSwitchKey { modifier, key } = PHONE_SWITCH_KEY;
    if shift_held {
        vec![(key, false), (key, true)]
    } else {
        vec![(modifier, false), (key, false), (key, true), (modifier, true)]
    }
}

/// `WH_KEYBOARD_LL` 등록 조건: 자동 보정 ON · 한/영 키 변환 ON · UHID 미러링 1건 이상.
pub fn keyboard_hook_wanted(assist: bool, remap: bool, pids: &[u32]) -> bool {
    remap && desired_state(assist, pids) == ImeHookState::Active
}

// ---------------------------------------------------------------------------
// 훅 수명 · 상태 발행
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ImeHookState {
    /// 설정 OFF.
    Off,
    /// 설정 ON · UHID 미러링 없음(훅 미등록).
    Standby,
    /// 훅 등록됨.
    Active,
    /// 훅 등록 실패(미러링은 계속).
    Error,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ImeStatus {
    pub state: ImeHookState,
    pub message: Option<String>,
    /// 한/영 키 변환 훅(`WH_KEYBOARD_LL`) 등록 여부.
    pub key_remap: bool,
}

impl ImeStatus {
    fn idle(state: ImeHookState) -> Self {
        Self { state, message: None, key_remap: false }
    }
}

/// 설정 · UHID 미러링 PID 목록으로 훅이 필요한지 정한다.
pub fn desired_state(enabled: bool, pids: &[u32]) -> ImeHookState {
    match (enabled, pids.is_empty()) {
        (false, _) => ImeHookState::Off,
        (true, true) => ImeHookState::Standby,
        (true, false) => ImeHookState::Active,
    }
}

pub struct ImeController {
    inner: Mutex<Inner>,
}

struct Inner {
    status: ImeStatus,
    #[cfg(target_os = "windows")]
    worker: Option<win_ime::Worker>,
}

impl Default for ImeController {
    fn default() -> Self {
        Self {
            inner: Mutex::new(Inner {
                status: ImeStatus::idle(ImeHookState::Standby),
                #[cfg(target_os = "windows")]
                worker: None,
            }),
        }
    }
}

impl ImeController {
    pub fn status(&self) -> ImeStatus {
        self.inner.lock().unwrap().status.clone()
    }

    /// 훅을 등록 · 갱신 · 해제하고 상태가 바뀌면 `ime:status`를 발행한다.
    pub fn sync(&self, app: &AppHandle, pids: Vec<u32>, enabled: bool, restore: bool, remap: bool) {
        let mut inner = self.inner.lock().unwrap();
        let remap = keyboard_hook_wanted(enabled, remap, &pids);
        let status = inner.apply(desired_state(enabled, &pids), pids, restore, remap);
        if status != inner.status {
            inner.status = status.clone();
            let _ = app.emit("ime:status", status);
        }
    }

    /// 앱 종료 시 훅 해제.
    pub fn shutdown(&self) {
        self.inner.lock().unwrap().apply(ImeHookState::Off, Vec::new(), false, false);
    }
}

impl Inner {
    #[cfg(target_os = "windows")]
    fn apply(&mut self, desired: ImeHookState, pids: Vec<u32>, restore: bool, remap: bool) -> ImeStatus {
        // 한/영 키 변환 설정이 바뀌면 같은 스레드에서 훅을 다시 등록하도록 감시 스레드를 새로 띄운다.
        if desired != ImeHookState::Active || self.worker.as_ref().is_some_and(|w| w.remap() != remap) {
            if let Some(worker) = self.worker.take() {
                worker.stop();
            }
        }
        if desired != ImeHookState::Active {
            return ImeStatus::idle(desired);
        }
        if let Some(worker) = &self.worker {
            worker.update(pids, restore);
            return self.status.clone();
        }
        match win_ime::Worker::start(pids, restore, remap) {
            Ok(worker) => {
                let status = ImeStatus { state: ImeHookState::Active, message: worker.warning(), key_remap: worker.key_hooked() };
                self.worker = Some(worker);
                status
            }
            Err(e) => ImeStatus { state: ImeHookState::Error, message: Some(e), key_remap: false },
        }
    }

    #[cfg(not(target_os = "windows"))]
    fn apply(&mut self, desired: ImeHookState, _pids: Vec<u32>, _restore: bool, _remap: bool) -> ImeStatus {
        match desired {
            ImeHookState::Active => ImeStatus {
                state: ImeHookState::Standby,
                message: Some("Windows에서만 IME 자동 보정을 지원합니다".into()),
                key_remap: false,
            },
            other => ImeStatus::idle(other),
        }
    }
}

/// 현재 설정과 UHID 미러링 목록으로 훅 상태를 맞춘다(미러링 시작 · 종료 · 설정 저장 후 호출).
pub fn refresh(app: &AppHandle) {
    let state = app.state::<crate::AppState>();
    let config = state.config.lock().unwrap().clone();
    let pids = state.mirrors.uhid_pids();
    state.ime.sync(app, pids, config.korean_ime_assist, config.korean_ime_restore, config.korean_hangul_key_remap);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;
    use std::collections::HashMap;

    const HANGUL: ImeMode = ImeMode { open: true, conversion: 1 };
    const ENGLISH: ImeMode = ImeMode { open: false, conversion: 0 };
    const MIRROR: isize = 100;
    const OTHER: isize = 200;
    const THIRD: isize = 300;

    /// `global=true`면 한 창의 변경이 모든 창에 퍼지는 전역 상태형 IME를 흉내 낸다.
    struct Mock {
        modes: RefCell<HashMap<isize, ImeMode>>,
        writes: RefCell<Vec<(isize, &'static str)>>,
        global: bool,
    }

    impl Mock {
        fn new(modes: &[(isize, ImeMode)], global: bool) -> Self {
            Self { modes: RefCell::new(modes.iter().copied().collect()), writes: RefCell::default(), global }
        }
        fn put(&self, hwnd: isize, mode: ImeMode) {
            let mut modes = self.modes.borrow_mut();
            if self.global {
                modes.values_mut().for_each(|m| *m = mode);
            }
            modes.insert(hwnd, mode);
        }
        fn writes(&self) -> Vec<(isize, &'static str)> {
            self.writes.borrow().clone()
        }
    }

    impl ImeBackend for Mock {
        fn read(&self, hwnd: isize) -> Option<ImeMode> {
            self.modes.borrow().get(&hwnd).copied()
        }
        fn set_english(&self, hwnd: isize, _current: ImeMode) -> bool {
            self.writes.borrow_mut().push((hwnd, "en"));
            self.put(hwnd, ENGLISH);
            true
        }
        fn set_hangul(&self, hwnd: isize, _current: ImeMode) -> bool {
            self.writes.borrow_mut().push((hwnd, "ko"));
            self.put(hwnd, HANGUL);
            true
        }
    }

    #[test]
    fn hangul_requires_open_and_native() {
        assert!(HANGUL.is_hangul());
        assert!(!ENGLISH.is_hangul());
        assert!(!ImeMode { open: false, conversion: 1 }.is_hangul());
        assert!(!ImeMode { open: true, conversion: 0 }.is_hangul());
        assert!(ImeMode { open: true, conversion: 1 | 8 }.is_hangul());
    }

    #[test]
    fn entering_mirror_in_hangul_switches_to_english() {
        let mock = Mock::new(&[(OTHER, ENGLISH), (MIRROR, HANGUL)], false);
        let mut t = Tracker::default();
        t.on_foreground(&mock, OTHER, false, true);
        t.on_foreground(&mock, MIRROR, true, true);
        assert_eq!(mock.writes(), vec![(MIRROR, "en")]);
        assert_eq!(mock.read(MIRROR), Some(ENGLISH));
    }

    #[test]
    fn english_mirror_is_left_alone() {
        let mock = Mock::new(&[(OTHER, HANGUL), (MIRROR, ENGLISH)], false);
        let mut t = Tracker::default();
        t.on_foreground(&mock, OTHER, false, true);
        t.on_foreground(&mock, MIRROR, true, true);
        t.on_foreground(&mock, OTHER, false, true);
        assert!(mock.writes().is_empty());
    }

    #[test]
    fn per_window_ime_needs_no_restore() {
        // 실측(개발 PC): 창별 상태라 scrcpy 창 전환이 직전 창 상태를 바꾸지 않는다.
        let mock = Mock::new(&[(OTHER, HANGUL), (MIRROR, HANGUL)], false);
        let mut t = Tracker::default();
        t.on_foreground(&mock, OTHER, false, true);
        t.on_foreground(&mock, MIRROR, true, true);
        t.on_foreground(&mock, OTHER, false, true);
        assert_eq!(mock.writes(), vec![(MIRROR, "en")]);
        assert_eq!(mock.read(OTHER), Some(HANGUL));
    }

    #[test]
    fn global_ime_restores_previous_hangul_window() {
        let mock = Mock::new(&[(OTHER, HANGUL), (MIRROR, HANGUL)], true);
        let mut t = Tracker::default();
        t.on_foreground(&mock, OTHER, false, true);
        t.on_foreground(&mock, MIRROR, true, true);
        assert_eq!(mock.read(OTHER), Some(ENGLISH));
        t.on_foreground(&mock, OTHER, false, true);
        assert_eq!(mock.writes(), vec![(MIRROR, "en"), (OTHER, "ko")]);
        assert_eq!(mock.read(OTHER), Some(HANGUL));
    }

    #[test]
    fn restore_off_keeps_english() {
        let mock = Mock::new(&[(OTHER, HANGUL), (MIRROR, HANGUL)], true);
        let mut t = Tracker::default();
        t.on_foreground(&mock, OTHER, false, false);
        t.on_foreground(&mock, MIRROR, true, false);
        t.on_foreground(&mock, OTHER, false, false);
        assert_eq!(mock.writes(), vec![(MIRROR, "en")]);
    }

    #[test]
    fn leaving_to_a_different_window_does_not_restore() {
        let mock = Mock::new(&[(OTHER, HANGUL), (MIRROR, HANGUL), (THIRD, ENGLISH)], true);
        let mut t = Tracker::default();
        t.on_foreground(&mock, OTHER, false, true);
        t.on_foreground(&mock, MIRROR, true, true);
        t.on_foreground(&mock, THIRD, false, true);
        assert_eq!(mock.writes(), vec![(MIRROR, "en")]);
        // 다음 왕복에서는 THIRD가 직전 창이다.
        t.on_foreground(&mock, OTHER, false, true);
        assert_eq!(mock.writes(), vec![(MIRROR, "en")]);
    }

    #[test]
    fn mirror_to_mirror_keeps_entry_window() {
        const MIRROR2: isize = 101;
        let mock = Mock::new(&[(OTHER, HANGUL), (MIRROR, HANGUL), (MIRROR2, HANGUL)], true);
        let mut t = Tracker::default();
        t.on_foreground(&mock, OTHER, false, true);
        t.on_foreground(&mock, MIRROR, true, true);
        t.on_foreground(&mock, MIRROR2, true, true);
        t.on_foreground(&mock, OTHER, false, true);
        assert_eq!(mock.writes(), vec![(MIRROR, "en"), (OTHER, "ko")]);
    }

    #[test]
    fn hangul_toggle_inside_mirror_is_reverted() {
        let mock = Mock::new(&[(MIRROR, ENGLISH)], false);
        let mut t = Tracker::default();
        t.on_foreground(&mock, MIRROR, true, true);
        assert!(mock.writes().is_empty());
        mock.put(MIRROR, HANGUL);
        t.on_mirror_ime_change(&mock, MIRROR);
        assert_eq!(mock.writes(), vec![(MIRROR, "en")]);
    }

    #[test]
    fn null_foreground_is_ignored() {
        let mock = Mock::new(&[(OTHER, HANGUL), (MIRROR, HANGUL)], true);
        let mut t = Tracker::default();
        t.on_foreground(&mock, OTHER, false, true);
        t.on_foreground(&mock, MIRROR, true, true);
        t.on_foreground(&mock, 0, false, true);
        t.on_foreground(&mock, OTHER, false, true);
        assert_eq!(mock.writes(), vec![(MIRROR, "en"), (OTHER, "ko")]);
    }

    #[test]
    fn desired_state_follows_setting_and_mirrors() {
        assert_eq!(desired_state(false, &[1]), ImeHookState::Off);
        assert_eq!(desired_state(false, &[]), ImeHookState::Off);
        assert_eq!(desired_state(true, &[]), ImeHookState::Standby);
        assert_eq!(desired_state(true, &[1, 2]), ImeHookState::Active);
    }

    #[test]
    fn status_serializes_lowercase_state() {
        let v = serde_json::to_value(ImeStatus { state: ImeHookState::Active, message: None, key_remap: true }).unwrap();
        assert_eq!(v["state"], "active");
        assert!(v["message"].is_null());
        assert_eq!(v["keyRemap"], true);
    }

    // --- 한/영 키 변환 ---

    const NONE: HeldModifiers = HeldModifiers { shift: false, other: false };

    fn press(r: &mut HangulKeyRemap, up: bool, time: u32, mirror: bool, mods: HeldModifiers) -> KeyAction {
        r.on_key(VK_HANGUL, false, 0, up, time, || mirror, || mods)
    }

    #[test]
    fn non_hangul_and_self_injected_keys_pass_without_lookups() {
        let mut r = HangulKeyRemap::default();
        // VK_RMENU(해외 배열 오른쪽 Alt · AltGr) · VK_SPACE는 물리 · 외부 주입 모두 전경 · 수정자 조회 없이 통과한다.
        for vk in [0xA5, 0x20, 0x41] {
            let action = r.on_key(vk, false, 0, false, 0, || panic!("전경 조회"), || panic!("수정자 조회"));
            assert_eq!(action, KeyAction::Pass);
            let ext_injected = r.on_key(vk, true, 0, false, 0, || panic!("전경 조회"), || panic!("수정자 조회"));
            assert_eq!(ext_injected, KeyAction::Pass);
        }
        // Miru 자기 주입(LLKHF_INJECTED + MIRU_INJECTED_EXTRA_INFO)은 VK_HANGUL이어도 조회 없이 통과한다.
        let self_injected = r.on_key(
            VK_HANGUL,
            true,
            MIRU_INJECTED_EXTRA_INFO,
            false,
            0,
            || panic!("전경 조회"),
            || panic!("수정자 조회"),
        );
        assert_eq!(self_injected, KeyAction::Pass);
        assert!(is_self_injected(true, MIRU_INJECTED_EXTRA_INFO));
        assert!(!is_self_injected(true, 0));
        assert!(!is_self_injected(false, MIRU_INJECTED_EXTRA_INFO));
    }

    #[test]
    fn external_injected_hangul_remaps_in_mirror_and_passes_outside() {
        let mut r = HangulKeyRemap::default();
        // 원격 데스크톱(RDP · Parsec 등)이 주입한 VK_HANGUL(LLKHF_INJECTED, 다른 dwExtraInfo)은 미러링 창에서 변환한다.
        assert_eq!(
            r.on_key(VK_HANGUL, true, 0, false, 0, || true, || NONE),
            KeyAction::SwallowAndSend { shift_held: false }
        );
        assert_eq!(r.on_key(VK_HANGUL, true, 0, true, 40, || true, || NONE), KeyAction::Swallow);
        // 0이 아닌 외부 매직 값도 Miru 표식과 다르면 변환한다.
        assert_eq!(
            r.on_key(VK_HANGUL, true, 0xDEAD_BEEF, false, 200, || true, || NONE),
            KeyAction::SwallowAndSend { shift_held: false }
        );
        assert_eq!(r.on_key(VK_HANGUL, true, 0xDEAD_BEEF, true, 240, || true, || NONE), KeyAction::Swallow);
        // 미러링 창 밖에서는 외부 주입 VK_HANGUL도 그대로 통과한다.
        assert_eq!(r.on_key(VK_HANGUL, true, 0, false, 500, || false, || NONE), KeyAction::Pass);
        assert_eq!(r.on_key(VK_HANGUL, true, 0, true, 540, || false, || NONE), KeyAction::Pass);
    }

    #[test]
    fn cooldown_breaks_mutual_injection_loop_with_shift_space_converter() {
        let mut r = HangulKeyRemap::default();
        // 물리 한/영 키 → Miru가 Shift+Space 주입(t=10)
        assert_eq!(press(&mut r, false, 0, true, NONE), KeyAction::SwallowAndSend { shift_held: false });
        r.note_sent(10);
        assert_eq!(press(&mut r, true, 60, true, NONE), KeyAction::Swallow);
        // 변환 도구가 그 Shift+Space를 VK_HANGUL로 바꿔 주입(150ms 안) → 재변환 없이 통과(다운 · 업 모두)
        assert_eq!(r.on_key(VK_HANGUL, true, 0, false, 80, || true, || NONE), KeyAction::Pass);
        assert_eq!(r.on_key(VK_HANGUL, true, 0, true, 95, || true, || NONE), KeyAction::Pass);
        assert_eq!(r.on_key(VK_HANGUL, true, 0, false, 10 + SELF_SEND_COOLDOWN_MS, || true, || NONE), KeyAction::Pass);
        assert_eq!(r.on_key(VK_HANGUL, true, 0, true, 10 + SELF_SEND_COOLDOWN_MS + 5, || true, || NONE), KeyAction::Pass);
        // 쿨다운이 지난 외부 주입(원격 데스크톱 한/영 키)은 다시 변환한다.
        assert_eq!(
            r.on_key(VK_HANGUL, true, 0, false, 400, || true, || NONE),
            KeyAction::SwallowAndSend { shift_held: false }
        );
        assert_eq!(r.on_key(VK_HANGUL, true, 0, true, 440, || true, || NONE), KeyAction::Swallow);
        // 쿨다운 안이라도 물리 키(주입 아님)는 평소대로 변환한다.
        r.note_sent(1_000);
        assert_eq!(press(&mut r, false, 1_050, true, NONE), KeyAction::SwallowAndSend { shift_held: false });
        // 틱 랩어라운드에서도 쿨다운을 판정한다.
        let mut r = HangulKeyRemap::default();
        r.note_sent(u32::MAX - 20);
        assert_eq!(r.on_key(VK_HANGUL, true, 0, false, 30, || true, || NONE), KeyAction::Pass);
    }

    #[test]
    fn cooldown_pass_does_not_disturb_held_physical_key() {
        let mut r = HangulKeyRemap::default();
        // 물리 키를 누른 채 변환 도구 주입이 끼어들어도 물리 키의 삼킴 상태(자동 반복 · 업)는 유지된다.
        assert_eq!(press(&mut r, false, 0, true, NONE), KeyAction::SwallowAndSend { shift_held: false });
        r.note_sent(5);
        assert_eq!(r.on_key(VK_HANGUL, true, 0, false, 40, || true, || NONE), KeyAction::Pass);
        assert_eq!(r.on_key(VK_HANGUL, true, 0, true, 50, || true, || NONE), KeyAction::Pass);
        assert_eq!(press(&mut r, false, 500, true, NONE), KeyAction::Swallow);
        assert_eq!(press(&mut r, true, 600, true, NONE), KeyAction::Swallow);
    }

    #[test]
    fn hangul_in_mirror_sends_switch_and_swallows_up() {
        let mut r = HangulKeyRemap::default();
        assert_eq!(press(&mut r, false, 0, true, NONE), KeyAction::SwallowAndSend { shift_held: false });
        assert_eq!(press(&mut r, true, 50, true, NONE), KeyAction::Swallow);
        // 다음 눌림은 다시 전환한다.
        assert_eq!(press(&mut r, false, 300, true, NONE), KeyAction::SwallowAndSend { shift_held: false });
    }

    #[test]
    fn hangul_outside_mirror_passes_down_and_up() {
        let mut r = HangulKeyRemap::default();
        assert_eq!(press(&mut r, false, 0, false, NONE), KeyAction::Pass);
        assert_eq!(press(&mut r, true, 50, false, NONE), KeyAction::Pass);
    }

    #[test]
    fn auto_repeat_is_swallowed_without_resend() {
        let mut r = HangulKeyRemap::default();
        assert_eq!(press(&mut r, false, 0, true, NONE), KeyAction::SwallowAndSend { shift_held: false });
        // 반복 지연 500ms 뒤 33ms 간격 반복.
        for t in [500, 533, 566, 600] {
            assert_eq!(press(&mut r, false, t, true, NONE), KeyAction::Swallow);
        }
        assert_eq!(press(&mut r, true, 620, true, NONE), KeyAction::Swallow);
    }

    #[test]
    fn decision_on_down_is_kept_when_foreground_changes() {
        let mut r = HangulKeyRemap::default();
        // 미러링 창에서 다운 → 다른 창 전경 후 업: 업도 삼켜 짝 없는 업이 다른 창에 가지 않게 한다.
        assert_eq!(press(&mut r, false, 0, true, NONE), KeyAction::SwallowAndSend { shift_held: false });
        assert_eq!(press(&mut r, false, 600, false, NONE), KeyAction::Swallow);
        assert_eq!(press(&mut r, true, 650, false, NONE), KeyAction::Swallow);
        // 다른 창에서 다운 → 미러링 창 전경 후 반복 · 업: 계속 통과시킨다.
        assert_eq!(press(&mut r, false, 2_000, false, NONE), KeyAction::Pass);
        assert_eq!(press(&mut r, false, 2_500, true, NONE), KeyAction::Pass);
        assert_eq!(press(&mut r, true, 2_550, true, NONE), KeyAction::Pass);
    }

    #[test]
    fn missing_key_up_does_not_stick() {
        // make 전용 한/영 키처럼 업이 오지 않아도 반복 지연보다 긴 간격의 다음 눌림은 새로 전환한다.
        let mut r = HangulKeyRemap::default();
        assert_eq!(press(&mut r, false, 0, true, NONE), KeyAction::SwallowAndSend { shift_held: false });
        assert_eq!(press(&mut r, false, KEY_HOLD_STALE_MS + 1, true, NONE), KeyAction::SwallowAndSend { shift_held: false });
        // 틱 카운트 랩어라운드.
        let mut r = HangulKeyRemap::default();
        assert_eq!(press(&mut r, false, u32::MAX - 10, true, NONE), KeyAction::SwallowAndSend { shift_held: false });
        assert_eq!(press(&mut r, false, 20, true, NONE), KeyAction::Swallow);
    }

    #[test]
    fn ctrl_alt_win_combinations_are_left_to_windows() {
        let mut r = HangulKeyRemap::default();
        let ctrl = HeldModifiers { shift: false, other: true };
        assert_eq!(press(&mut r, false, 0, true, ctrl), KeyAction::Pass);
        assert_eq!(press(&mut r, true, 50, true, NONE), KeyAction::Pass);
    }

    #[test]
    fn held_shift_sends_space_only() {
        let mut r = HangulKeyRemap::default();
        let shift = HeldModifiers { shift: true, other: false };
        assert_eq!(press(&mut r, false, 0, true, shift), KeyAction::SwallowAndSend { shift_held: true });
        assert_eq!(switch_sequence(true), vec![(0x39, false), (0x39, true)]);
    }

    #[test]
    fn switch_sequence_is_shift_space_scancodes() {
        assert_eq!(switch_sequence(false), vec![(0x2A, false), (0x39, false), (0x39, true), (0x2A, true)]);
    }

    #[test]
    fn keyboard_hook_requires_assist_remap_and_mirror() {
        assert!(keyboard_hook_wanted(true, true, &[1]));
        assert!(!keyboard_hook_wanted(true, false, &[1]));
        assert!(!keyboard_hook_wanted(false, true, &[1]));
        assert!(!keyboard_hook_wanted(true, true, &[]));
    }
}
