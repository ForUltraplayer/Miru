//! @file proc.rs
//! @brief 콘솔 창 없는 자식 프로세스 생성 · PID 강제 종료 (Windows 경계)

use std::ffi::OsStr;
use tokio::process::Command;

/// `CREATE_NO_WINDOW`: 릴리스 빌드(GUI 서브시스템)에서 adb/scrcpy 콘솔 창이 깜박이지 않게 한다.
const CREATE_NO_WINDOW: u32 = 0x0800_0000;

pub fn hidden_command(program: impl AsRef<OsStr>) -> Command {
    let mut cmd = Command::new(program);
    #[cfg(windows)]
    cmd.creation_flags(CREATE_NO_WINDOW);
    cmd.stdin(std::process::Stdio::null());
    cmd
}

/// 앱 종료 경로처럼 비동기 대기가 불가능한 곳에서 우리가 띄운 PID만 종료한다.
/// 대기 태스크가 프로세스 핸들을 쥐고 있으므로 종료 전 PID 재사용은 일어나지 않는다.
#[cfg(windows)]
pub fn kill_pid(pid: u32) -> bool {
    use windows_sys::Win32::Foundation::CloseHandle;
    use windows_sys::Win32::System::Threading::{OpenProcess, PROCESS_TERMINATE, TerminateProcess};
    // SAFETY: OpenProcess가 돌려준 핸들만 사용하고 즉시 닫는다.
    unsafe {
        let handle = OpenProcess(PROCESS_TERMINATE, 0, pid);
        if handle.is_null() {
            return false;
        }
        let ok = TerminateProcess(handle, 1) != 0;
        CloseHandle(handle);
        ok
    }
}

#[cfg(not(windows))]
pub fn kill_pid(_pid: u32) -> bool {
    false
}
