//! @file ime/win_ime.rs
//! @brief Windows IME 훅 스레드: `SetWinEventHook`(전경 창 · IME 모드 변경) 감시 · `WM_IME_CONTROL` 전환 ·
//!        `WH_KEYBOARD_LL` 한/영 키 → 폰 전환 키 변환
//!
//! `WINEVENT_OUTOFCONTEXT` · `WH_KEYBOARD_LL` 콜백은 등록한 스레드의 메시지 루프에서만 호출되므로 전용 스레드가
//! `GetMessageW`로 대기한다(폴링 없음). 해제는 `WM_QUIT`을 보내 같은 스레드에서 `UnhookWinEvent` ·
//! `UnhookWindowsHookEx`한다. 키보드 훅 콜백은 `CTX`(IME 처리 중 재진입 대기 상태일 수 있음)를 건드리지 않고,
//! `SendInput`은 콜백 밖 메시지 루프에서 한다.

use super::{
    HangulKeyRemap, HeldModifiers, ImeBackend, ImeMode, KeyAction, MIRU_INJECTED_EXTRA_INFO, Tracker, IME_CMODE_NATIVE,
    switch_sequence,
};
use std::cell::{Cell, RefCell};
use std::collections::VecDeque;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc;
use std::sync::{Arc, Mutex, PoisonError};
use std::thread::JoinHandle;
use std::time::Duration;
use windows_sys::Win32::Foundation::{HWND, LPARAM, LRESULT, WPARAM};
use windows_sys::Win32::System::LibraryLoader::GetModuleHandleW;
use windows_sys::Win32::System::SystemInformation::GetTickCount;
use windows_sys::Win32::System::Threading::GetCurrentThreadId;
use windows_sys::Win32::UI::Accessibility::{HWINEVENTHOOK, SetWinEventHook, UnhookWinEvent};
use windows_sys::Win32::UI::Input::Ime::ImmGetDefaultIMEWnd;
use windows_sys::Win32::UI::Input::KeyboardAndMouse::{
    GetAsyncKeyState, INPUT, INPUT_0, INPUT_KEYBOARD, KEYBDINPUT, KEYEVENTF_KEYUP, KEYEVENTF_SCANCODE, SendInput,
    VK_CONTROL, VK_LWIN, VK_MENU, VK_RWIN, VK_SHIFT,
};
use windows_sys::Win32::UI::WindowsAndMessaging::{
    CallNextHookEx, DispatchMessageW, EVENT_SYSTEM_FOREGROUND, GetForegroundWindow, GetMessageW,
    GetWindowThreadProcessId, HC_ACTION, HHOOK, KBDLLHOOKSTRUCT, LLKHF_INJECTED, LLKHF_UP, MSG, PM_NOREMOVE,
    PeekMessageW, PostThreadMessageW, SMTO_ABORTIFHUNG, SendMessageTimeoutW, SetWindowsHookExW, UnhookWindowsHookEx,
    WH_KEYBOARD_LL, WINEVENT_OUTOFCONTEXT, WM_APP, WM_IME_CONTROL, WM_QUIT,
};

const IMC_GETCONVERSIONMODE: usize = 0x0001;
const IMC_SETCONVERSIONMODE: usize = 0x0002;
const IMC_GETOPENSTATUS: usize = 0x0005;
const IMC_SETOPENSTATUS: usize = 0x0006;
const IME_CONTROL_TIMEOUT_MS: u32 = 300;

/// 한/영 전환 때 대상 창 HWND로 발생하는 WinEvent. 공개 문서에 없는 값이며 Windows 11 개발 PC의
/// Microsoft 한국어 IME에서 scrcpy 창 한/영 전환 1회마다 1건 발생함을 실측했다. 등록에 실패하거나
/// 발생하지 않는 환경에서는 전경 진입 시 전환만 동작한다.
const EVENT_IME_MODE_CHANGE_OBSERVED: u32 = 0x7FFF_FF30;

/// 키보드 훅 콜백이 같은 스레드에 게시하는 폰 전환 키 전송 요청(`wParam` 1 = Shift 이미 눌림).
const WM_SEND_PHONE_SWITCH: u32 = WM_APP + 1;

struct Shared {
    pids: Mutex<Vec<u32>>,
    restore: AtomicBool,
}

struct Ctx {
    shared: Arc<Shared>,
    tracker: Tracker,
}

thread_local! {
    static CTX: RefCell<Option<Ctx>> = const { RefCell::new(None) };
    static QUEUE: RefCell<VecDeque<(u32, isize)>> = const { RefCell::new(VecDeque::new()) };
    static BUSY: Cell<bool> = const { Cell::new(false) };
    /// 키보드 훅 전용 상태. `CTX`와 분리해 IME 처리 중 재진입한 콜백에서도 빌림 충돌이 없게 한다.
    static KEY_SHARED: RefCell<Option<Arc<Shared>>> = const { RefCell::new(None) };
    static KEY_REMAP: RefCell<HangulKeyRemap> = RefCell::new(HangulKeyRemap::default());
}

/// 스레드 초기화 결과: 스레드 ID · 한/영 전환 감지 훅 등록 여부 · 키보드 훅 등록 결과(요청 안 함이면 `None`).
type Started = (u32, bool, Option<bool>);

pub struct Worker {
    thread_id: u32,
    handle: JoinHandle<()>,
    shared: Arc<Shared>,
    warning: Option<String>,
    remap: bool,
    key_hooked: bool,
}

impl Worker {
    /// `remap`이면 같은 스레드에 `WH_KEYBOARD_LL`도 등록한다. 키보드 훅 실패는 경고로만 남기고 IME 보정은 계속한다.
    pub fn start(pids: Vec<u32>, restore: bool, remap: bool) -> Result<Self, String> {
        let shared = Arc::new(Shared { pids: Mutex::new(pids), restore: AtomicBool::new(restore) });
        let (tx, rx) = mpsc::channel();
        let thread_shared = shared.clone();
        let handle = std::thread::Builder::new()
            .name("miru-ime-hook".into())
            .spawn(move || thread_main(thread_shared, remap, tx))
            .map_err(|e| format!("IME 감시 스레드 생성 실패: {e}"))?;
        match rx.recv_timeout(Duration::from_secs(2)) {
            Ok(Ok((thread_id, toggle_hooked, key_hook))) => {
                let warnings: Vec<&str> = [
                    (!toggle_hooked).then_some("scrcpy 창 안의 한/영 전환 감지 훅을 등록하지 못해 창 진입 시에만 영문으로 전환합니다"),
                    (key_hook == Some(false))
                        .then_some("한/영 키 변환 키보드 훅을 등록하지 못했습니다. 폰 한/영 전환은 Shift+Space를 쓰세요"),
                ]
                .into_iter()
                .flatten()
                .collect();
                Ok(Self {
                    thread_id,
                    handle,
                    shared,
                    warning: (!warnings.is_empty()).then(|| warnings.join(" · ")),
                    remap,
                    key_hooked: key_hook == Some(true),
                })
            }
            Ok(Err(e)) => {
                let _ = handle.join();
                Err(e)
            }
            Err(_) => Err("IME 감시 스레드가 응답하지 않습니다".into()),
        }
    }

    pub fn warning(&self) -> Option<String> {
        self.warning.clone()
    }

    /// 이 스레드가 한/영 키 변환을 요청받고 시작했는지(성공 여부와 무관).
    pub fn remap(&self) -> bool {
        self.remap
    }

    pub fn key_hooked(&self) -> bool {
        self.key_hooked
    }

    pub fn update(&self, pids: Vec<u32>, restore: bool) {
        *self.shared.pids.lock().unwrap_or_else(PoisonError::into_inner) = pids;
        self.shared.restore.store(restore, Ordering::SeqCst);
    }

    /// 훅 스레드에 `WM_QUIT`을 보내 같은 스레드에서 훅을 해제하게 하고 종료를 기다린다.
    pub fn stop(self) {
        // SAFETY: 메시지 큐는 초기화 응답 전에 만들어 두었으므로 게시가 실패하지 않는다.
        if unsafe { PostThreadMessageW(self.thread_id, WM_QUIT, 0, 0) } != 0 {
            let _ = self.handle.join();
        }
    }
}

fn thread_main(shared: Arc<Shared>, remap: bool, tx: mpsc::Sender<Result<Started, String>>) {
    let mut msg: MSG = unsafe { std::mem::zeroed() };
    // SAFETY: 이 스레드의 메시지 큐를 만들어 PostThreadMessageW가 실패하지 않게 한다.
    unsafe { PeekMessageW(&mut msg, std::ptr::null_mut(), 0, 0, PM_NOREMOVE) };
    let hook = |event: u32| -> HWINEVENTHOOK {
        // SAFETY: 콜백은 이 스레드의 메시지 루프에서만 호출되며 해제도 이 스레드에서 한다.
        unsafe { SetWinEventHook(event, event, std::ptr::null_mut(), Some(on_event), 0, 0, WINEVENT_OUTOFCONTEXT) }
    };
    let foreground = hook(EVENT_SYSTEM_FOREGROUND);
    if foreground.is_null() {
        let _ = tx.send(Err("Windows 전경 창 감시 훅(SetWinEventHook) 등록에 실패했습니다".into()));
        return;
    }
    let toggle = hook(EVENT_IME_MODE_CHANGE_OBSERVED);
    KEY_SHARED.with(|k| *k.borrow_mut() = Some(shared.clone()));
    let keyboard: HHOOK = if remap {
        // SAFETY: 콜백은 이 스레드의 메시지 루프에서만 호출되며 해제도 이 스레드에서 한다. hMod는 이 실행 파일.
        unsafe { SetWindowsHookExW(WH_KEYBOARD_LL, Some(on_key), GetModuleHandleW(std::ptr::null()), 0) }
    } else {
        std::ptr::null_mut()
    };
    CTX.with(|c| *c.borrow_mut() = Some(Ctx { shared, tracker: Tracker::default() }));
    // SAFETY: 순수 조회 함수.
    let thread_id = unsafe { GetCurrentThreadId() };
    if tx.send(Ok((thread_id, !toggle.is_null(), remap.then_some(!keyboard.is_null())))).is_ok() {
        // 훅 등록 전에 이미 scrcpy 창이 전경이었던 경우를 처리한다.
        enqueue_and_drain(EVENT_SYSTEM_FOREGROUND, unsafe { GetForegroundWindow() } as isize);
        // SAFETY: 표준 메시지 루프. 0(WM_QUIT) 또는 -1(오류)에서 끝낸다.
        while unsafe { GetMessageW(&mut msg, std::ptr::null_mut(), 0, 0) } > 0 {
            // 스레드 메시지는 DispatchMessageW가 버리므로 먼저 처리한다.
            if msg.hwnd.is_null() && msg.message == WM_SEND_PHONE_SWITCH {
                send_phone_switch(msg.wParam != 0);
                continue;
            }
            unsafe { DispatchMessageW(&msg) };
        }
    }
    // SAFETY: 이 스레드에서 등록한 훅만 해제한다.
    unsafe {
        if !keyboard.is_null() {
            UnhookWindowsHookEx(keyboard);
        }
        UnhookWinEvent(foreground);
        if !toggle.is_null() {
            UnhookWinEvent(toggle);
        }
    }
    KEY_SHARED.with(|k| *k.borrow_mut() = None);
    KEY_REMAP.with(|r| *r.borrow_mut() = HangulKeyRemap::default());
    CTX.with(|c| *c.borrow_mut() = None);
}

/// `WH_KEYBOARD_LL` 콜백. `VK_HANGUL` 외 키는 조회 없이 바로 넘기고, 창 메시지를 보내거나 기다리지 않는다.
unsafe extern "system" fn on_key(code: i32, wparam: WPARAM, lparam: LPARAM) -> LRESULT {
    if code == HC_ACTION as i32 {
        // SAFETY: HC_ACTION이면 lparam은 시스템이 넘긴 유효한 KBDLLHOOKSTRUCT를 가리킨다.
        let info = unsafe { &*(lparam as *const KBDLLHOOKSTRUCT) };
        let action = KEY_REMAP.with(|r| {
            r.try_borrow_mut().map_or(KeyAction::Pass, |mut r| {
                r.on_key(
                    info.vkCode,
                    info.flags & LLKHF_INJECTED != 0,
                    info.dwExtraInfo,
                    info.flags & LLKHF_UP != 0,
                    info.time,
                    foreground_is_mirror,
                    held_modifiers,
                )
            })
        });
        match action {
            KeyAction::Pass => {}
            KeyAction::Swallow => return 1,
            KeyAction::SwallowAndSend { shift_held } => {
                // SAFETY: 이 스레드 큐에 게시만 하고 기다리지 않는다. 실패하면 전환만 빠지고 원본은 삼킨다.
                unsafe { PostThreadMessageW(GetCurrentThreadId(), WM_SEND_PHONE_SWITCH, shift_held as WPARAM, 0) };
                return 1;
            }
        }
    }
    // SAFETY: 받은 인자를 그대로 다음 훅에 넘긴다.
    unsafe { CallNextHookEx(std::ptr::null_mut(), code, wparam, lparam) }
}

/// 전경 창이 UHID scrcpy 창인지. PID 목록이 갱신 중이면 기다리지 않고 아니라고 본다(원본 한/영 키 통과).
fn foreground_is_mirror() -> bool {
    // SAFETY: 순수 조회 함수.
    let pid = window_pid(unsafe { GetForegroundWindow() } as isize);
    pid != 0
        && KEY_SHARED.with(|k| {
            k.try_borrow().ok().and_then(|s| s.as_ref().and_then(|s| s.pids.try_lock().ok().map(|p| p.contains(&pid))))
        }) == Some(true)
}

fn held_modifiers() -> HeldModifiers {
    // SAFETY: 순수 조회 함수. 최상위 비트가 눌림 상태다.
    let down = |vk: u16| unsafe { GetAsyncKeyState(vk as i32) } < 0;
    HeldModifiers { shift: down(VK_SHIFT), other: [VK_CONTROL, VK_MENU, VK_LWIN, VK_RWIN].into_iter().any(down) }
}

/// 폰 전환 키를 스캔코드로 주입한다. 게시 뒤 전경이 바뀌었으면 다른 창에 보내지 않도록 버린다.
fn send_phone_switch(shift_held: bool) {
    if !foreground_is_mirror() {
        return;
    }
    let inputs: Vec<INPUT> = switch_sequence(shift_held)
        .into_iter()
        .map(|(scan, up)| INPUT {
            r#type: INPUT_KEYBOARD,
            Anonymous: INPUT_0 {
                ki: KEYBDINPUT {
                    wVk: 0,
                    wScan: scan,
                    dwFlags: KEYEVENTF_SCANCODE | if up { KEYEVENTF_KEYUP } else { 0 },
                    time: 0,
                    dwExtraInfo: MIRU_INJECTED_EXTRA_INFO,
                },
            },
        })
        .collect();
    // 주입 직후 쿨다운 기준 시각(KBDLLHOOKSTRUCT.time과 같은 틱 시계). SendInput 호출 동안 빌림을 유지하지 않는다.
    // SAFETY: 순수 조회 함수.
    let now = unsafe { GetTickCount() };
    KEY_REMAP.with(|r| {
        if let Ok(mut r) = r.try_borrow_mut() {
            r.note_sent(now);
        }
    });
    // SAFETY: inputs는 호출 동안 유효하고 크기는 INPUT 구조체 크기다.
    unsafe { SendInput(inputs.len() as u32, inputs.as_ptr(), std::mem::size_of::<INPUT>() as i32) };
}

unsafe extern "system" fn on_event(
    _hook: HWINEVENTHOOK,
    event: u32,
    hwnd: HWND,
    _id_object: i32,
    _id_child: i32,
    _thread: u32,
    _time: u32,
) {
    enqueue_and_drain(event, hwnd as isize);
}

/// `SendMessageTimeoutW` 대기 중 들어오는 재진입 콜백은 큐에만 넣고, 바깥 호출이 순서대로 처리한다.
fn enqueue_and_drain(event: u32, hwnd: isize) {
    QUEUE.with(|q| q.borrow_mut().push_back((event, hwnd)));
    if BUSY.with(|b| b.replace(true)) {
        return;
    }
    while let Some((event, hwnd)) = QUEUE.with(|q| q.borrow_mut().pop_front()) {
        CTX.with(|c| {
            if let Some(ctx) = c.borrow_mut().as_mut() {
                handle(ctx, event, hwnd);
            }
        });
    }
    BUSY.with(|b| b.set(false));
}

fn handle(ctx: &mut Ctx, event: u32, hwnd: isize) {
    let pids = ctx.shared.pids.lock().unwrap_or_else(PoisonError::into_inner).clone();
    let restore = ctx.shared.restore.load(Ordering::SeqCst);
    if event == EVENT_SYSTEM_FOREGROUND {
        ctx.tracker.on_foreground(&Win32Ime, hwnd, pids.contains(&window_pid(hwnd)), restore);
        return;
    }
    // 이벤트 HWND가 최상위 창이 아닐 수 있어 PID로 전경 scrcpy 창과 대조한다.
    // SAFETY: 순수 조회 함수.
    let foreground = unsafe { GetForegroundWindow() } as isize;
    let pid = window_pid(foreground);
    if foreground != 0 && pids.contains(&pid) && window_pid(hwnd) == pid {
        ctx.tracker.on_mirror_ime_change(&Win32Ime, foreground);
    }
}

fn window_pid(hwnd: isize) -> u32 {
    let mut pid = 0u32;
    if hwnd != 0 {
        // SAFETY: 잘못된 HWND면 0을 돌려준다.
        unsafe { GetWindowThreadProcessId(hwnd as HWND, &mut pid) };
    }
    pid
}

/// 대상 창 스레드의 기본 IME 창에 `WM_IME_CONTROL`을 보낸다. 응답 없는 창은 300ms 뒤 포기한다.
fn ime_control(hwnd: isize, command: usize, value: isize) -> Option<usize> {
    // SAFETY: 잘못된 HWND면 null을 돌려준다.
    let ime = unsafe { ImmGetDefaultIMEWnd(hwnd as HWND) };
    if ime.is_null() {
        return None;
    }
    let mut result = 0usize;
    // SAFETY: result는 호출 동안 유효하다. SMTO_ABORTIFHUNG으로 멈춘 창에서 대기하지 않는다.
    let ok = unsafe {
        SendMessageTimeoutW(ime, WM_IME_CONTROL, command, value, SMTO_ABORTIFHUNG, IME_CONTROL_TIMEOUT_MS, &mut result)
    };
    (ok != 0).then_some(result)
}

struct Win32Ime;

impl ImeBackend for Win32Ime {
    fn read(&self, hwnd: isize) -> Option<ImeMode> {
        Some(ImeMode {
            open: ime_control(hwnd, IMC_GETOPENSTATUS, 0)? != 0,
            conversion: ime_control(hwnd, IMC_GETCONVERSIONMODE, 0)? as u32,
        })
    }

    fn set_english(&self, hwnd: isize, current: ImeMode) -> bool {
        ime_control(hwnd, IMC_SETCONVERSIONMODE, (current.conversion & !IME_CMODE_NATIVE) as isize);
        self.read(hwnd).is_some_and(|m| !m.is_hangul())
    }

    fn set_hangul(&self, hwnd: isize, current: ImeMode) -> bool {
        if !current.open {
            ime_control(hwnd, IMC_SETOPENSTATUS, 1);
        }
        ime_control(hwnd, IMC_SETCONVERSIONMODE, (current.conversion | IME_CMODE_NATIVE) as isize);
        self.read(hwnd).is_some_and(ImeMode::is_hangul)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 실제 PID가 될 수 없는 값(Windows PID는 4의 배수). 전경 창과 일치하지 않아 모든 키가 통과한다.
    const NO_PID: u32 = u32::MAX;

    #[test]
    fn keyboard_hook_registers_only_when_requested_and_unhooks_on_stop() {
        let worker = Worker::start(vec![NO_PID], true, true).expect("IME 감시 스레드 시작");
        assert!(worker.remap());
        assert!(worker.key_hooked(), "WH_KEYBOARD_LL 등록 실패: {:?}", worker.warning());
        worker.stop();

        let worker = Worker::start(vec![NO_PID], true, false).expect("IME 감시 스레드 시작");
        assert!(!worker.remap());
        assert!(!worker.key_hooked());
        assert!(!worker.warning().unwrap_or_default().contains("키보드 훅"));
        worker.stop();
    }
}
