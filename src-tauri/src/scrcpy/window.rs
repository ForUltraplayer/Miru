//! @file scrcpy/window.rs
//! @brief scrcpy 창(PID 기준) 탐색 · 화면 켜기/끄기 단축키 메시지 전달 (Win32 경계)
//!
//! scrcpy에는 실행 중 화면 전원을 바꾸는 CLI·IPC가 없어 창 단축키(MOD+Shift+O 켜기, MOD+O 끄기)를
//! `PostMessage`로 보낸다. 포커스를 빼앗지 않으며, 기본 MOD(왼쪽 Alt)를 전제로 한다.

#[cfg(windows)]
mod imp {
    use windows_sys::Win32::Foundation::{HWND, LPARAM, WPARAM};
    use windows_sys::Win32::UI::Input::KeyboardAndMouse::{MAPVK_VK_TO_VSC, MapVirtualKeyW};
    use windows_sys::Win32::UI::WindowsAndMessaging::{
        EnumWindows, GetWindowThreadProcessId, IsWindowVisible, PostMessageW, WM_KEYUP, WM_SYSKEYDOWN,
        WM_SYSKEYUP,
    };

    const VK_MENU: u32 = 0x12;
    const VK_LMENU: usize = 0xA4;
    const VK_SHIFT: u32 = 0x10;
    const VK_LSHIFT: usize = 0xA0;
    const VK_O: u32 = 0x4F;

    struct Search {
        pid: u32,
        found: HWND,
    }

    unsafe extern "system" fn enum_proc(hwnd: HWND, lparam: LPARAM) -> i32 {
        // SAFETY: lparam은 find_window가 넘긴 Search 포인터이며 열거 동안 유효하다.
        let search = unsafe { &mut *(lparam as *mut Search) };
        let mut pid = 0u32;
        unsafe { GetWindowThreadProcessId(hwnd, &mut pid) };
        if pid == search.pid && unsafe { IsWindowVisible(hwnd) } != 0 {
            search.found = hwnd;
            return 0;
        }
        1
    }

    pub fn find_window(pid: u32) -> Option<isize> {
        let mut search = Search { pid, found: std::ptr::null_mut() };
        // SAFETY: 콜백은 search가 살아 있는 동안에만 호출된다.
        unsafe { EnumWindows(Some(enum_proc), &mut search as *mut Search as LPARAM) };
        (!search.found.is_null()).then_some(search.found as isize)
    }

    fn key_lparam(vk: u32, up: bool, alt_down: bool) -> LPARAM {
        // SAFETY: 순수 조회 함수.
        let scan = unsafe { MapVirtualKeyW(vk, MAPVK_VK_TO_VSC) };
        let mut l: u32 = 1 | (scan << 16);
        if alt_down {
            l |= 1 << 29;
        }
        if up {
            l |= (1 << 30) | (1 << 31);
        }
        l as i32 as LPARAM
    }

    pub fn post_screen_shortcut(hwnd: isize, turn_on: bool) -> bool {
        let hwnd = hwnd as HWND;
        let mut messages: Vec<(u32, usize, LPARAM)> = vec![(WM_SYSKEYDOWN, VK_LMENU, key_lparam(VK_MENU, false, true))];
        if turn_on {
            messages.push((WM_SYSKEYDOWN, VK_LSHIFT, key_lparam(VK_SHIFT, false, true)));
        }
        messages.push((WM_SYSKEYDOWN, VK_O as usize, key_lparam(VK_O, false, true)));
        messages.push((WM_SYSKEYUP, VK_O as usize, key_lparam(VK_O, true, true)));
        if turn_on {
            messages.push((WM_SYSKEYUP, VK_LSHIFT, key_lparam(VK_SHIFT, true, true)));
        }
        messages.push((WM_KEYUP, VK_LMENU, key_lparam(VK_MENU, true, false)));
        messages
            .into_iter()
            // SAFETY: 유효성은 OS가 검사하며 실패 시 0을 돌려준다.
            .all(|(msg, wparam, lparam)| unsafe { PostMessageW(hwnd, msg, wparam as WPARAM, lparam) } != 0)
    }
}

#[cfg(windows)]
pub use imp::{find_window, post_screen_shortcut};

#[cfg(not(windows))]
pub fn find_window(_pid: u32) -> Option<isize> {
    None
}

#[cfg(not(windows))]
pub fn post_screen_shortcut(_hwnd: isize, _turn_on: bool) -> bool {
    false
}
