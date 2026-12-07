//! @file adb/files.rs
//! @brief `/sdcard` 파일 탐색: 경로 정규화 · 셸 이스케이프 · `ls` 파서 · 목록 · 새 폴더 · 이름 변경 · 삭제 ·
//! `adb push`/`pull` 전송 작업(파일 단위 `fs:progress` · 취소 · 앱 종료 정리)

use crate::proc::{hidden_command, kill_pid};
use serde::Serialize;
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::watch;

pub const ROOT: &str = "/sdcard";
const RC_MARKER: &str = "__MIRU_RC__";
const NODIR_MARKER: &str = "__MIRU_NODIR__";
const EXISTS_MARKER: &str = "__MIRU_EXISTS__";
const SHELL_TIMEOUT: Duration = Duration::from_secs(20);
const DELETE_TIMEOUT: Duration = Duration::from_secs(120);
/// 셸 명령 한 번에 넣는 삭제 경로 수(오래된 adb의 셸 명령 길이 제한 대비).
const DELETE_CHUNK: usize = 50;

// ---------------------------------------------------------------------------
// 경로 · 이름 검증 · 셸 이스케이프 (단위 테스트 대상)
// ---------------------------------------------------------------------------

/// 화면에서 받은 폰 경로를 `/sdcard` 또는 `/sdcard/…`로 정규화한다.
/// 빈 구성 요소 · `.`은 지우고, `..` · NUL · 제어문자 · `/sdcard` 밖 경로(`/sdcardX` 포함)는 거부한다.
pub fn normalize_remote_path(input: &str) -> Result<String, String> {
    if input.chars().any(char::is_control) {
        return Err("경로에 제어문자가 있습니다".into());
    }
    if !input.starts_with('/') {
        return Err(format!("폰 경로는 {ROOT}로 시작해야 합니다"));
    }
    let mut parts = input.split('/').filter(|p| !p.is_empty() && *p != ".");
    if parts.next() != Some("sdcard") {
        return Err(format!("{ROOT} 밖의 경로는 열 수 없습니다"));
    }
    let rest: Vec<&str> = parts.collect();
    if rest.contains(&"..") {
        return Err("경로에 '..'를 쓸 수 없습니다".into());
    }
    Ok(std::iter::once(ROOT).chain(rest).collect::<Vec<_>>().join("/"))
}

/// 새 폴더 · 새 이름. 빈 이름 · `.` · `..` · `/` · 제어문자 · 255바이트 초과는 거부한다.
pub fn validate_name(name: &str) -> Result<(), String> {
    if name.trim().is_empty() {
        return Err("이름을 입력하세요".into());
    }
    if name == "." || name == ".." {
        return Err("'.' 또는 '..'는 이름으로 쓸 수 없습니다".into());
    }
    if name.contains('/') {
        return Err("이름에 '/'를 쓸 수 없습니다".into());
    }
    if name.chars().any(char::is_control) {
        return Err("이름에 제어문자를 쓸 수 없습니다".into());
    }
    if name.len() > 255 {
        return Err("이름이 너무 깁니다(255바이트 이하)".into());
    }
    Ok(())
}

/// POSIX 셸 단일 따옴표 이스케이프(`'` → `'\''`). `adb shell` 명령 문자열에만 쓴다.
pub fn shell_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', r"'\''"))
}

/// 정규화된 경로의 상위 폴더(`/sdcard`의 상위는 `/sdcard`).
pub fn parent_of(path: &str) -> &str {
    match path.rsplit_once('/') {
        Some((parent, _)) if parent.len() >= ROOT.len() => parent,
        _ => ROOT,
    }
}

fn base_name(path: &str) -> &str {
    path.rsplit_once('/').map_or(path, |(_, name)| name)
}

fn join(dir: &str, name: &str) -> String {
    format!("{dir}/{name}")
}

// ---------------------------------------------------------------------------
// `ls -lAnLN` 파서 (단위 테스트 대상)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct FileEntry {
    pub name: String,
    pub path: String,
    pub is_dir: bool,
    pub size: u64,
    /// 폰 현지 시각 `YYYY-MM-DD HH:MM`(toybox `ls -l` 표기 그대로).
    pub modified_at: String,
    /// 화면 아이콘 구분용 종류(확장자 기준).
    pub kind: FileKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum FileKind {
    Dir,
    Image,
    Video,
    Audio,
    Document,
    Archive,
    Other,
}

/// 확장자(대소문자 무시)로 파일 종류를 고른다. 확장자 없음 · `.숨김파일`은 `Other`.
pub fn file_kind(name: &str, is_dir: bool) -> FileKind {
    if is_dir {
        return FileKind::Dir;
    }
    let Some((stem, ext)) = name.rsplit_once('.') else { return FileKind::Other };
    if stem.is_empty() {
        return FileKind::Other;
    }
    match ext.to_ascii_lowercase().as_str() {
        "jpg" | "jpeg" | "png" | "webp" | "gif" | "bmp" | "heic" | "heif" | "avif" | "svg" => FileKind::Image,
        "mp4" | "mkv" | "mov" | "webm" | "avi" | "3gp" => FileKind::Video,
        "mp3" | "wav" | "flac" | "m4a" | "ogg" | "aac" | "opus" => FileKind::Audio,
        "pdf" | "txt" | "md" | "doc" | "docx" | "xls" | "xlsx" | "ppt" | "pptx" | "hwp" | "hwpx" | "csv" | "json" => FileKind::Document,
        "zip" | "7z" | "rar" | "tar" | "gz" | "apk" | "xapk" => FileKind::Archive,
        _ => FileKind::Other,
    }
}

/// 공백으로 나뉜 토큰과 원문 위치(이름 안의 연속 공백을 보존하려고 위치를 쓴다).
fn tokens_with_pos(line: &str) -> Vec<(usize, &str)> {
    let mut out = Vec::new();
    let mut start = None;
    for (i, c) in line.char_indices() {
        match (c == ' ' || c == '\t', start) {
            (true, Some(s)) => {
                out.push((s, &line[s..i]));
                start = None;
            }
            (false, None) => start = Some(i),
            _ => {}
        }
    }
    if let Some(s) = start {
        out.push((s, &line[s..]));
    }
    out
}

fn is_date(t: &str) -> bool {
    let b = t.as_bytes();
    b.len() == 10 && b[4] == b'-' && b[7] == b'-' && t.chars().enumerate().all(|(i, c)| i == 4 || i == 7 || c.is_ascii_digit())
}

fn is_time(t: &str) -> bool {
    let b = t.as_bytes();
    b.len() == 5 && b[2] == b':' && t.chars().enumerate().all(|(i, c)| i == 2 || c.is_ascii_digit())
}

fn is_mode(t: &str) -> bool {
    t.len() >= 10 && t.starts_with(['-', 'd', 'l', 'c', 'b', 'p', 's'])
}

/// toybox `ls -l` 한 줄: `권한 링크 uid gid 크기 YYYY-MM-DD HH:MM 이름`. 이름은 시각 다음 공백 1칸 뒤 끝까지.
/// 심볼릭 링크(`-L`로 따라가지 못한 깨진 링크)는 `이름 -> 대상`에서 이름만 쓴다.
pub fn parse_ls_line(line: &str, dir: &str) -> Option<FileEntry> {
    let line = line.trim_end_matches(['\r', '\n']);
    let tokens = tokens_with_pos(line);
    let mode = tokens.first()?.1;
    if !is_mode(mode) {
        return None;
    }
    let date_idx = (4..tokens.len().saturating_sub(1)).find(|&i| is_date(tokens[i].1) && is_time(tokens[i + 1].1))?;
    let (time_pos, time) = tokens[date_idx + 1];
    let rest = &line[time_pos + time.len()..];
    let mut name = rest.strip_prefix(' ').unwrap_or(rest);
    if mode.starts_with('l') {
        name = name.split_once(" -> ").map_or(name, |(n, _)| n);
    }
    if name.is_empty() || name == "." || name == ".." || name.contains('/') {
        return None;
    }
    let is_dir = mode.starts_with('d');
    Some(FileEntry {
        name: name.to_string(),
        path: join(dir, name),
        is_dir,
        size: tokens[date_idx - 1].1.parse().unwrap_or(0),
        modified_at: format!("{} {}", tokens[date_idx].1, time),
        kind: file_kind(name, is_dir),
    })
}

/// 폴더 우선 · 이름순(대소문자 무시) 정렬.
pub fn parse_ls(out: &str, dir: &str) -> Vec<FileEntry> {
    let mut entries: Vec<FileEntry> = out.lines().filter_map(|l| parse_ls_line(l, dir)).collect();
    entries.sort_by(|a, b| {
        b.is_dir.cmp(&a.is_dir).then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase())).then_with(|| a.name.cmp(&b.name))
    });
    entries
}

/// 셸 스크립트 마지막 줄 `__MIRU_RC__<코드>`를 떼어 (종료 코드, 나머지 출력)으로 나눈다.
/// 셸 v2 미지원 기기(종료 코드 미전달)에서도 판정하려고 표식을 쓴다.
pub fn split_rc(stdout: &str) -> (Option<i32>, String) {
    let trimmed = stdout.trim_end();
    match trimmed.rsplit_once(RC_MARKER) {
        Some((body, code)) => (code.trim().parse().ok(), body.to_string()),
        None => (None, trimmed.to_string()),
    }
}

// ---------------------------------------------------------------------------
// adb shell 단발 명령
// ---------------------------------------------------------------------------

struct ShellOut {
    rc: Option<i32>,
    stdout: String,
    stderr: String,
}

impl ShellOut {
    fn error_detail(&self) -> String {
        let text = if self.stderr.trim().is_empty() { &self.stdout } else { &self.stderr };
        text.lines().map(str::trim).find(|l| !l.is_empty()).unwrap_or("알 수 없는 오류").to_string()
    }
}

/// `script`는 이미 `shell_quote`로 경로를 감싼 셸 명령이다. 끝에 종료 코드 표식을 붙여 실행한다.
async fn shell(adb: &Path, serial: &str, script: &str, timeout: Duration) -> Result<ShellOut, String> {
    let full = format!("{script}; echo {RC_MARKER}$?");
    let output = tokio::time::timeout(
        timeout,
        hidden_command(adb).args(["-s", serial, "shell", &full]).kill_on_drop(true).output(),
    )
    .await
    .map_err(|_| format!("폰 응답 시간 초과({}초)", timeout.as_secs()))?
    .map_err(|e| format!("adb 실행 실패({}): {e}", adb.display()))?;
    let (rc, stdout) = split_rc(&String::from_utf8_lossy(&output.stdout));
    let stderr = String::from_utf8_lossy(&output.stderr).to_string();
    if rc.is_none() {
        let detail = if stderr.trim().is_empty() { stdout.trim().to_string() } else { stderr.trim().to_string() };
        return Err(format!("adb shell 실패: {detail}"));
    }
    Ok(ShellOut { rc, stdout, stderr })
}

pub async fn list(adb: &Path, serial: &str, path: &str) -> Result<Vec<FileEntry>, String> {
    let dir = normalize_remote_path(path)?;
    // `/sdcard` 자체가 심볼릭 링크라 끝에 `/`를 붙여야 링크가 아닌 내용을 나열한다.
    let q = shell_quote(&format!("{dir}/"));
    let script = format!("if [ -d {q} ]; then ls -lAnLN {q}; else echo {NODIR_MARKER}; fi");
    let out = shell(adb, serial, &script, SHELL_TIMEOUT).await?;
    if out.stdout.trim() == NODIR_MARKER {
        return Err(format!("폴더를 찾을 수 없습니다: {dir}"));
    }
    let entries = parse_ls(&out.stdout, &dir);
    // 깨진 링크가 있으면 `ls -L`이 1을 돌려주므로, 항목이 하나도 없을 때만 오류로 본다.
    if out.rc != Some(0) && entries.is_empty() && !out.stderr.trim().is_empty() {
        return Err(format!("폴더를 읽지 못했습니다: {}", out.error_detail()));
    }
    Ok(entries)
}

pub async fn mkdir(adb: &Path, serial: &str, parent: &str, name: &str) -> Result<String, String> {
    let parent = normalize_remote_path(parent)?;
    validate_name(name)?;
    let target = join(&parent, name);
    let q = shell_quote(&target);
    let out = shell(adb, serial, &format!("if [ -e {q} ]; then echo {EXISTS_MARKER}; else mkdir -- {q}; fi"), SHELL_TIMEOUT).await?;
    if out.stdout.contains(EXISTS_MARKER) {
        return Err(format!("같은 이름이 이미 있습니다: {name}"));
    }
    if out.rc != Some(0) {
        return Err(format!("폴더를 만들지 못했습니다: {}", out.error_detail()));
    }
    Ok(target)
}

pub async fn rename(adb: &Path, serial: &str, path: &str, new_name: &str) -> Result<String, String> {
    let source = normalize_remote_path(path)?;
    if source == ROOT {
        return Err(format!("{ROOT} 자체는 이름을 바꿀 수 없습니다"));
    }
    validate_name(new_name)?;
    let target = join(parent_of(&source), new_name);
    if target == source {
        return Ok(target);
    }
    let (qs, qt) = (shell_quote(&source), shell_quote(&target));
    // `mv`는 대상이 있으면 덮어쓰므로 먼저 확인한다. 저장소는 대소문자를 구분하지 않으므로 대소문자만 바꾸는 경우는 확인 생략.
    let script = if target.eq_ignore_ascii_case(&source) {
        format!("mv -- {qs} {qt}")
    } else {
        format!("if [ -e {qt} ]; then echo {EXISTS_MARKER}; else mv -- {qs} {qt}; fi")
    };
    let out = shell(adb, serial, &script, SHELL_TIMEOUT).await?;
    if out.stdout.contains(EXISTS_MARKER) {
        return Err(format!("같은 이름이 이미 있습니다: {new_name}"));
    }
    if out.rc != Some(0) {
        return Err(format!("이름을 바꾸지 못했습니다: {}", out.error_detail()));
    }
    Ok(target)
}

/// 삭제 대상 정규화. `/sdcard` 자체(정규화 후 판정)는 거부한다.
pub fn delete_targets(paths: &[String]) -> Result<Vec<String>, String> {
    if paths.is_empty() {
        return Err("삭제할 항목이 없습니다".into());
    }
    let mut targets = Vec::with_capacity(paths.len());
    for p in paths {
        let path = normalize_remote_path(p)?;
        if path == ROOT {
            return Err(format!("{ROOT} 전체는 삭제할 수 없습니다"));
        }
        if !targets.contains(&path) {
            targets.push(path);
        }
    }
    Ok(targets)
}

pub async fn delete(adb: &Path, serial: &str, paths: &[String]) -> Result<(), String> {
    let targets = delete_targets(paths)?;
    for chunk in targets.chunks(DELETE_CHUNK) {
        let quoted: Vec<String> = chunk.iter().map(|p| shell_quote(p)).collect();
        let out = shell(adb, serial, &format!("rm -rf -- {}", quoted.join(" ")), DELETE_TIMEOUT).await?;
        if out.rc != Some(0) {
            return Err(format!("삭제하지 못한 항목이 있습니다: {}", out.error_detail()));
        }
    }
    Ok(())
}

async fn exists(adb: &Path, serial: &str, path: &str) -> Result<bool, String> {
    let q = shell_quote(path);
    Ok(shell(adb, serial, &format!("if [ -e {q} ]; then echo {EXISTS_MARKER}; fi"), SHELL_TIMEOUT)
        .await?
        .stdout
        .contains(EXISTS_MARKER))
}

// ---------------------------------------------------------------------------
// 전송 작업 (`adb push`/`pull`: 셸 미경유 · OS 인자 배열 직접 전달)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum TransferKind {
    Upload,
    Download,
}

/// `fs:progress` 이벤트 본문. `percent`는 끝난 파일 수 기준(파일 단위 진행률).
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct TransferProgress {
    pub job_id: String,
    pub kind: TransferKind,
    pub current_file: Option<String>,
    pub file_index: usize,
    pub file_count: usize,
    pub percent: u8,
    pub done: bool,
    pub cancelled: bool,
    /// 끝났을 때 실패 · 건너뜀 항목 요약(없으면 `None`).
    pub error: Option<String>,
}

pub fn percent(done: usize, total: usize) -> u8 {
    if total == 0 { 100 } else { u8::try_from(done * 100 / total).unwrap_or(100) }
}

/// `dir` 안에서 `name`과 겹치지 않는 경로(`이름 (1).확장자` …). PC 파일을 덮어쓰지 않으려고 쓴다.
pub fn unique_local_path(dir: &Path, name: &str, exists: impl Fn(&Path) -> bool) -> PathBuf {
    let first = dir.join(name);
    if !exists(&first) {
        return first;
    }
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s, format!(".{e}")),
        _ => (name, String::new()),
    };
    (1..)
        .map(|n| dir.join(format!("{stem} ({n}){ext}")))
        .find(|p| !exists(p))
        .expect("무한 반복자")
}

/// Windows 파일 이름에 못 쓰는 문자를 `_`로 바꾼다(폰 이름 그대로 PC에 받을 때).
pub fn windows_safe_name(name: &str) -> String {
    let replaced: String = name
        .chars()
        .map(|c| if matches!(c, '<' | '>' | ':' | '"' | '\\' | '|' | '?' | '*') || c.is_control() { '_' } else { c })
        .collect();
    let trimmed = replaced.trim_end_matches(['.', ' ']);
    if trimmed.is_empty() { "_".into() } else { trimmed.to_string() }
}

/// 업로드 원본 PC 경로 검증: 절대 경로 · 존재 · 파일 이름 있음. (원본, 폰에 둘 이름) 목록.
pub fn upload_items(local_paths: &[String]) -> Result<Vec<(PathBuf, String)>, String> {
    if local_paths.is_empty() {
        return Err("업로드할 파일이 없습니다".into());
    }
    local_paths
        .iter()
        .map(|p| {
            let path = PathBuf::from(p);
            if !path.is_absolute() || !path.exists() {
                return Err(format!("PC 파일을 찾을 수 없습니다: {p}"));
            }
            let name = path.file_name().map(|n| n.to_string_lossy().to_string()).ok_or_else(|| format!("파일 이름이 없습니다: {p}"))?;
            validate_name(&name)?;
            Ok((path, name))
        })
        .collect()
}

/// 진행 이벤트 전달자(앱에서는 `fs:progress` emit, 시험에서는 수집).
pub type ProgressSink = Arc<dyn Fn(TransferProgress) + Send + Sync>;

struct Job {
    cancel: watch::Sender<bool>,
    /// 실행 중인 adb 자식 PID(0이면 없음). 앱 종료 시 정리 대상.
    pid: Arc<AtomicU32>,
}

#[derive(Default)]
pub struct TransferJobs {
    jobs: Arc<Mutex<HashMap<String, Job>>>,
}

/// 파일 하나 전송 결과.
enum Step {
    Done,
    Failed(String),
    Cancelled,
}

impl TransferJobs {
    /// 진행 중이면 취소 신호를 보내고 `true`. 작업 태스크가 adb를 종료하고 부분 파일을 지운 뒤 최종 이벤트를 보낸다.
    pub fn cancel(&self, job_id: &str) -> bool {
        self.jobs.lock().unwrap().get(job_id).is_some_and(|j| j.cancel.send(true).is_ok())
    }

    /// 앱 종료: 비동기 정리를 기다릴 수 없으므로 실행 중 adb만 즉시 종료한다(부분 파일은 남을 수 있음).
    pub fn shutdown(&self) {
        self.jobs.lock().unwrap().drain().for_each(|(_, job)| {
            let _ = job.cancel.send(true);
            let pid = job.pid.swap(0, Ordering::SeqCst);
            if pid != 0 {
                kill_pid(pid);
            }
        });
    }

    pub fn start_upload(
        &self,
        sink: ProgressSink,
        adb: PathBuf,
        serial: String,
        local_paths: &[String],
        remote_dir: &str,
    ) -> Result<String, String> {
        let remote_dir = normalize_remote_path(remote_dir)?;
        let items = upload_items(local_paths)?;
        self.spawn(sink, TransferKind::Upload, move |job| async move {
            let total = items.len();
            let mut failures = Vec::new();
            for (i, (local, name)) in items.into_iter().enumerate() {
                job.emit(Some(name.clone()), i, total, false, false, None);
                let target = join(&remote_dir, &name);
                match exists(&adb, &serial, &target).await {
                    Ok(true) => {
                        failures.push(format!("{name}: 폰에 같은 이름이 있어 건너뜀"));
                        continue;
                    }
                    Ok(false) => {}
                    Err(e) => {
                        failures.push(format!("{name}: {e}"));
                        continue;
                    }
                }
                let args = ["-s".into(), serial.clone(), "push".into(), local.into_os_string().to_string_lossy().to_string(), target.clone()];
                match job.run(&adb, &args).await {
                    Step::Done => {}
                    Step::Failed(e) => failures.push(format!("{name}: {e}")),
                    Step::Cancelled => {
                        // 이번 파일은 전송 전에 없던 경로이므로 부분 업로드분을 지운다.
                        let _ = shell(&adb, &serial, &format!("rm -rf -- {}", shell_quote(&target)), SHELL_TIMEOUT).await;
                        return job.finish_cancelled(i, total);
                    }
                }
            }
            job.finish(total, failures);
        })
    }

    pub fn start_download(
        &self,
        sink: ProgressSink,
        adb: PathBuf,
        serial: String,
        remote_paths: &[String],
        local_dir: &str,
    ) -> Result<String, String> {
        let local_dir = PathBuf::from(local_dir);
        if !local_dir.is_absolute() || !local_dir.is_dir() {
            return Err(format!("PC 저장 폴더를 찾을 수 없습니다: {}", local_dir.display()));
        }
        if remote_paths.is_empty() {
            return Err("다운로드할 항목이 없습니다".into());
        }
        let sources = remote_paths.iter().map(|p| normalize_remote_path(p)).collect::<Result<Vec<_>, _>>()?;
        if sources.iter().any(|p| p == ROOT) {
            return Err(format!("{ROOT} 전체는 한 번에 받을 수 없습니다. 폴더를 골라 받으세요"));
        }
        self.spawn(sink, TransferKind::Download, move |job| async move {
            let total = sources.len();
            let mut failures = Vec::new();
            for (i, source) in sources.into_iter().enumerate() {
                let name = base_name(&source).to_string();
                job.emit(Some(name.clone()), i, total, false, false, None);
                // 같은 이름 PC 파일은 덮어쓰지 않고 `이름 (n)`으로 받는다.
                let target = unique_local_path(&local_dir, &windows_safe_name(&name), |p| p.exists());
                let args = ["-s".into(), serial.clone(), "pull".into(), source.clone(), target.to_string_lossy().to_string()];
                match job.run(&adb, &args).await {
                    Step::Done => {}
                    Step::Failed(e) => failures.push(format!("{name}: {e}")),
                    Step::Cancelled => {
                        // 전송 전에 없던 경로이므로 부분 다운로드분을 지운다.
                        let _ = if target.is_dir() { std::fs::remove_dir_all(&target) } else { std::fs::remove_file(&target) };
                        return job.finish_cancelled(i, total);
                    }
                }
            }
            job.finish(total, failures);
        })
    }

    fn spawn<F, Fut>(&self, sink: ProgressSink, kind: TransferKind, body: F) -> Result<String, String>
    where
        F: FnOnce(JobCtx) -> Fut + Send + 'static,
        Fut: Future<Output = ()> + Send + 'static,
    {
        let job_id = crate::wireless::qr::random_alphanumeric(12)?;
        let (cancel, cancel_rx) = watch::channel(false);
        let pid = Arc::new(AtomicU32::new(0));
        self.jobs.lock().unwrap().insert(job_id.clone(), Job { cancel, pid: Arc::clone(&pid) });
        let ctx = JobCtx { sink, job_id: job_id.clone(), kind, cancel: cancel_rx, pid, jobs: Arc::clone(&self.jobs) };
        tauri::async_runtime::spawn(body(ctx));
        Ok(job_id)
    }
}

struct JobCtx {
    sink: ProgressSink,
    job_id: String,
    kind: TransferKind,
    cancel: watch::Receiver<bool>,
    pid: Arc<AtomicU32>,
    jobs: Arc<Mutex<HashMap<String, Job>>>,
}

impl JobCtx {
    fn emit(&self, current_file: Option<String>, index: usize, total: usize, done: bool, cancelled: bool, error: Option<String>) {
        (self.sink)(TransferProgress {
            job_id: self.job_id.clone(),
            kind: self.kind,
            current_file,
            file_index: index,
            file_count: total,
            percent: percent(if done && !cancelled { total } else { index }, total),
            done,
            cancelled,
            error,
        });
    }

    fn unregister(&self) {
        self.jobs.lock().unwrap().remove(&self.job_id);
    }

    fn finish(&self, total: usize, failures: Vec<String>) {
        self.unregister();
        let error = (!failures.is_empty()).then(|| format!("{}건 실패 · {}", failures.len(), failures.join(" / ")));
        self.emit(None, total, total, true, false, error);
    }

    fn finish_cancelled(&self, index: usize, total: usize) {
        self.unregister();
        self.emit(None, index, total, true, true, None);
    }

    /// adb 1회 실행. 취소 신호가 오면 자식을 종료하고 `Cancelled`.
    async fn run(&self, adb: &Path, args: &[String]) -> Step {
        let mut cancel = self.cancel.clone();
        if *cancel.borrow() {
            return Step::Cancelled;
        }
        let mut child = match hidden_command(adb)
            .args(args)
            .stdout(std::process::Stdio::piped())
            .stderr(std::process::Stdio::piped())
            .kill_on_drop(true)
            .spawn()
        {
            Ok(c) => c,
            Err(e) => return Step::Failed(format!("adb 실행 실패: {e}")),
        };
        self.pid.store(child.id().unwrap_or(0), Ordering::SeqCst);
        let (stdout, stderr) = (child.stdout.take(), child.stderr.take());
        // stdout · stderr를 동시에 비워 한쪽 파이프가 차서 멈추는 일을 막는다.
        let read_all = |pipe: Option<Box<dyn tokio::io::AsyncRead + Unpin + Send>>| async move {
            use tokio::io::AsyncReadExt;
            let mut text = String::new();
            if let Some(mut p) = pipe {
                let _ = p.read_to_string(&mut text).await;
            }
            text
        };
        let outputs = async {
            let (out, err) = tokio::join!(
                read_all(stdout.map(|s| Box::new(s) as Box<dyn tokio::io::AsyncRead + Unpin + Send>)),
                read_all(stderr.map(|s| Box::new(s) as Box<dyn tokio::io::AsyncRead + Unpin + Send>)),
            );
            format!("{}\n{}", out.trim(), err.trim())
        };
        let result = tokio::select! {
            r = async { let text = outputs.await; (child.wait().await, text) } => Some(r),
            _ = cancel.wait_for(|c| *c) => None,
        };
        if result.is_none() {
            let _ = child.kill().await;
        }
        self.pid.store(0, Ordering::SeqCst);
        match result {
            None => Step::Cancelled,
            Some((Ok(status), _)) if status.success() => Step::Done,
            Some((Ok(_), text)) => Step::Failed(transfer_error(&text)),
            Some((Err(e), _)) => Step::Failed(format!("adb 대기 실패: {e}")),
        }
    }
}

/// adb push/pull 실패 출력(`adb: error: …`)에서 한 줄을 골라 돌려준다.
pub fn transfer_error(text: &str) -> String {
    let line = text
        .lines()
        .map(str::trim)
        .find(|l| l.contains("error") || l.contains("failed"))
        .or_else(|| text.lines().map(str::trim).find(|l| !l.is_empty()))
        .unwrap_or("알 수 없는 오류");
    let line = line.strip_prefix("adb: error: ").unwrap_or(line);
    if line.contains("Permission denied") || line.contains("Read-only file system") {
        format!("권한이 없는 위치입니다({line})")
    } else if line.contains("No space left") {
        "저장 공간이 부족합니다".into()
    } else {
        line.chars().take(200).collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn normalizes_paths_inside_sdcard() {
        assert_eq!(normalize_remote_path("/sdcard").unwrap(), "/sdcard");
        assert_eq!(normalize_remote_path("/sdcard/").unwrap(), "/sdcard");
        assert_eq!(normalize_remote_path("//sdcard//Download/./a b/").unwrap(), "/sdcard/Download/a b");
        assert_eq!(normalize_remote_path("/sdcard/DCIM/Camera").unwrap(), "/sdcard/DCIM/Camera");
        assert_eq!(normalize_remote_path("/sdcard/사진/여름 휴가").unwrap(), "/sdcard/사진/여름 휴가");
        assert_eq!(normalize_remote_path("/sdcard/it's").unwrap(), "/sdcard/it's");
        assert_eq!(normalize_remote_path("/sdcard/...").unwrap(), "/sdcard/...");
    }

    #[test]
    fn rejects_escapes_and_control_chars() {
        let bad = [
            "",
            "sdcard",
            "sdcard/Download",
            "/",
            "/sdcardX",
            "/sdcard2/Download",
            "/storage/emulated/0",
            "/data/local/tmp",
            "/sdcard/..",
            "/sdcard/../data",
            "/sdcard/Download/../../system",
            "/sdcard/a\u{0}b",
            "/sdcard/a\nb",
            "/sdcard/a\rb",
            "/sdcard/a\tb",
            "/sdcard/\u{1b}[31m",
            "\\sdcard\\Download",
        ];
        for b in bad {
            assert!(normalize_remote_path(b).is_err(), "{b:?}");
        }
    }

    #[test]
    fn validates_names() {
        for ok in ["새 폴더", "a.txt", ".hidden", "it's", "a b  c", "..a", "$(rm -rf)", "`x`"] {
            assert!(validate_name(ok).is_ok(), "{ok:?}");
        }
        let long = "가".repeat(86); // 258바이트
        for bad in ["", "   ", ".", "..", "a/b", "/", "a\u{0}", "a\nb", "a\tb", long.as_str()] {
            assert!(validate_name(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn shell_quote_survives_metacharacters() {
        assert_eq!(shell_quote("/sdcard/a b"), "'/sdcard/a b'");
        assert_eq!(shell_quote("it's"), r"'it'\''s'");
        assert_eq!(shell_quote("$(reboot);`id`|&>\"*"), "'$(reboot);`id`|&>\"*'");
        assert_eq!(shell_quote("''"), r"''\'''\'''");
        assert_eq!(shell_quote(""), "''");
    }

    #[test]
    fn parent_and_delete_root_guard() {
        assert_eq!(parent_of("/sdcard/Download/a"), "/sdcard/Download");
        assert_eq!(parent_of("/sdcard/Download"), "/sdcard");
        assert_eq!(parent_of("/sdcard"), "/sdcard");
        assert!(delete_targets(&["/sdcard".into()]).is_err());
        assert!(delete_targets(&["/sdcard/".into()]).is_err());
        assert!(delete_targets(&["//sdcard/./".into()]).is_err());
        assert!(delete_targets(&["/sdcard/Download/a".into(), "/sdcard".into()]).is_err());
        assert!(delete_targets(&["/sdcard/x/..".into()]).is_err());
        assert!(delete_targets(&[]).is_err());
        assert_eq!(
            delete_targets(&["/sdcard/Download/a".into(), "/sdcard/Download//a".into(), "/sdcard/b c".into()]).unwrap(),
            vec!["/sdcard/Download/a", "/sdcard/b c"]
        );
    }

    /// 시험 기기(Android 17 · toybox 0.8.13) `ls -lAnLN` 형식. 이름은 시험용 가상 값.
    const LS_SAMPLE: &str = "total 219\n\
drwxrws---  3 10315 1023  3452 2025-07-10 21:09 .wallpaper\n\
-rw-rw----  1 10315 1023    32 2026-01-20 09:55 b.data\n\
drwxrws--- 11 10315 1023  3452 2026-11-30 14:27 DCIM\n\
-rwxrwx---  1 10315 1023 17103172 2025-03-09 12:01 여름  휴가 사진.jpg\n\
-rw-rw----  1 10315 1023     0 2026-12-07 10:00  leading space.txt\n\
lrwxrwxrwx  1 10315 1023    11 2022-01-01 09:00 broken -> /nowhere\n\
-rw-rw----  1 10315 1023     5 2026-12-07 10:00 a -> b.txt\n\
drwxrws---  2 10315 1023  3452 2026-10-12 11:35 alarms\n";

    #[test]
    fn parses_ls_with_spaces_korean_links_and_sorting() {
        let entries = parse_ls(LS_SAMPLE, "/sdcard");
        let names: Vec<&str> = entries.iter().map(|e| e.name.as_str()).collect();
        assert_eq!(names, vec![".wallpaper", "alarms", "DCIM", " leading space.txt", "a -> b.txt", "b.data", "broken", "여름  휴가 사진.jpg"]);
        let photo = entries.iter().find(|e| e.name.starts_with("여름")).unwrap();
        assert_eq!(photo.path, "/sdcard/여름  휴가 사진.jpg");
        assert_eq!(photo.size, 17_103_172);
        assert_eq!(photo.modified_at, "2025-03-09 12:01");
        assert!(!photo.is_dir);
        let dcim = entries.iter().find(|e| e.name == "DCIM").unwrap();
        assert!(dcim.is_dir);
        assert_eq!(dcim.path, "/sdcard/DCIM");
        // 일반 파일 이름의 ` -> `는 그대로, 링크 줄은 대상 제거
        assert!(entries.iter().any(|e| e.name == "a -> b.txt" && !e.is_dir));
        assert!(entries.iter().any(|e| e.name == "broken" && !e.is_dir));
    }

    #[test]
    fn classifies_file_kinds_by_extension() {
        let cases = [
            ("DCIM", true, FileKind::Dir),
            ("photo.jpg", true, FileKind::Dir),
            ("a.JPG", false, FileKind::Image),
            ("b.heic", false, FileKind::Image),
            ("c.Svg", false, FileKind::Image),
            ("여름 휴가.avif", false, FileKind::Image),
            ("v.MP4", false, FileKind::Video),
            ("v.3gp", false, FileKind::Video),
            ("s.opus", false, FileKind::Audio),
            ("s.M4A", false, FileKind::Audio),
            ("보고서.hwpx", false, FileKind::Document),
            ("d.PDF", false, FileKind::Document),
            ("data.json", false, FileKind::Document),
            ("app.xapk", false, FileKind::Archive),
            ("backup.tar.gz", false, FileKind::Archive),
            ("README", false, FileKind::Other),
            (".jpg", false, FileKind::Other),
            ("a.", false, FileKind::Other),
            ("a.exe", false, FileKind::Other),
            ("a.jpg.bak", false, FileKind::Other),
        ];
        for (name, dir, kind) in cases {
            assert_eq!(file_kind(name, dir), kind, "{name}");
        }
        let entries = parse_ls(LS_SAMPLE, "/sdcard");
        assert_eq!(entries.iter().find(|e| e.name == "DCIM").unwrap().kind, FileKind::Dir);
        assert_eq!(entries.iter().find(|e| e.name.starts_with("여름")).unwrap().kind, FileKind::Image);
        assert_eq!(entries.iter().find(|e| e.name == "b.data").unwrap().kind, FileKind::Other);
        assert_eq!(serde_json::to_value(FileKind::Document).unwrap(), "document");
    }

    #[test]
    fn ls_ignores_noise_lines() {
        let noise = "total 0\nls: /sdcard/x: Permission denied\n\n__MIRU_NODIR__\ndrwx 1 2 3 4 5\n";
        assert!(parse_ls(noise, "/sdcard").is_empty());
        assert!(parse_ls_line("drwxrws---  2 10315 1023  3452 2026-10-12 11:35 .", "/sdcard").is_none());
        assert!(parse_ls_line("drwxrws---  2 10315 1023  3452 2026-10-12 11:35 ..", "/sdcard").is_none());
        // CRLF 줄 끝
        let e = parse_ls_line("-rw-rw---- 1 0 0 7 2026-12-07 10:00 x.txt\r", "/sdcard/Download").unwrap();
        assert_eq!((e.name.as_str(), e.path.as_str()), ("x.txt", "/sdcard/Download/x.txt"));
    }

    #[test]
    fn rc_marker_split() {
        assert_eq!(split_rc("a\nb\n__MIRU_RC__0\n"), (Some(0), "a\nb\n".to_string()));
        assert_eq!(split_rc("__MIRU_RC__1"), (Some(1), String::new()));
        assert_eq!(split_rc("no marker"), (None, "no marker".to_string()));
    }

    #[test]
    fn unique_local_names_never_overwrite() {
        let taken = ["C:\\d\\a.txt", "C:\\d\\a (1).txt", "C:\\d\\dir", "C:\\d\\.env"];
        let exists = |p: &Path| taken.iter().any(|t| Path::new(t) == p);
        let dir = Path::new("C:\\d");
        assert_eq!(unique_local_path(dir, "a.txt", exists), dir.join("a (2).txt"));
        assert_eq!(unique_local_path(dir, "dir", exists), dir.join("dir (1)"));
        assert_eq!(unique_local_path(dir, ".env", exists), dir.join(".env (1)"));
        assert_eq!(unique_local_path(dir, "new.txt", exists), dir.join("new.txt"));
        assert_eq!(windows_safe_name("a:b*c?.txt"), "a_b_c_.txt");
        assert_eq!(windows_safe_name("name. "), "name");
        assert_eq!(windows_safe_name("..."), "_");
    }

    #[test]
    fn progress_percent_and_errors() {
        assert_eq!(percent(0, 4), 0);
        assert_eq!(percent(1, 3), 33);
        assert_eq!(percent(4, 4), 100);
        assert_eq!(percent(0, 0), 100);
        assert!(transfer_error("adb: error: failed to copy 'x' to '/sdcard/y': remote couldn't create file: Permission denied").starts_with("권한"));
        assert_eq!(transfer_error("\nadb: error: cannot stat 'C:\\x': No such file or directory"), "cannot stat 'C:\\x': No such file or directory");
        assert_eq!(transfer_error(""), "알 수 없는 오류");
    }

    #[test]
    fn upload_items_require_existing_absolute_paths() {
        assert!(upload_items(&[]).is_err());
        assert!(upload_items(&["relative.txt".into()]).is_err());
        let missing = std::env::temp_dir().join("miru-none-•-404.bin");
        assert!(upload_items(&[missing.to_string_lossy().to_string()]).is_err());
        let file = std::env::temp_dir().join(format!("miru-up-{} 한글.txt", std::process::id()));
        std::fs::write(&file, b"x").unwrap();
        let items = upload_items(&[file.to_string_lossy().to_string()]).unwrap();
        assert_eq!(items[0].1, file.file_name().unwrap().to_string_lossy());
        std::fs::remove_file(&file).unwrap();
    }

    // ---- 실기기 (공유 adb 서버 · /sdcard/Download/.miru_test_tmp 생성 후 삭제) ----

    fn bundled_adb() -> PathBuf {
        PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("resources/bin/adb.exe")
    }

    type Rx = tokio::sync::mpsc::UnboundedReceiver<TransferProgress>;

    async fn wait_done(rx: &mut Rx) -> (TransferProgress, Vec<TransferProgress>) {
        let mut seen = Vec::new();
        loop {
            let p = tokio::time::timeout(Duration::from_secs(120), rx.recv())
                .await
                .expect("전송 완료 이벤트 미수신(120초)")
                .expect("채널 닫힘");
            seen.push(p.clone());
            if p.done {
                return (p, seen);
            }
        }
    }

    fn sink() -> (ProgressSink, Rx) {
        let (tx, rx) = tokio::sync::mpsc::unbounded_channel();
        (Arc::new(move |p| { let _ = tx.send(p); }), rx)
    }

    async fn scenario(adb: PathBuf, serial: String, base: &'static str, local: PathBuf) -> Result<(), String> {
        let (adb, serial, local) = (adb.as_path(), serial.as_str(), local.as_path());
        let download = list(adb, serial, "/sdcard/Download").await?;
        println!("Download 항목 {}건(폴더 {}건)", download.len(), download.iter().filter(|e| e.is_dir).count());
        assert!(list(adb, serial, "/sdcard/").await?.iter().any(|e| e.name == "Download" && e.is_dir));
        assert!(list(adb, serial, "/sdcard/Download/없는 폴더").await.is_err());

        mkdir(adb, serial, "/sdcard/Download", ".miru_test_tmp").await?;
        let p1 = mkdir(adb, serial, base, "한글 폴더 it's  $(id)").await?;
        assert!(mkdir(adb, serial, base, "한글 폴더 it's  $(id)").await.unwrap_err().contains("이미"));
        let listed = list(adb, serial, base).await?;
        assert_eq!(listed.len(), 1);
        assert_eq!((listed[0].name.as_str(), listed[0].is_dir), ("한글 폴더 it's  $(id)", true));
        let p2 = rename(adb, serial, &p1, "이름 변경됨 `x`").await?;
        assert_eq!(list(adb, serial, base).await?[0].path, p2);

        // 업로드(한글 · 공백 · 작은따옴표 파일 이름) → 같은 이름 재업로드는 건너뜀
        let file = local.join("업로드 테스트 it's.txt");
        std::fs::write(&file, "미루 시험 파일\n").unwrap();
        let jobs = TransferJobs::default();
        let (tx, mut rx) = sink();
        jobs.start_upload(tx.clone(), adb.to_path_buf(), serial.into(), &[file.to_string_lossy().to_string()], &p2)?;
        let (done, seen) = wait_done(&mut rx).await;
        assert_eq!((done.error.clone(), done.percent, done.cancelled), (None, 100, false), "{done:?}");
        assert_eq!(seen[0].current_file.as_deref(), Some("업로드 테스트 it's.txt"));
        let uploaded = list(adb, serial, &p2).await?;
        assert_eq!((uploaded[0].name.as_str(), uploaded[0].size), ("업로드 테스트 it's.txt", "미루 시험 파일\n".len() as u64));
        jobs.start_upload(tx.clone(), adb.to_path_buf(), serial.into(), &[file.to_string_lossy().to_string()], &p2)?;
        assert!(wait_done(&mut rx).await.0.error.unwrap_or_default().contains("같은 이름"));

        // 다운로드 → 같은 이름은 `(1)`로 받기
        let out = local.join("받기");
        std::fs::create_dir_all(&out).unwrap();
        let remote = uploaded[0].path.clone();
        for expect in ["업로드 테스트 it's.txt", "업로드 테스트 it's (1).txt"] {
            jobs.start_download(tx.clone(), adb.to_path_buf(), serial.into(), &[remote.clone()], &out.to_string_lossy())?;
            let (done, _) = wait_done(&mut rx).await;
            assert_eq!(done.error, None);
            assert_eq!(std::fs::read_to_string(out.join(expect)).unwrap(), "미루 시험 파일\n");
        }

        // 취소: 큰 파일 업로드 시작 직후 취소 → 취소 이벤트 · 폰 부분 파일 삭제
        let big = local.join("big.bin");
        std::fs::write(&big, vec![0u8; 64 * 1024 * 1024]).unwrap();
        let job = jobs.start_upload(tx.clone(), adb.to_path_buf(), serial.into(), &[big.to_string_lossy().to_string()], base)?;
        // 파일 시작 이벤트 후 push가 실행될 시간(약 0.3초)을 두고 취소한다.
        let started = tokio::time::timeout(Duration::from_secs(10), rx.recv()).await.expect("시작 이벤트").unwrap();
        assert!(!started.done);
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(jobs.cancel(&job), "취소 전에 업로드가 끝남");
        let (done, _) = wait_done(&mut rx).await;
        assert!(done.cancelled, "{done:?}");
        assert!(!jobs.cancel(&job), "끝난 작업은 취소 대상 아님");
        assert!(!exists(adb, serial, &join(base, "big.bin")).await?, "취소 후 부분 업로드 파일 잔존");

        assert!(delete(adb, serial, &["/sdcard".into()]).await.is_err());
        Ok(())
    }

    #[test]
    #[ignore = "실기기 필요: MIRU_TEST_SERIAL=<시리얼> cargo test real_device -- --ignored --nocapture"]
    fn real_device_files_roundtrip_leaves_no_trace() {
        let serial = std::env::var("MIRU_TEST_SERIAL").expect("MIRU_TEST_SERIAL");
        let adb = bundled_adb();
        let base = "/sdcard/Download/.miru_test_tmp";
        let local = std::env::temp_dir().join(format!("miru-real-{}", std::process::id()));
        std::fs::create_dir_all(&local).unwrap();
        tauri::async_runtime::block_on(async {
            assert!(!exists(&adb, &serial, base).await.unwrap(), "시험 폴더가 이미 있어 중단(기존 파일 보호)");
            // 시나리오 안의 assert 실패(패닉)에도 정리 단계가 실행되도록 별도 태스크로 돌린다.
            let result = tauri::async_runtime::spawn(scenario(adb.clone(), serial.clone(), base, local.clone()))
                .await
                .map_err(|e| format!("시나리오 패닉: {e}"))
                .and_then(|r| r);
            let cleanup = delete(&adb, &serial, &[base.to_string()]).await;
            let gone = !exists(&adb, &serial, base).await.unwrap();
            let _ = std::fs::remove_dir_all(&local);
            result.unwrap();
            cleanup.unwrap();
            assert!(gone, "시험 폴더 잔존");
            println!("시험 폴더 삭제 확인: {base} 없음");
        });
    }

}
