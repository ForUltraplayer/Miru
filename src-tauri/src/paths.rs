//! @file paths.rs
//! @brief 번들 scrcpy · adb 바이너리 경로 해석 (개발 모드 · 배포 빌드 공통)

use std::path::{Path, PathBuf};

const BIN_SUBDIR: &str = "resources/bin";

#[derive(Debug, Clone)]
pub struct BinPaths {
    pub dir: PathBuf,
    pub adb: PathBuf,
    pub scrcpy: PathBuf,
    pub server: PathBuf,
}

impl BinPaths {
    fn in_dir(dir: &Path) -> Self {
        Self {
            dir: dir.to_path_buf(),
            adb: dir.join("adb.exe"),
            scrcpy: dir.join("scrcpy.exe"),
            server: dir.join("scrcpy-server"),
        }
    }

    fn is_complete(&self) -> bool {
        self.adb.is_file() && self.scrcpy.is_file() && self.server.is_file()
    }
}

/// 후보 순서
/// 1. Tauri 리소스 폴더(`bundle.resources` 대상: 설치본 · `tauri dev`의 target 복사본)
/// 2. 실행 파일 옆 `resources/bin`(`--no-bundle` 산출물 직접 실행)
/// 3. 디버그 빌드 한정 `src-tauri/resources/bin` 원본
pub fn resolve(resource_dir: Option<PathBuf>) -> Result<BinPaths, String> {
    let exe_dir = std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf));
    // 릴리스 빌드에는 빌드 PC 경로(`CARGO_MANIFEST_DIR`)가 들어가지 않게 조건부 컴파일한다.
    #[cfg(debug_assertions)]
    let dev_dir = Some(PathBuf::from(env!("CARGO_MANIFEST_DIR")));
    #[cfg(not(debug_assertions))]
    let dev_dir: Option<PathBuf> = None;
    let candidates: Vec<PathBuf> = [resource_dir, exe_dir, dev_dir]
        .into_iter()
        .flatten()
        .map(|base| base.join(BIN_SUBDIR))
        .collect();
    candidates
        .iter()
        .map(|dir| BinPaths::in_dir(dir))
        .find(BinPaths::is_complete)
        .ok_or_else(|| {
            let tried: Vec<String> = candidates.iter().map(|p| p.display().to_string()).collect();
            format!(
                "번들 scrcpy/adb를 찾지 못했습니다. 확인한 경로: {}",
                tried.join(", ")
            )
        })
}
