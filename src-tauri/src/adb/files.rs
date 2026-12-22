//! @file adb/files.rs
//! @brief `/sdcard` 파일 탐색: 경로 정규화 · 셸 이스케이프 · `ls` 파서 · 목록 · 새 폴더 · 이름 변경 · 삭제 ·
//! `adb push`/`pull` 전송 작업(파일 크기 기반 실시간 `%` `fs:progress` · 업로드 충돌 정책 · 덮어쓰기 임시 파일 교체 ·
//! 다운로드 임시 이름 · 실패한 폴더의 받은 파일 보존 · 취소 · 앱 종료 정리)

use crate::proc::{hidden_command, kill_pid};
use serde::{Deserialize, Serialize};
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU32, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};
use tokio::io::AsyncReadExt;
use tokio::sync::watch;

pub const ROOT: &str = "/sdcard";
const RC_MARKER: &str = "__MIRU_RC__";
const NODIR_MARKER: &str = "__MIRU_NODIR__";
const EXISTS_MARKER: &str = "__MIRU_EXISTS__";
const DIR_MARKER: &str = "__MIRU_DIR__";
const SHELL_TIMEOUT: Duration = Duration::from_secs(20);
const DELETE_TIMEOUT: Duration = Duration::from_secs(120);
/// 셸 명령 한 번에 넣는 삭제 경로 수(오래된 adb의 셸 명령 길이 제한 대비).
const DELETE_CHUNK: usize = 50;
/// `fs:progress` 이벤트 발행 최소 간격(과도한 이벤트 폭주 방지).
const PROGRESS_THROTTLE: Duration = Duration::from_millis(100);
/// 전송 오류 요약용으로 보관할 최근 비진행 출력 줄 수 상한.
const MAX_TAIL_LINES: usize = 32;
/// 보관 줄 1건의 최대 바이트 수.
const MAX_LINE_BYTES: usize = 512;
/// `\r`/`\n` 없이 이어지는 비정상 스트림에서 한 줄 버퍼의 최대 바이트 수.
const MAX_PENDING_LINE_BYTES: usize = 4096;
/// 업로드 자동 이름 변경 최대 시도 횟수(`이름 (1)` .. `이름 (999)`).
const MAX_RENAME_ATTEMPTS: usize = 999;
/// 다운로드 중 PC 대상 파일 크기 조회 간격(추가 adb 호출 없음).
const DOWNLOAD_POLL: Duration = Duration::from_millis(250);
/// 업로드 중 폰 대상 파일 크기 조회 간격(`adb shell stat` 1회).
const UPLOAD_POLL: Duration = Duration::from_millis(400);
/// 업로드 크기 조회 1회의 시간 제한.
const UPLOAD_POLL_TIMEOUT: Duration = Duration::from_secs(2);
/// 이 크기 이상인 파일만 업로드 중 폰 크기를 조회한다.
const UPLOAD_POLL_MIN_BYTES: u64 = 1024 * 1024;
/// adb 파이프 `[NN%]`가 이 시간 안에 왔으면 폰 크기 조회를 생략한다.
const PIPE_FRESH: Duration = Duration::from_secs(1);
/// 실패한 폴더 다운로드에서 마지막 파일의 폰 크기를 확인하는 시간 제한(연결이 끊긴 경우가 많음).
const PARTIAL_CHECK_TIMEOUT: Duration = Duration::from_secs(3);
/// 앱 종료 시 전송 작업이 스스로 정리되기를 기다리는 상한.
const SHUTDOWN_WAIT: Duration = Duration::from_secs(2);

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

#[cfg(test)]
async fn exists(adb: &Path, serial: &str, path: &str) -> Result<bool, String> {
    Ok(remote_kind(adb, serial, path).await?.is_some())
}

/// 폰 경로 종류(폴더 · 그 외). 없으면 `None`.
async fn remote_kind(adb: &Path, serial: &str, path: &str) -> Result<Option<RemoteKind>, String> {
    let q = shell_quote(path);
    let out = shell(
        adb,
        serial,
        &format!("if [ -d {q} ]; then echo {DIR_MARKER}; elif [ -e {q} ]; then echo {EXISTS_MARKER}; fi"),
        SHELL_TIMEOUT,
    )
    .await?;
    Ok(if out.stdout.contains(DIR_MARKER) {
        Some(RemoteKind::Dir)
    } else if out.stdout.contains(EXISTS_MARKER) {
        Some(RemoteKind::File)
    } else {
        None
    })
}

/// 폰 일반 파일 크기(`stat -L -c %s`). 폴더 · 없음 · 실패는 `None`.
async fn remote_file_size(adb: &Path, serial: &str, path: &str, timeout: Duration) -> Option<u64> {
    let q = shell_quote(path);
    let out = shell(adb, serial, &format!("if [ -f {q} ]; then stat -L -c %s -- {q}; fi"), timeout).await.ok()?;
    out.stdout.lines().map(str::trim).find(|l| !l.is_empty())?.parse().ok()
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

/// 폰 경로 종류.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RemoteKind {
    File,
    Dir,
}

/// 업로드 시 폰 대상 폴더에 같은 이름이 이미 있을 때의 처리 정책.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ConflictPolicy {
    /// 기본값: `이름 (1).확장자` 등 미존재 이름으로 안전 업로드.
    #[default]
    Rename,
    /// 기존 파일 덮어쓰기: 같은 폴더 임시 파일에 받은 뒤 `mv -f`로 교체(취소 · 실패 시 임시 파일만 삭제, 원본 유지).
    /// 폴더 충돌(폰 폴더 · PC 폴더)은 중첩 복사를 막으려고 거부한다.
    Overwrite,
    /// 겹치는 파일 건너뜀.
    Skip,
}

/// `fs:progress` 이벤트 본문. `percent`는 전체 진행률(0..=100), `file_percent`는 현재 파일 진행률(0..=100).
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct TransferProgress {
    pub job_id: String,
    pub kind: TransferKind,
    pub current_file: Option<String>,
    pub file_index: usize,
    pub file_count: usize,
    pub percent: u8,
    pub file_percent: Option<u8>,
    pub done: bool,
    pub cancelled: bool,
    /// 끝났을 때 실패 항목 요약(없으면 `None`). 사용자가 고른 건너뜀은 넣지 않는다.
    pub error: Option<String>,
    /// 끝났을 때 충돌 정책 `skip`으로 건너뛴 항목 수.
    pub skipped_count: usize,
}

/// 다중 파일 전체 진행률: `(완료 파일 수 * 100 + 현재 파일 퍼센트) / 전체 파일 수`.
pub fn overall_percent(file_index: usize, file_percent: u8, total: usize) -> u8 {
    if total == 0 {
        return 100;
    }
    let completed = file_index.min(total);
    let current = if completed < total { usize::from(file_percent.min(100)) } else { 0 };
    let num = completed.saturating_mul(100).saturating_add(current);
    u8::try_from((num / total).min(100)).unwrap_or(100)
}

/// 선두 ANSI CSI 이스케이프 시퀀스(`\x1b[...<문자>`)를 제거한다.
fn strip_leading_ansi(mut s: &str) -> &str {
    while let Some(rest) = s.strip_prefix("\x1b[") {
        let Some(end) = rest.bytes().position(|b| (0x40..=0x7E).contains(&b)) else {
            break;
        };
        s = &rest[end + 1..];
    }
    s
}

fn parse_percent_token(inner: &str) -> Option<u8> {
    let trimmed = inner.trim().trim_start_matches('~').trim();
    let digits = trimmed.strip_suffix('%')?.trim();
    if digits.is_empty() || digits.len() > 3 || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    digits.parse::<u8>().ok().filter(|&p| p <= 100)
}

/// 번들 `adb 37.0.1` `push`/`pull` 진행 줄(줄 머리 `[ 42%] /sdcard/...`, `[100%] ...`)에서 퍼센트(`0..=100`)를 뽑는다.
/// 줄 머리가 `[NN%]`가 아닌 줄(요약 줄 · 오류 줄 · 파일 이름 안의 `(50%)`)은 `None`이라 오류 원문 보관 대상으로 남는다.
pub fn parse_adb_progress_percent(segment: &str) -> Option<u8> {
    let clean = strip_leading_ansi(segment.trim()).trim_start();
    let (inside, _) = clean.strip_prefix('[')?.split_once(']')?;
    parse_percent_token(inside)
}

/// 전송된 크기 비율(`0..=99`). 끝 판정은 adb 종료 코드로 하므로 크기만으로는 100%를 내지 않는다.
pub fn size_percent(current: u64, total: u64) -> Option<u8> {
    if total == 0 {
        return None;
    }
    let pct = u128::from(current.min(total)) * 100 / u128::from(total);
    Some(u8::try_from(pct.min(99)).unwrap_or(99))
}

/// 최근 비진행 출력 줄만 상한 내에서 보관한다(대량 파일 전송 시 메모리 무한 누적 방지).
#[derive(Default)]
struct TailLines {
    lines: VecDeque<String>,
}

impl TailLines {
    fn push(&mut self, raw: &str) {
        let trimmed = strip_leading_ansi(raw.trim()).trim();
        if trimmed.is_empty() || parse_adb_progress_percent(trimmed).is_some() {
            return;
        }
        let capped = if trimmed.len() > MAX_LINE_BYTES {
            let mut end = MAX_LINE_BYTES;
            while !trimmed.is_char_boundary(end) {
                end -= 1;
            }
            &trimmed[..end]
        } else {
            trimmed
        };
        if self.lines.len() >= MAX_TAIL_LINES {
            self.lines.pop_front();
        }
        self.lines.push_back(capped.to_string());
    }

    fn into_text(self) -> String {
        self.lines.into_iter().collect::<Vec<_>>().join("\n")
    }
}

/// 이벤트 발행 조절: 직전 발행 값보다 큰 값만 발행(단조 증가)하고, 최소 간격(`PROGRESS_THROTTLE`) 안에 온 값은
/// 보류했다가 다음 값 또는 `flush`에서 발행한다. `100%`는 즉시 발행.
struct ProgressThrottle {
    last_percent: u8,
    pending: Option<u8>,
    last_emit: Option<Instant>,
    interval: Duration,
}

impl ProgressThrottle {
    fn new(initial: u8, interval: Duration) -> Self {
        Self { last_percent: initial, pending: None, last_emit: None, interval }
    }

    fn ready(&self, pct: u8, now: Instant) -> bool {
        pct == 100 || self.last_emit.is_none_or(|t| now.saturating_duration_since(t) >= self.interval)
    }

    /// 새 값을 받아 지금 발행할 값을 돌려준다.
    fn offer(&mut self, pct: u8, now: Instant) -> Option<u8> {
        let candidate = pct.min(100).max(self.pending.unwrap_or(0));
        if candidate <= self.last_percent {
            return None;
        }
        self.pending = Some(candidate);
        self.flush(now)
    }

    /// 보류 값이 있고 간격이 지났으면 발행할 값을 돌려준다.
    fn flush(&mut self, now: Instant) -> Option<u8> {
        let pct = self.pending?;
        if !self.ready(pct, now) {
            return None;
        }
        self.pending = None;
        self.last_percent = pct;
        self.last_emit = Some(now);
        Some(pct)
    }
}

/// 파이프를 청크 스트림으로 읽으며 `\r`/`\n` 단위로 진행률을 파싱하고, 오류 메시지용 최근 비진행 줄만 남긴다.
async fn drain_pipe<R: tokio::io::AsyncRead + Unpin>(mut pipe: R, on_percent: impl Fn(u8)) -> String {
    let mut tail = TailLines::default();
    let mut pending: Vec<u8> = Vec::new();
    let mut buf = [0u8; 4096];
    let flush = |pending: &mut Vec<u8>, tail: &mut TailLines| {
        if pending.is_empty() {
            return;
        }
        let text = String::from_utf8_lossy(pending);
        if let Some(pct) = parse_adb_progress_percent(&text) {
            on_percent(pct);
        } else {
            tail.push(&text);
        }
        pending.clear();
    };
    loop {
        match pipe.read(&mut buf).await {
            Ok(0) | Err(_) => break,
            Ok(n) => {
                for &b in &buf[..n] {
                    if b == b'\r' || b == b'\n' {
                        flush(&mut pending, &mut tail);
                    } else if pending.len() < MAX_PENDING_LINE_BYTES {
                        pending.push(b);
                    }
                }
            }
        }
    }
    flush(&mut pending, &mut tail);
    tail.into_text()
}

/// `이름`에 `(n)` 접미사를 붙인다(`photo.jpg` → `photo (1).jpg`, `.env` → `.env (1)`).
pub fn numbered_name(name: &str, n: usize) -> String {
    let (stem, ext) = match name.rsplit_once('.') {
        Some((s, e)) if !s.is_empty() => (s, format!(".{e}")),
        _ => (name, String::new()),
    };
    format!("{stem} ({n}){ext}")
}

/// `dir` 안에서 `name`과 겹치지 않는 경로(`이름 (1).확장자` …). PC 파일을 덮어쓰지 않으려고 쓴다.
pub fn unique_local_path(dir: &Path, name: &str, exists: impl Fn(&Path) -> bool) -> PathBuf {
    let first = dir.join(name);
    if !exists(&first) {
        return first;
    }
    (1..)
        .map(|n| dir.join(numbered_name(name, n)))
        .find(|p| !exists(p))
        .expect("무한 반복자")
}

/// 업로드 대상 결정 결과.
/// `remote_path`는 `adb push` 대상, `replace`가 있으면 전송 성공 뒤 `mv -f`로 그 경로(기존 파일)를 교체한다.
/// `created_new`가 `true`이면 `remote_path`는 이번 전송으로 새로 생기는 경로라 취소 시 지워도 된다.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum UploadTarget {
    Transfer {
        remote_path: String,
        display_name: String,
        created_new: bool,
        replace: Option<String>,
    },
    Skip {
        reason: String,
    },
}

pub trait RemoteProbe {
    fn kind(&self, path: &str) -> impl Future<Output = Result<Option<RemoteKind>, String>> + Send;
    fn list_names(&self, dir: &str) -> impl Future<Output = Vec<String>> + Send;
}

struct AdbProbe<'a> {
    adb: &'a Path,
    serial: &'a str,
}

impl RemoteProbe for AdbProbe<'_> {
    async fn kind(&self, path: &str) -> Result<Option<RemoteKind>, String> {
        remote_kind(self.adb, self.serial, path).await
    }

    async fn list_names(&self, dir: &str) -> Vec<String> {
        list(self.adb, self.serial, dir)
            .await
            .map(|entries| entries.into_iter().map(|e| e.name).collect())
            .unwrap_or_default()
    }
}

/// 덮어쓰기 업로드용 임시 파일 이름(같은 폴더 · 숨김 파일).
pub fn upload_temp_name(job_id: &str, index: usize) -> String {
    format!(".miru_upload_{job_id}_{index}.tmp")
}

/// 업로드 충돌 정책에 따라 원격 저장 경로 · 교체 대상 · 신규 생성 여부를 결정한다.
/// 오류 문구에는 파일 이름을 넣지 않는다(호출부가 앞에 붙임).
pub async fn resolve_upload_target<P: RemoteProbe>(
    probe: &P,
    remote_dir: &str,
    name: &str,
    local_is_dir: bool,
    policy: ConflictPolicy,
    temp_name: &str,
) -> Result<UploadTarget, String> {
    let initial = join(remote_dir, name);
    let Some(existing) = probe.kind(&initial).await? else {
        return Ok(UploadTarget::Transfer {
            remote_path: initial,
            display_name: name.to_string(),
            created_new: true,
            replace: None,
        });
    };
    match policy {
        ConflictPolicy::Skip => Ok(UploadTarget::Skip {
            reason: format!("{name}: 폰에 같은 이름이 있어 건너뜀"),
        }),
        ConflictPolicy::Overwrite => match (local_is_dir, existing) {
            (false, RemoteKind::File) => Ok(UploadTarget::Transfer {
                remote_path: join(remote_dir, temp_name),
                display_name: name.to_string(),
                created_new: true,
                replace: Some(initial),
            }),
            (false, RemoteKind::Dir) => Err(
                "폰에 같은 이름의 폴더가 있어 파일로 덮어쓸 수 없습니다. 새 이름으로 저장 또는 건너뛰기를 선택하세요".into(),
            ),
            (true, _) => Err(
                "폴더는 덮어쓸 수 없습니다(기존 폴더 안에 중첩 복사됨). 새 이름으로 저장 또는 건너뛰기를 선택하세요".into(),
            ),
        },
        ConflictPolicy::Rename => {
            let mut existing_lower: HashSet<String> =
                probe.list_names(remote_dir).await.into_iter().map(|n| n.to_lowercase()).collect();
            existing_lower.insert(name.to_lowercase());
            for n in 1..=MAX_RENAME_ATTEMPTS {
                let candidate = numbered_name(name, n);
                if validate_name(&candidate).is_err() {
                    return Err("새 이름이 너무 깁니다(255바이트 이하)".into());
                }
                let lower = candidate.to_lowercase();
                if existing_lower.contains(&lower) {
                    continue;
                }
                let path = join(remote_dir, &candidate);
                if probe.kind(&path).await?.is_none() {
                    return Ok(UploadTarget::Transfer {
                        remote_path: path,
                        display_name: candidate,
                        created_new: true,
                        replace: None,
                    });
                }
                existing_lower.insert(lower);
            }
            Err("겹치지 않는 새 이름을 찾지 못했습니다".into())
        }
    }
}

/// 업로드 취소 시 원격 대상 경로를 정리해도 되는지 판정한다.
/// 기존 경로(`created_new == false`)는 원본 보호를 위해 절대 지우지 않는다. 덮어쓰기는 임시 파일만 신규 경로다.
pub fn should_cleanup_remote_on_cancel(created_new: bool) -> bool {
    created_new
}

/// 업로드 항목 1건의 폰 조작 경계(앱: adb · 시험: 명령 기록).
pub trait UploadOps {
    /// `local`을 `remote`로 보낸다. `index`는 진행 이벤트용 항목 순번.
    fn push(&self, local: &Path, remote: &str, display_name: &str, index: usize) -> impl Future<Output = Step> + Send;
    /// `mv -f -- tmp dest`.
    fn replace(&self, tmp: &str, dest: &str) -> impl Future<Output = Result<(), String>> + Send;
    /// `rm -f`(`recursive`면 `rm -rf`). 실패는 무시한다.
    fn remove(&self, path: &str, recursive: bool) -> impl Future<Output = ()> + Send;
}

/// 업로드 항목 1건: 전송 → (덮어쓰기면) 교체. 취소 · 실패 시 이번에 만든 경로만 지우고 기존 파일은 건드리지 않는다.
pub async fn upload_one<O: UploadOps>(
    ops: &O,
    local: &Path,
    remote_path: &str,
    display_name: &str,
    created_new: bool,
    replace: Option<&str>,
    index: usize,
) -> Step {
    match ops.push(local, remote_path, display_name, index).await {
        Step::Done => match replace {
            None => Step::Done,
            Some(dest) => match ops.replace(remote_path, dest).await {
                Ok(()) => Step::Done,
                Err(e) => {
                    ops.remove(remote_path, false).await;
                    Step::Failed(format!("기존 파일 교체 실패(기존 파일 유지): {e}"))
                }
            },
        },
        Step::Failed(e) => {
            if replace.is_some() {
                ops.remove(remote_path, false).await;
            }
            Step::Failed(e)
        }
        Step::Cancelled => {
            if should_cleanup_remote_on_cancel(created_new) {
                ops.remove(remote_path, replace.is_none()).await;
            }
            Step::Cancelled
        }
    }
}

/// 업로드 묶음 결과.
#[derive(Debug, Default, PartialEq, Eq)]
pub struct UploadOutcome {
    pub failures: Vec<String>,
    pub skipped: usize,
    /// 취소된 항목 순번(취소 없으면 `None`).
    pub cancelled_at: Option<usize>,
}

/// 업로드 묶음 처리(충돌 판정 · 전송 · 교체 · 건너뜀 집계). 앱과 시험이 같은 순서를 쓴다.
pub async fn run_uploads<P: RemoteProbe, O: UploadOps>(
    probe: &P,
    ops: &O,
    items: Vec<(PathBuf, String)>,
    remote_dir: &str,
    policy: ConflictPolicy,
    job_id: &str,
    is_cancelled: impl Fn() -> bool,
) -> UploadOutcome {
    let mut outcome = UploadOutcome::default();
    for (i, (local, name)) in items.into_iter().enumerate() {
        if is_cancelled() {
            outcome.cancelled_at = Some(i);
            return outcome;
        }
        let target = resolve_upload_target(probe, remote_dir, &name, local.is_dir(), policy, &upload_temp_name(job_id, i)).await;
        if is_cancelled() {
            outcome.cancelled_at = Some(i);
            return outcome;
        }
        let (remote_path, display_name, created_new, replace) = match target {
            Ok(UploadTarget::Transfer { remote_path, display_name, created_new, replace }) => {
                (remote_path, display_name, created_new, replace)
            }
            Ok(UploadTarget::Skip { .. }) => {
                outcome.skipped += 1;
                continue;
            }
            Err(e) => {
                outcome.failures.push(format!("{name}: {e}"));
                continue;
            }
        };
        match upload_one(ops, &local, &remote_path, &display_name, created_new, replace.as_deref(), i).await {
            Step::Done => {}
            Step::Failed(e) => outcome.failures.push(format!("{name}: {e}")),
            Step::Cancelled => {
                outcome.cancelled_at = Some(i);
                return outcome;
            }
        }
    }
    outcome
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

/// 다운로드용 임시 이름(저장 폴더와 같은 폴더 · 파일과 폴더 공통).
pub fn download_temp_name(job_id: &str, index: usize) -> String {
    format!(".miru_download_{job_id}_{index}.tmp")
}

/// 안내 문구용 이름(전체 경로는 한 줄 상태 표시에서 잘려 이름만 쓴다).
fn file_label(path: &Path) -> String {
    path.file_name().unwrap_or_default().to_string_lossy().to_string()
}

/// 다운로드 항목 1건 마무리: 완료면 `tmp`를 최종 이름으로 바꾸고, 취소 · 실패면 `tmp`만 지운다
/// (폴더 실패는 `keep_partial_folder`).
/// 최종 이름은 전송 중 생긴 같은 이름의 PC 파일을 덮어쓰지 않도록 이때 정한다(`rename`은 기존 파일을 교체함).
pub fn finish_download(step: Step, tmp: &Path, dir: &Path, name: &str) -> Step {
    if step == Step::Done {
        return match std::fs::rename(tmp, unique_local_path(dir, name, |p| p.exists())) {
            Ok(()) => Step::Done,
            // 다 받은 내용이므로 지우지 않고 위치를 알린다.
            Err(e) => Step::Failed(format!("받은 파일의 이름을 바꾸지 못했습니다(저장 폴더의 '{}'에 남김): {e}", file_label(tmp))),
        };
    }
    let _ = if tmp.is_dir() { std::fs::remove_dir_all(tmp) } else { std::fs::remove_file(tmp) };
    step
}

/// 폴더 안(하위 포함)에서 가장 늦게 쓴 파일(경로순). 수정 시각 해상도가 거친 저장 장치(FAT 2초 등)에서는
/// 여러 파일의 시각이 같을 수 있어 모두 돌려준다. 파일이 없으면 비어 있다.
fn last_written_files(dir: &Path) -> Vec<PathBuf> {
    fn visit(dir: &Path) -> Vec<(std::time::SystemTime, PathBuf)> {
        std::fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .flat_map(|e| match e.metadata() {
                Ok(meta) if meta.is_dir() => visit(&e.path()),
                Ok(meta) => meta.modified().map(|time| (time, e.path())).into_iter().collect(),
                Err(_) => Vec::new(),
            })
            .collect()
    }
    let files = visit(dir);
    let latest = files.iter().map(|(time, _)| *time).max();
    let mut last: Vec<_> = files.into_iter().filter(|(time, _)| Some(*time) == latest).map(|(_, path)| path).collect();
    last.sort();
    last
}

/// 실패한 폴더 다운로드 마무리: 먼저 받은 파일을 `이름 (일부)` 폴더로 남기고 위치를 붙인 오류 문구를 돌려준다.
/// Windows adb는 쓰던 파일을 연 채로 지우려다 실패해 잘린 파일을 남길 수 있다. 마지막에 쓴 파일을 폰의 크기
/// (`remote_size`: 폴더 기준 `/` 구분 상대 경로)와 비교해 작으면 빼고, 비교할 수 없으면 문구로 알린다.
/// 마지막에 쓴 파일이 여럿이면 차례로 비교한다. adb는 한 번에 한 파일만 받으므로 잘린 파일은 많아야 하나다.
pub async fn keep_partial_folder<Fut: Future<Output = Option<u64>>>(
    error: String,
    tmp: &Path,
    dir: &Path,
    name: &str,
    remote_size: impl Fn(String) -> Fut,
) -> String {
    // 잘렸을 수 있는 파일. 온전한 파일로 확인되면 뺀다.
    let mut suspects = last_written_files(tmp);
    let relative = |file: &Path| file.strip_prefix(tmp).unwrap_or(file).to_string_lossy().replace('\\', "/");
    while let Some(file) = suspects.first().cloned() {
        // 폰이 응답하지 않으면 나머지도 묻지 않는다(파일마다 제한 시간까지 기다리게 됨).
        let Some(size) = remote_size(relative(&file)).await else { break };
        if std::fs::metadata(&file).is_ok_and(|m| m.len() >= size) {
            suspects.remove(0);
            continue;
        }
        suspects = if std::fs::remove_file(&file).is_ok() { Vec::new() } else { vec![file] };
        break;
    }
    let caution = match suspects.as_slice() {
        [] => String::new(),
        [file] => format!("(마지막 파일이 잘려 있을 수 있음: {})", relative(file)),
        [file, ..] => format!("(마지막 파일이 잘려 있을 수 있음: {} 등 {}개 중 하나)", relative(file), suspects.len()),
    };
    if last_written_files(tmp).is_empty() {
        let _ = std::fs::remove_dir_all(tmp);
        return error;
    }
    let partial = unique_local_path(dir, &format!("{name} (일부)"), |p| p.exists());
    let kept = if std::fs::rename(tmp, &partial).is_ok() { partial.as_path() } else { tmp };
    format!("먼저 받은 파일은 저장 폴더의 '{}'에 남김{caution} · {error}", file_label(kept))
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
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Step {
    Done,
    Failed(String),
    Cancelled,
}

/// 전송 중 대상 파일 크기로 퍼센트를 산출하는 조회 대상.
enum SizeSource {
    /// PC 대상 파일(다운로드) · 원격 전체 크기.
    Local { path: PathBuf, total: u64 },
    /// 폰 대상 파일(업로드) · PC 원본 크기.
    Remote { path: String, total: u64 },
}

impl TransferJobs {
    /// 진행 중이면 취소 신호를 보내고 `true`. 작업 태스크가 adb를 종료하고 부분 파일을 지운 뒤 최종 이벤트를 보낸다.
    pub fn cancel(&self, job_id: &str) -> bool {
        self.jobs.lock().unwrap().get(job_id).is_some_and(|j| j.cancel.send(true).is_ok())
    }

    /// 진행 중인 전송이 있는지(앱 종료 전 확인용).
    pub fn is_active(&self) -> bool {
        !self.jobs.lock().unwrap().is_empty()
    }

    /// 앱 종료: 취소 신호를 보내고 작업이 adb 종료 · 부분 파일 삭제를 마칠 때까지 `SHUTDOWN_WAIT`까지 기다린다.
    /// 그 안에 끝나지 않은 작업은 adb만 강제 종료한다(임시 파일은 남을 수 있음).
    pub fn shutdown(&self) {
        self.jobs.lock().unwrap().values().for_each(|job| {
            let _ = job.cancel.send(true);
        });
        let deadline = Instant::now() + SHUTDOWN_WAIT;
        while self.is_active() && Instant::now() < deadline {
            std::thread::sleep(Duration::from_millis(10));
        }
        self.jobs.lock().unwrap().drain().for_each(|(_, job)| {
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
        policy: ConflictPolicy,
    ) -> Result<String, String> {
        let remote_dir = normalize_remote_path(remote_dir)?;
        let items = upload_items(local_paths)?;
        self.spawn(sink, TransferKind::Upload, move |job| async move {
            let total = items.len();
            let probe = AdbProbe { adb: &adb, serial: &serial };
            let ops = AdbUploadOps { job: &job, adb: &adb, serial: &serial, total };
            let outcome =
                run_uploads(&probe, &ops, items, &remote_dir, policy, &job.job_id, || *job.cancel.borrow()).await;
            match outcome.cancelled_at {
                Some(i) => job.finish_cancelled(i, total),
                None => job.finish(total, outcome.failures, outcome.skipped),
            }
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
                if *job.cancel.borrow() {
                    return job.finish_cancelled(i, total);
                }
                let name = base_name(&source).to_string();
                job.emit(Some(name.clone()), i, total, Some(0), false, false, None);
                // 중간에 끊겨도 잘린 파일이 최종 이름으로 남지 않게 임시 이름으로 받는다.
                let tmp = local_dir.join(download_temp_name(&job.job_id, i));
                // 일반 파일만 크기를 미리 읽어 전송 중 PC 대상 파일 크기로 퍼센트를 낸다(폴더는 항목 단위).
                let size = remote_file_size(&adb, &serial, &source, SHELL_TIMEOUT)
                    .await
                    .filter(|&n| n > 0)
                    .map(|total| SizeSource::Local { path: tmp.clone(), total });
                let args = ["-s".into(), serial.clone(), "pull".into(), source.clone(), tmp.to_string_lossy().to_string()];
                let step = job.run(&adb, &serial, &args, Some(name.clone()), i, total, size).await;
                let local_name = windows_safe_name(&name);
                // 같은 이름 PC 파일은 덮어쓰지 않고 `이름 (n)`으로 둔다.
                let step = match step {
                    Step::Failed(e) if tmp.is_dir() => {
                        let remote_size = |relative: String| {
                            let path = join(&source, &relative);
                            let (adb, serial) = (&adb, &serial);
                            async move { remote_file_size(adb, serial, &path, PARTIAL_CHECK_TIMEOUT).await }
                        };
                        Step::Failed(keep_partial_folder(e, &tmp, &local_dir, &local_name, remote_size).await)
                    }
                    step => finish_download(step, &tmp, &local_dir, &local_name),
                };
                match step {
                    Step::Done => {}
                    Step::Failed(e) => failures.push(format!("{name}: {e}")),
                    Step::Cancelled => return job.finish_cancelled(i, total),
                }
            }
            job.finish(total, failures, 0);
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

/// 앱의 업로드 폰 조작: `adb push`(진행 이벤트) · `mv -f` · `rm`.
struct AdbUploadOps<'a> {
    job: &'a JobCtx,
    adb: &'a Path,
    serial: &'a str,
    total: usize,
}

impl UploadOps for AdbUploadOps<'_> {
    async fn push(&self, local: &Path, remote: &str, display_name: &str, index: usize) -> Step {
        self.job.emit(Some(display_name.to_string()), index, self.total, Some(0), false, false, None);
        // adb 파이프 `[NN%]`는 콘솔이 아니면 중간 줄이 나오지 않을 수 있어, 큰 파일은 폰 대상 파일 크기도 조회한다.
        let size = std::fs::metadata(local)
            .ok()
            .filter(|m| m.is_file() && m.len() >= UPLOAD_POLL_MIN_BYTES)
            .map(|m| SizeSource::Remote { path: remote.to_string(), total: m.len() });
        let args = [
            "-s".into(),
            self.serial.to_string(),
            "push".into(),
            local.to_string_lossy().to_string(),
            remote.to_string(),
        ];
        self.job.run(self.adb, self.serial, &args, Some(display_name.to_string()), index, self.total, size).await
    }

    async fn replace(&self, tmp: &str, dest: &str) -> Result<(), String> {
        let out = shell(self.adb, self.serial, &format!("mv -f -- {} {}", shell_quote(tmp), shell_quote(dest)), SHELL_TIMEOUT).await?;
        if out.rc == Some(0) { Ok(()) } else { Err(out.error_detail()) }
    }

    async fn remove(&self, path: &str, recursive: bool) {
        let flag = if recursive { "-rf" } else { "-f" };
        let _ = shell(self.adb, self.serial, &format!("rm {flag} -- {}", shell_quote(path)), SHELL_TIMEOUT).await;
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
    #[allow(clippy::too_many_arguments)]
    fn progress(
        &self,
        current_file: Option<String>,
        index: usize,
        total: usize,
        file_percent: Option<u8>,
        done: bool,
        cancelled: bool,
        error: Option<String>,
    ) -> TransferProgress {
        let overall = if done && !cancelled {
            100
        } else {
            overall_percent(index, file_percent.unwrap_or(0), total)
        };
        TransferProgress {
            job_id: self.job_id.clone(),
            kind: self.kind,
            current_file,
            file_index: index,
            file_count: total,
            percent: overall,
            file_percent,
            done,
            cancelled,
            error,
            skipped_count: 0,
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn emit(
        &self,
        current_file: Option<String>,
        index: usize,
        total: usize,
        file_percent: Option<u8>,
        done: bool,
        cancelled: bool,
        error: Option<String>,
    ) {
        (self.sink)(self.progress(current_file, index, total, file_percent, done, cancelled, error));
    }

    fn unregister(&self) {
        self.jobs.lock().unwrap().remove(&self.job_id);
    }

    fn finish(&self, total: usize, failures: Vec<String>, skipped: usize) {
        self.unregister();
        let error = (!failures.is_empty()).then(|| format!("{}건 실패 · {}", failures.len(), failures.join(" / ")));
        (self.sink)(TransferProgress { skipped_count: skipped, ..self.progress(None, total, total, None, true, false, error) });
    }

    fn finish_cancelled(&self, index: usize, total: usize) {
        self.unregister();
        self.emit(None, index, total, None, true, true, None);
    }

    /// adb 1회 실행. stdout · stderr를 비동기 청크 스트림으로 읽어 `[NN%]` 진행 줄을 발행하고,
    /// `size`가 있으면 대상 파일 크기를 주기 조회해 퍼센트를 함께 낸다(큰 값 우선 · 단조 증가).
    /// 취소 신호가 오면 자식을 종료한 뒤 `Cancelled`.
    #[allow(clippy::too_many_arguments)]
    async fn run(
        &self,
        adb: &Path,
        serial: &str,
        args: &[String],
        current_file: Option<String>,
        index: usize,
        total: usize,
        size: Option<SizeSource>,
    ) -> Step {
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
        let throttle = Mutex::new(ProgressThrottle::new(0, PROGRESS_THROTTLE));
        let last_pipe: Mutex<Option<Instant>> = Mutex::new(None);
        let emit_pct = |pct: Option<u8>| {
            if let Some(pct) = pct {
                self.emit(current_file.clone(), index, total, Some(pct), false, false, None);
            }
        };
        let on_percent = |pct: u8| emit_pct(throttle.lock().unwrap().offer(pct, Instant::now()));
        let on_pipe_percent = |pct: u8| {
            *last_pipe.lock().unwrap() = Some(Instant::now());
            on_percent(pct);
        };
        // stdout · stderr를 동시에 비워 한쪽 파이프가 차서 멈추는 일을 막는다.
        let outputs = async {
            let read_opt = |pipe: Option<Box<dyn tokio::io::AsyncRead + Unpin + Send>>| async {
                match pipe {
                    Some(p) => drain_pipe(p, &on_pipe_percent).await,
                    None => String::new(),
                }
            };
            let (out, err) = tokio::join!(
                read_opt(stdout.map(|s| Box::new(s) as Box<dyn tokio::io::AsyncRead + Unpin + Send>)),
                read_opt(stderr.map(|s| Box::new(s) as Box<dyn tokio::io::AsyncRead + Unpin + Send>)),
            );
            format!("{}\n{}", err.trim(), out.trim())
        };
        // 주기 작업: 보류된 스로틀 값 발행 + 대상 파일 크기 조회. 전송 완료와 경합하므로 조회 중이어도 기다리지 않는다.
        let ticker = async {
            let interval = match &size {
                Some(SizeSource::Remote { .. }) => UPLOAD_POLL,
                _ => DOWNLOAD_POLL,
            };
            let mut tick = tokio::time::interval(interval);
            tick.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            loop {
                tick.tick().await;
                emit_pct(throttle.lock().unwrap().flush(Instant::now()));
                let current = match &size {
                    None => None,
                    Some(SizeSource::Local { path, total }) => {
                        std::fs::metadata(path).ok().map(|m| (m.len(), *total))
                    }
                    Some(SizeSource::Remote { path, total }) => {
                        let pipe_fresh = last_pipe.lock().unwrap().is_some_and(|t| t.elapsed() < PIPE_FRESH);
                        if pipe_fresh {
                            None
                        } else {
                            remote_file_size(adb, serial, path, UPLOAD_POLL_TIMEOUT).await.map(|n| (n, *total))
                        }
                    }
                };
                if let Some(pct) = current.and_then(|(cur, total)| size_percent(cur, total)) {
                    on_percent(pct);
                }
            }
        };
        let result = tokio::select! {
            r = async { let text = outputs.await; (child.wait().await, text) } => Some(r),
            _ = cancel.wait_for(|c| *c) => None,
            () = ticker => None,
        };
        if result.is_none() {
            let _ = child.kill().await;
            let _ = child.wait().await;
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
        assert_eq!(overall_percent(0, 0, 4), 0);
        assert_eq!(overall_percent(1, 0, 3), 33);
        assert_eq!(overall_percent(4, 0, 4), 100);
        assert_eq!(overall_percent(0, 0, 0), 100);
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

    #[test]
    fn parses_only_bracket_progress_and_keeps_filename_percent_as_text() {
        assert_eq!(parse_adb_progress_percent("[  0%] /sdcard/Download/a.bin"), Some(0));
        assert_eq!(parse_adb_progress_percent("[ 42%] /sdcard/Download/a [99%].bin"), Some(42));
        assert_eq!(parse_adb_progress_percent("[100%] /sdcard/Download/a.bin"), Some(100));
        assert_eq!(parse_adb_progress_percent("\x1b[K[ 55%] /sdcard/a.bin"), Some(55));
        assert_eq!(parse_adb_progress_percent("[101%] /sdcard/a.bin"), None);
        // 괄호형 퍼센트는 adb 진행 형식이 아니다(파일 이름 `세일 (50%).pdf` 오인 방지).
        assert_eq!(parse_adb_progress_percent("(42%) /sdcard/a.bin"), None);
        assert_eq!(parse_adb_progress_percent("serving: 'a.bin'  (~75%)"), None);
        assert_eq!(parse_adb_progress_percent("/sdcard/Download/세일 (50%).pdf: 1 file pushed, 0 skipped. 3.1 MB/s"), None);
        assert_eq!(parse_adb_progress_percent("adb: error: failed to copy '세일 (50%).pdf': Permission denied"), None);
        assert_eq!(
            parse_adb_progress_percent("/sdcard/a.bin: 1 file pushed, 0 skipped. 42.1 MB/s (1048576 bytes in 0.024s)"),
            None
        );
        assert_eq!(parse_adb_progress_percent(""), None);
    }

    #[tokio::test]
    async fn filename_percent_line_stays_in_error_tail() {
        let payload = "adb: error: failed to copy 'C:\\x\\세일 (50%).pdf' to '/sdcard/세일 (50%).pdf': remote Permission denied\n";
        let seen = Mutex::new(Vec::new());
        let tail = drain_pipe(std::io::Cursor::new(payload.as_bytes().to_vec()), |pct| seen.lock().unwrap().push(pct)).await;
        assert!(seen.lock().unwrap().is_empty());
        assert!(transfer_error(&tail).starts_with("권한"), "{tail}");
    }

    #[test]
    fn size_percent_caps_at_99_and_skips_unknown_total() {
        assert_eq!(size_percent(0, 1000), Some(0));
        assert_eq!(size_percent(500, 1000), Some(50));
        assert_eq!(size_percent(999, 1000), Some(99));
        assert_eq!(size_percent(1000, 1000), Some(99));
        assert_eq!(size_percent(5000, 1000), Some(99));
        assert_eq!(size_percent(10, 0), None);
        assert_eq!(size_percent(u64::MAX / 2, u64::MAX), Some(49));
    }

    #[test]
    fn progress_throttle_is_monotonic_and_keeps_latest_held_value() {
        let t0 = Instant::now();
        let ms = |n| t0 + Duration::from_millis(n);
        let mut throttle = ProgressThrottle::new(0, Duration::from_millis(100));
        assert_eq!(throttle.offer(0, t0), None);
        assert_eq!(throttle.offer(10, ms(5)), Some(10));
        // 간격 안의 값은 보류한다.
        assert_eq!(throttle.offer(20, ms(50)), None);
        assert_eq!(throttle.offer(25, ms(60)), None);
        // 역행 값은 보류 값을 낮추지 않는다.
        assert_eq!(throttle.offer(15, ms(70)), None);
        // 새 입력 없이도 간격이 지나면 보류된 최신 값(25)을 발행한다.
        assert_eq!(throttle.flush(ms(90)), None);
        assert_eq!(throttle.flush(ms(110)), Some(25));
        assert_eq!(throttle.flush(ms(400)), None);
        // 발행 값보다 작거나 같은 값은 무시한다(단조 증가).
        assert_eq!(throttle.offer(25, ms(500)), None);
        assert_eq!(throttle.offer(12, ms(600)), None);
        assert_eq!(throttle.offer(30, ms(700)), Some(30));
        // 100%는 간격 안에서도 즉시 발행한다.
        assert_eq!(throttle.offer(100, ms(710)), Some(100));
        assert_eq!(throttle.offer(100, ms(900)), None);
    }

    #[tokio::test]
    async fn drain_pipe_streams_cr_lf_progress_and_caps_tail_memory() {
        let mut payload = String::new();
        for i in 0..=100u8 {
            payload.push_str(&format!("[{:3}%] /sdcard/big.bin\r", i));
        }
        for i in 0..60 {
            payload.push_str(&format!("noise line {i}\n"));
        }
        payload.push_str("adb: error: No space left on device\n");
        let seen = Mutex::new(Vec::new());
        let tail = drain_pipe(std::io::Cursor::new(payload.into_bytes()), |pct| {
            seen.lock().unwrap().push(pct);
        })
        .await;
        assert_eq!(seen.lock().unwrap().len(), 101);
        assert_eq!(seen.lock().unwrap()[0], 0);
        assert_eq!(seen.lock().unwrap()[100], 100);
        assert!(tail.lines().count() <= MAX_TAIL_LINES);
        assert_eq!(transfer_error(&tail), "저장 공간이 부족합니다");
    }

    /// 경로 → 종류. 대소문자 무시(폰 저장소와 같음).
    struct MockProbe {
        existing: Vec<(String, RemoteKind)>,
    }

    impl MockProbe {
        fn files(paths: &[&str]) -> Self {
            Self { existing: paths.iter().map(|p| (p.to_string(), RemoteKind::File)).collect() }
        }
    }

    impl RemoteProbe for MockProbe {
        async fn kind(&self, path: &str) -> Result<Option<RemoteKind>, String> {
            Ok(self.existing.iter().find(|(e, _)| e.eq_ignore_ascii_case(path)).map(|(_, k)| *k))
        }
        async fn list_names(&self, dir: &str) -> Vec<String> {
            let prefix = format!("{dir}/");
            self.existing
                .iter()
                .filter_map(|(p, _)| p.strip_prefix(&prefix))
                .filter(|rest| !rest.contains('/'))
                .map(str::to_string)
                .collect()
        }
    }

    const TMP: &str = ".miru_upload_JOB_0.tmp";

    #[tokio::test]
    async fn upload_conflict_policies_and_cancel_cleanup_guard() {
        let probe = MockProbe::files(&["/sdcard/Download/photo.jpg", "/sdcard/Download/PHOTO (1).JPG", "/sdcard/Download/.env"]);
        let dir = "/sdcard/Download";
        let resolve = |name: &'static str, policy| resolve_upload_target(&probe, dir, name, false, policy, TMP);
        // 1) 충돌 없음 → 원래 이름 · created_new=true(취소 시 정리)
        assert_eq!(
            resolve("new.txt", ConflictPolicy::Rename).await.unwrap(),
            UploadTarget::Transfer {
                remote_path: "/sdcard/Download/new.txt".into(),
                display_name: "new.txt".into(),
                created_new: true,
                replace: None,
            }
        );
        assert!(should_cleanup_remote_on_cancel(true));

        // 2) Rename(기본): photo.jpg · PHOTO (1).JPG 모두 존재 → photo (2).jpg
        assert_eq!(
            resolve("photo.jpg", ConflictPolicy::Rename).await.unwrap(),
            UploadTarget::Transfer {
                remote_path: "/sdcard/Download/photo (2).jpg".into(),
                display_name: "photo (2).jpg".into(),
                created_new: true,
                replace: None,
            }
        );
        assert_eq!(
            resolve(".env", ConflictPolicy::Rename).await.unwrap(),
            UploadTarget::Transfer {
                remote_path: "/sdcard/Download/.env (1)".into(),
                display_name: ".env (1)".into(),
                created_new: true,
                replace: None,
            }
        );

        // 3) Overwrite: 같은 폴더 임시 파일로 보내고 성공 시 기존 경로로 교체. 기존 경로는 push 대상이 아니다.
        assert_eq!(
            resolve("photo.jpg", ConflictPolicy::Overwrite).await.unwrap(),
            UploadTarget::Transfer {
                remote_path: format!("/sdcard/Download/{TMP}"),
                display_name: "photo.jpg".into(),
                created_new: true,
                replace: Some("/sdcard/Download/photo.jpg".into()),
            }
        );
        assert!(!should_cleanup_remote_on_cancel(false));

        // 4) Overwrite라도 기존 파일이 없으면 원래 경로로 바로 보낸다.
        assert_eq!(
            resolve("absent.jpg", ConflictPolicy::Overwrite).await.unwrap(),
            UploadTarget::Transfer {
                remote_path: "/sdcard/Download/absent.jpg".into(),
                display_name: "absent.jpg".into(),
                created_new: true,
                replace: None,
            }
        );

        // 5) Skip: 기존 파일 건너뜀
        assert!(matches!(
            resolve("photo.jpg", ConflictPolicy::Skip).await.unwrap(),
            UploadTarget::Skip { reason } if reason.contains("같은 이름")
        ));
        assert_eq!(upload_temp_name("AbC123", 4), ".miru_upload_AbC123_4.tmp");
    }

    #[tokio::test]
    async fn overwrite_rejects_folder_file_type_mismatch() {
        let probe = MockProbe {
            existing: vec![("/sdcard/Download/Album".into(), RemoteKind::Dir), ("/sdcard/Download/a.txt".into(), RemoteKind::File)],
        };
        let dir = "/sdcard/Download";
        // 폰 폴더 위에 PC 파일 덮어쓰기 → 거부(폴더 안으로 들어가는 것 방지)
        let err = resolve_upload_target(&probe, dir, "Album", false, ConflictPolicy::Overwrite, TMP).await.unwrap_err();
        assert!(err.contains("폴더가 있어"), "{err}");
        // PC 폴더를 기존 폴더 · 파일 위에 덮어쓰기 → 거부(`Album/Album` 중첩 방지)
        for name in ["Album", "a.txt"] {
            let err = resolve_upload_target(&probe, dir, name, true, ConflictPolicy::Overwrite, TMP).await.unwrap_err();
            assert!(err.contains("폴더는 덮어쓸 수 없습니다"), "{err}");
        }
        // 새 이름 · 건너뛰기는 폴더도 그대로 동작한다.
        assert!(matches!(
            resolve_upload_target(&probe, dir, "Album", true, ConflictPolicy::Rename, TMP).await.unwrap(),
            UploadTarget::Transfer { ref remote_path, replace: None, .. } if remote_path == "/sdcard/Download/Album (1)"
        ));
        assert!(matches!(
            resolve_upload_target(&probe, dir, "Album", true, ConflictPolicy::Skip, TMP).await.unwrap(),
            UploadTarget::Skip { .. }
        ));
    }

    /// 폰 조작을 기록하고 push 결과를 정해 둔 모의 구현.
    struct FakeOps {
        push_result: Step,
        replace_result: Result<(), String>,
        log: Mutex<Vec<String>>,
    }

    impl FakeOps {
        fn new(push_result: Step) -> Self {
            Self { push_result, replace_result: Ok(()), log: Mutex::new(Vec::new()) }
        }
        fn log(&self) -> Vec<String> {
            self.log.lock().unwrap().clone()
        }
    }

    impl UploadOps for FakeOps {
        async fn push(&self, _local: &Path, remote: &str, _display_name: &str, index: usize) -> Step {
            self.log.lock().unwrap().push(format!("push#{index} {remote}"));
            self.push_result.clone()
        }
        async fn replace(&self, tmp: &str, dest: &str) -> Result<(), String> {
            self.log.lock().unwrap().push(format!("mv -f -- {tmp} {dest}"));
            self.replace_result.clone()
        }
        async fn remove(&self, path: &str, recursive: bool) {
            self.log.lock().unwrap().push(format!("rm {} -- {path}", if recursive { "-rf" } else { "-f" }));
        }
    }

    fn local_file(tag: &str) -> PathBuf {
        let path = std::env::temp_dir().join(format!("miru-ut-{}-{tag}.bin", std::process::id()));
        std::fs::write(&path, b"x").unwrap();
        path
    }

    #[tokio::test]
    async fn overwrite_uploads_to_temp_then_mv_and_never_touches_original_on_cancel_or_failure() {
        let probe = MockProbe::files(&["/sdcard/Download/photo.jpg"]);
        let local = local_file("ow");
        let items = || vec![(local.clone(), "photo.jpg".to_string())];
        let tmp = "/sdcard/Download/.miru_upload_JOB_0.tmp";
        let original = "/sdcard/Download/photo.jpg";

        // 성공: 임시 파일로 push → mv -f로 교체
        let ops = FakeOps::new(Step::Done);
        let out = run_uploads(&probe, &ops, items(), "/sdcard/Download", ConflictPolicy::Overwrite, "JOB", || false).await;
        assert_eq!(out, UploadOutcome::default());
        assert_eq!(ops.log(), vec![format!("push#0 {tmp}"), format!("mv -f -- {tmp} {original}")]);

        // 취소: 임시 파일만 rm -f, 원본 경로를 이름으로 쓰는 명령 없음
        let ops = FakeOps::new(Step::Cancelled);
        let out = run_uploads(&probe, &ops, items(), "/sdcard/Download", ConflictPolicy::Overwrite, "JOB", || false).await;
        assert_eq!(out.cancelled_at, Some(0));
        assert_eq!(ops.log(), vec![format!("push#0 {tmp}"), format!("rm -f -- {tmp}")]);
        assert!(ops.log().iter().all(|c| !c.ends_with(original)), "원본 경로 조작 금지: {:?}", ops.log());

        // push 실패: 임시 파일만 정리 · 실패 1건
        let ops = FakeOps::new(Step::Failed("No space left".into()));
        let out = run_uploads(&probe, &ops, items(), "/sdcard/Download", ConflictPolicy::Overwrite, "JOB", || false).await;
        assert_eq!(out.failures.len(), 1);
        assert_eq!(ops.log(), vec![format!("push#0 {tmp}"), format!("rm -f -- {tmp}")]);

        // mv 실패: 임시 파일 정리 · 기존 파일 유지 안내
        let ops = FakeOps { replace_result: Err("Read-only file system".into()), ..FakeOps::new(Step::Done) };
        let out = run_uploads(&probe, &ops, items(), "/sdcard/Download", ConflictPolicy::Overwrite, "JOB", || false).await;
        assert_eq!(out.failures.len(), 1);
        assert!(out.failures[0].contains("기존 파일 유지"), "{:?}", out.failures);
        assert_eq!(
            ops.log(),
            vec![format!("push#0 {tmp}"), format!("mv -f -- {tmp} {original}"), format!("rm -f -- {tmp}")]
        );

        // 새 경로(충돌 없음) 취소는 그 경로를 rm -rf로 정리한다.
        let ops = FakeOps::new(Step::Cancelled);
        let fresh = vec![(local.clone(), "fresh.bin".to_string())];
        run_uploads(&probe, &ops, fresh, "/sdcard/Download", ConflictPolicy::Overwrite, "JOB", || false).await;
        assert_eq!(ops.log(), vec!["push#0 /sdcard/Download/fresh.bin".to_string(), "rm -rf -- /sdcard/Download/fresh.bin".to_string()]);
        std::fs::remove_file(&local).unwrap();
    }

    #[tokio::test]
    async fn skip_is_counted_separately_from_failures() {
        let probe = MockProbe {
            existing: vec![("/sdcard/Download/a.txt".into(), RemoteKind::File), ("/sdcard/Download/Album".into(), RemoteKind::Dir)],
        };
        let (a, b) = (local_file("skip-a"), local_file("skip-b"));
        let items = vec![(a.clone(), "a.txt".to_string()), (b.clone(), "b.txt".to_string())];
        let ops = FakeOps::new(Step::Done);
        let out = run_uploads(&probe, &ops, items, "/sdcard/Download", ConflictPolicy::Skip, "JOB", || false).await;
        assert_eq!(out, UploadOutcome { failures: Vec::new(), skipped: 1, cancelled_at: None });
        assert_eq!(ops.log(), vec!["push#1 /sdcard/Download/b.txt".to_string()]);

        // 덮어쓰기에서 폴더 충돌 거부는 건너뜀이 아니라 실패로 집계한다.
        let items = vec![(a.clone(), "Album".to_string())];
        let ops = FakeOps::new(Step::Done);
        let out = run_uploads(&probe, &ops, items, "/sdcard/Download", ConflictPolicy::Overwrite, "JOB", || false).await;
        assert_eq!((out.failures.len(), out.skipped), (1, 0));
        assert!(out.failures[0].starts_with("Album: 폰에 같은 이름의 폴더"), "{:?}", out.failures);
        assert!(ops.log().is_empty());

        // 완료 이벤트: skippedCount 필드 · 오류 없음
        let (tx, rx) = std::sync::mpsc::channel();
        let ctx = JobCtx {
            sink: Arc::new(move |p| tx.send(p).unwrap()),
            job_id: "JOB".into(),
            kind: TransferKind::Upload,
            cancel: watch::channel(false).1,
            pid: Arc::new(AtomicU32::new(0)),
            jobs: Arc::default(),
        };
        ctx.finish(2, Vec::new(), 1);
        let done = rx.recv().unwrap();
        assert_eq!((done.done, done.error.clone(), done.skipped_count, done.percent), (true, None, 1, 100));
        assert_eq!(serde_json::to_value(&done).unwrap()["skippedCount"], 1);
        std::fs::remove_file(&a).unwrap();
        std::fs::remove_file(&b).unwrap();
    }

    #[tokio::test]
    async fn local_size_poll_reports_intermediate_percent_while_file_grows() {
        // PC 대상 파일이 자라는 동안 크기 조회 값이 0 < pct < 100으로 나오는지(다운로드 진행 산출 경로).
        let path = std::env::temp_dir().join(format!("miru-ut-{}-grow.bin", std::process::id()));
        let total = 4u64 * 1024 * 1024;
        let mut seen = Vec::new();
        {
            use std::io::Write;
            let mut f = std::fs::File::create(&path).unwrap();
            for _ in 0..4 {
                f.write_all(&vec![0u8; 1024 * 1024]).unwrap();
                f.flush().unwrap();
                seen.push(size_percent(std::fs::metadata(&path).unwrap().len(), total).unwrap());
            }
        }
        std::fs::remove_file(&path).unwrap();
        assert_eq!(seen, vec![25, 50, 75, 99]);
    }

    fn download_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("miru-ut-{}-dl-{tag}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn dir_names(dir: &Path) -> Vec<String> {
        let mut names: Vec<String> =
            std::fs::read_dir(dir).unwrap().map(|e| e.unwrap().file_name().to_string_lossy().to_string()).collect();
        names.sort();
        names
    }

    #[test]
    fn download_gets_final_name_only_when_done_and_never_replaces_existing() {
        let dir = download_dir("done");
        let tmp = dir.join(download_temp_name("JOB", 0));
        assert_eq!(tmp.file_name().unwrap(), ".miru_download_JOB_0.tmp");

        // 겹치는 이름 없음 → 원래 이름
        std::fs::write(&tmp, b"new").unwrap();
        assert_eq!(finish_download(Step::Done, &tmp, &dir, "a.bin"), Step::Done);
        assert_eq!(dir_names(&dir), ["a.bin"]);

        // 받는 동안 같은 이름이 생김 → 기존 내용 유지 · `(1)`로 저장
        std::fs::write(&tmp, b"newer").unwrap();
        assert_eq!(finish_download(Step::Done, &tmp, &dir, "a.bin"), Step::Done);
        assert_eq!(dir_names(&dir), ["a (1).bin", "a.bin"]);
        assert_eq!(std::fs::read(dir.join("a.bin")).unwrap(), b"new");
        assert_eq!(std::fs::read(dir.join("a (1).bin")).unwrap(), b"newer");

        // 폴더도 같은 규칙
        std::fs::create_dir(dir.join("Album")).unwrap();
        std::fs::create_dir(&tmp).unwrap();
        std::fs::write(tmp.join("1.jpg"), b"x").unwrap();
        assert_eq!(finish_download(Step::Done, &tmp, &dir, "Album"), Step::Done);
        assert_eq!(dir_names(&dir), ["Album", "Album (1)", "a (1).bin", "a.bin"]);
        assert_eq!(dir_names(&dir.join("Album (1)")), ["1.jpg"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn failed_or_cancelled_download_removes_only_temp() {
        let dir = download_dir("abort");
        let tmp = dir.join(download_temp_name("JOB", 0));
        std::fs::write(dir.join("a.bin"), b"original").unwrap();
        for step in [Step::Cancelled, Step::Failed("device disconnected".into())] {
            std::fs::write(&tmp, b"partial").unwrap();
            assert_eq!(finish_download(step.clone(), &tmp, &dir, "a.bin"), step);
            assert_eq!(dir_names(&dir), ["a.bin"]);

            std::fs::create_dir(&tmp).unwrap();
            std::fs::write(tmp.join("1.jpg"), b"partial").unwrap();
            assert_eq!(finish_download(step.clone(), &tmp, &dir, "a.bin"), step);
            assert_eq!(dir_names(&dir), ["a.bin"]);

            // 임시 파일이 생기기 전에 끝난 경우
            assert_eq!(finish_download(step.clone(), &tmp, &dir, "a.bin"), step);
            assert_eq!(std::fs::read(dir.join("a.bin")).unwrap(), b"original");
        }
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn failed_folder_keeps_received_files_under_partial_name() {
        let dir = download_dir("partial");
        let tmp = dir.join(download_temp_name("JOB", 0));
        let base = std::time::SystemTime::now();
        // `(상대 경로, 내용, 쓴 순서)`로 받다 만 폴더를 만든다.
        let receive = |files: &[(&str, &[u8], u64)]| {
            for (relative, body, order) in files {
                let path = tmp.join(relative);
                std::fs::create_dir_all(path.parent().unwrap()).unwrap();
                let mut file = std::fs::File::create(&path).unwrap();
                std::io::Write::write_all(&mut file, body).unwrap();
                file.set_modified(base + Duration::from_secs(*order)).unwrap();
            }
        };
        let keep = |size: Option<u64>| {
            keep_partial_folder("device disconnected".into(), &tmp, &dir, "Album", move |relative| async move {
                assert_eq!(relative, "sub/2.jpg");
                size
            })
        };
        let files: [(&str, &[u8], u64); 2] = [("z.jpg", b"full", 1), ("sub/2.jpg", b"cut", 2)];

        // 폰 크기보다 작은 마지막 파일은 빼고, 완료본 `Album`은 건드리지 않는다.
        std::fs::create_dir(dir.join("Album")).unwrap();
        receive(&files);
        let text = keep(Some(10)).await;
        let kept = dir.join("Album (일부)");
        assert_eq!(text, "먼저 받은 파일은 저장 폴더의 'Album (일부)'에 남김 · device disconnected");
        assert_eq!(std::fs::read(kept.join("z.jpg")).unwrap(), b"full");
        assert!(!kept.join("sub/2.jpg").exists());

        // 크기가 같으면 남긴다. 이름이 겹치면 번호를 붙이고 기존 폴더는 그대로 둔다.
        receive(&files);
        let text = keep(Some(3)).await;
        assert!(text.contains("'Album (일부) (1)'에 남김 · "), "{text}");
        assert!(dir.join("Album (일부) (1)/sub/2.jpg").exists());
        assert!(!kept.join("sub/2.jpg").exists());

        // 폰이 응답하지 않아 비교할 수 없으면 남기고 파일 이름을 알린다.
        receive(&files);
        let text = keep(None).await;
        assert!(text.contains("'Album (일부) (2)'에 남김(마지막 파일이 잘려 있을 수 있음: sub/2.jpg)"), "{text}");
        assert!(dir.join("Album (일부) (2)/sub/2.jpg").exists());
        assert_eq!(dir_names(&dir), ["Album", "Album (일부)", "Album (일부) (1)", "Album (일부) (2)"]);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    /// 수정 시각 해상도가 거친 저장 장치(FAT 2초 등)에서는 완료본과 잘린 파일의 시각이 같을 수 있다.
    #[tokio::test]
    async fn failed_folder_checks_every_file_tied_for_last_write() {
        let dir = download_dir("partial-tie");
        let tmp = dir.join(download_temp_name("JOB", 0));
        let time = std::time::SystemTime::now();
        let receive = || {
            std::fs::create_dir(&tmp).unwrap();
            for (name, body) in [("a-truncated.bin", "cut"), ("m-complete.bin", "full"), ("z-complete.bin", "full")] {
                std::fs::write(tmp.join(name), body).unwrap();
                std::fs::File::options().write(true).open(tmp.join(name)).unwrap().set_modified(time).unwrap();
            }
        };

        // 이름 순서와 관계없이 잘린 파일만 뺀다.
        receive();
        let text = keep_partial_folder("e".into(), &tmp, &dir, "Album", |_| async { Some(4) }).await;
        assert_eq!(text, "먼저 받은 파일은 저장 폴더의 'Album (일부)'에 남김 · e");
        assert_eq!(dir_names(&dir.join("Album (일부)")), ["m-complete.bin", "z-complete.bin"]);

        // 폰이 응답하지 않으면 한 번만 묻고, 시각이 같은 파일이 여럿임을 알린다.
        receive();
        let asked = std::cell::Cell::new(0);
        let text = keep_partial_folder("e".into(), &tmp, &dir, "Album", |_| {
            asked.set(asked.get() + 1);
            async { None }
        })
        .await;
        assert!(text.contains("(마지막 파일이 잘려 있을 수 있음: a-truncated.bin 등 3개 중 하나)"), "{text}");
        assert_eq!(asked.get(), 1);
        assert_eq!(dir_names(&dir.join("Album (일부) (1)")).len(), 3);
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[tokio::test]
    async fn failed_folder_without_complete_file_leaves_nothing() {
        let dir = download_dir("partial-empty");
        let tmp = dir.join(download_temp_name("JOB", 0));
        // 빈 하위 폴더만 받음
        std::fs::create_dir_all(tmp.join("sub")).unwrap();
        let text = keep_partial_folder("e".into(), &tmp, &dir, "Album", |_| async { unreachable!() }).await;
        assert_eq!((text.as_str(), dir_names(&dir).len()), ("e", 0));
        // 첫 파일이 잘림
        std::fs::create_dir_all(&tmp).unwrap();
        std::fs::write(tmp.join("1.jpg"), b"cut").unwrap();
        let text = keep_partial_folder("e".into(), &tmp, &dir, "Album", |_| async { Some(10) }).await;
        assert_eq!((text.as_str(), dir_names(&dir).len()), ("e", 0));
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn shutdown_waits_for_job_cleanup() {
        let dir = download_dir("shutdown");
        let tmp = dir.join(download_temp_name("JOB", 0));
        std::fs::write(&tmp, b"partial").unwrap();
        let jobs = TransferJobs::default();
        assert!(!jobs.is_active());
        let (path, out) = (tmp.clone(), dir.clone());
        jobs.spawn(Arc::new(|_| {}), TransferKind::Download, move |job| async move {
            let _ = job.cancel.clone().wait_for(|c| *c).await;
            tokio::time::sleep(Duration::from_millis(100)).await;
            finish_download(Step::Cancelled, &path, &out, "a.bin");
            job.finish_cancelled(0, 1);
        })
        .unwrap();
        assert!(jobs.is_active());
        jobs.shutdown();
        assert!(!jobs.is_active());
        assert!(dir_names(&dir).is_empty(), "종료 뒤 임시 파일 잔존");
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn shutdown_gives_up_on_stuck_job() {
        let jobs = TransferJobs::default();
        jobs.spawn(Arc::new(|_| {}), TransferKind::Download, |_job| std::future::pending()).unwrap();
        let started = Instant::now();
        jobs.shutdown();
        assert!(started.elapsed() >= SHUTDOWN_WAIT && started.elapsed() < SHUTDOWN_WAIT * 3);
        assert!(!jobs.is_active());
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
        jobs.start_upload(
            tx.clone(),
            adb.to_path_buf(),
            serial.into(),
            &[file.to_string_lossy().to_string()],
            &p2,
            ConflictPolicy::Skip,
        )?;
        let (done, seen) = wait_done(&mut rx).await;
        assert_eq!((done.error.clone(), done.percent, done.cancelled), (None, 100, false), "{done:?}");
        assert_eq!(seen[0].current_file.as_deref(), Some("업로드 테스트 it's.txt"));
        let uploaded = list(adb, serial, &p2).await?;
        assert_eq!((uploaded[0].name.as_str(), uploaded[0].size), ("업로드 테스트 it's.txt", "미루 시험 파일\n".len() as u64));
        jobs.start_upload(
            tx.clone(),
            adb.to_path_buf(),
            serial.into(),
            &[file.to_string_lossy().to_string()],
            &p2,
            ConflictPolicy::Skip,
        )?;
        let skipped = wait_done(&mut rx).await.0;
        assert_eq!((skipped.error, skipped.skipped_count), (None, 1));

        // 다운로드 → 같은 이름은 `(1)`로 받기
        let out = local.join("받기");
        std::fs::create_dir_all(&out).unwrap();
        let remote = uploaded[0].path.clone();
        for expect in ["업로드 테스트 it's.txt", "업로드 테스트 it's (1).txt"] {
            jobs.start_download(tx.clone(), adb.to_path_buf(), serial.into(), std::slice::from_ref(&remote), &out.to_string_lossy())?;
            let (done, _) = wait_done(&mut rx).await;
            assert_eq!(done.error, None);
            assert_eq!(std::fs::read_to_string(out.join(expect)).unwrap(), "미루 시험 파일\n");
        }

        // 취소: 큰 파일 업로드 시작 직후 취소 → 취소 이벤트 · 폰 부분 파일 삭제
        let big = local.join("big.bin");
        std::fs::write(&big, vec![0u8; 64 * 1024 * 1024]).unwrap();
        let job = jobs.start_upload(
            tx.clone(),
            adb.to_path_buf(),
            serial.into(),
            &[big.to_string_lossy().to_string()],
            base,
            ConflictPolicy::Rename,
        )?;
        // 파일 시작 이벤트 후 push가 실행될 시간(약 0.3초)을 두고 취소한다.
        let started = tokio::time::timeout(Duration::from_secs(10), rx.recv()).await.expect("시작 이벤트").unwrap();
        assert!(!started.done);
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert!(jobs.cancel(&job), "취소 전에 업로드가 끝남");
        let (done, _) = wait_done(&mut rx).await;
        assert!(done.cancelled, "{done:?}");
        assert!(!jobs.cancel(&job), "끝난 작업은 취소 대상 아님");
        assert!(!exists(adb, serial, &join(base, "big.bin")).await?, "취소 후 부분 업로드 파일 잔존");

        // 실시간 %: 큰 파일 업로드 · 다운로드 중 0 < 파일 퍼센트 < 100 이벤트 수신
        let intermediate = |seen: &[TransferProgress]| {
            seen.iter().filter(|p| !p.done && p.file_percent.is_some_and(|f| f > 0 && f < 100)).count()
        };
        jobs.start_upload(tx.clone(), adb.to_path_buf(), serial.into(), &[big.to_string_lossy().to_string()], base, ConflictPolicy::Rename)?;
        let (done, seen) = wait_done(&mut rx).await;
        assert_eq!(done.error, None);
        println!("업로드 중간 % 이벤트 {}건", intermediate(&seen));
        assert!(intermediate(&seen) > 0, "업로드 중간 % 미수신");
        let remote_big = join(base, "big.bin");
        let down = local.join("받기2");
        std::fs::create_dir_all(&down).unwrap();
        jobs.start_download(tx.clone(), adb.to_path_buf(), serial.into(), std::slice::from_ref(&remote_big), &down.to_string_lossy())?;
        let (done, seen) = wait_done(&mut rx).await;
        assert_eq!(done.error, None);
        println!("다운로드 중간 % 이벤트 {}건", intermediate(&seen));
        assert!(intermediate(&seen) > 0, "다운로드 중간 % 미수신");

        // 덮어쓰기 취소: 기존 원본 크기 · 내용(md5) 무손상 · 임시 파일 미잔존
        let md5 = |path: String| async move {
            shell(adb, serial, &format!("md5sum -- {}", shell_quote(&path)), SHELL_TIMEOUT).await.map(|o| o.stdout)
        };
        let before = md5(remote_big.clone()).await?;
        let other = local.join("big.bin.other");
        std::fs::create_dir_all(&other).unwrap();
        let replacement = other.join("big.bin");
        std::fs::write(&replacement, vec![0x5Au8; 64 * 1024 * 1024]).unwrap();
        let job = jobs.start_upload(
            tx.clone(),
            adb.to_path_buf(),
            serial.into(),
            &[replacement.to_string_lossy().to_string()],
            base,
            ConflictPolicy::Overwrite,
        )?;
        let started = tokio::time::timeout(Duration::from_secs(10), rx.recv()).await.expect("시작 이벤트").unwrap();
        assert!(!started.done);
        tokio::time::sleep(Duration::from_millis(600)).await;
        assert!(jobs.cancel(&job), "취소 전에 덮어쓰기가 끝남");
        let (done, _) = wait_done(&mut rx).await;
        assert!(done.cancelled, "{done:?}");
        let after = md5(remote_big.clone()).await?;
        assert_eq!(before, after, "덮어쓰기 취소 후 원본 내용 변경");
        let names: Vec<String> = list(adb, serial, base).await?.into_iter().map(|e| e.name).collect();
        assert!(names.iter().all(|n| !n.starts_with(".miru_upload_")), "임시 파일 잔존: {names:?}");
        let size = list(adb, serial, base).await?.into_iter().find(|e| e.name == "big.bin").map(|e| e.size);
        assert_eq!(size, Some(64 * 1024 * 1024));
        println!("덮어쓰기 취소 후 원본 md5 · 크기 동일, 임시 파일 없음");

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
