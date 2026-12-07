//! @file adb/thumbnail.rs
//! @brief 파일 탐색기 이미지 썸네일 · 확대 미리보기: 지원 확장자 판정 · `adb exec-out cat` 원본 읽기(20 MiB 상한) ·
//! 디코딩(EXIF 방향 반영) · 축소 · JPEG/PNG data URL · LRU 캐시 · 동시 실행 제한

use super::files::{ROOT, normalize_remote_path, shell_quote};
use crate::proc::hidden_command;
use base64::Engine;
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Limits};
use std::collections::HashMap;
use std::io::Cursor;
use std::path::Path;
use std::sync::Mutex;
use std::time::Duration;
use tokio::io::AsyncReadExt;
use tokio::sync::Semaphore;

/// 원본 크기 상한. 넘으면 내려받지 않고 `None`.
pub const MAX_SOURCE_BYTES: u64 = 20 * 1024 * 1024;
/// 목록 썸네일 긴 변(px).
pub const LIST_PX: u32 = 96;
/// 확대 미리보기 긴 변(px).
pub const PREVIEW_PX: u32 = 1280;
const LIST_CACHE_CAP: usize = 200;
/// 미리보기 결과는 수백 KB라 소수만 보관한다.
const PREVIEW_CACHE_CAP: usize = 8;
/// 동시에 원본을 읽고 디코딩하는 요청 수(목록 · 전송 adb 호출 보호).
const MAX_CONCURRENT: usize = 2;
const FETCH_TIMEOUT: Duration = Duration::from_secs(30);
/// 디코더 해상도 상한(2억 화소 사진 16320×12240 포함).
const MAX_DIMENSION: u32 = 20_000;
/// 디코딩 출력 버퍼 상한(512 MiB). `into_decoder` + `from_decoder` 경로는 `Limits::max_alloc`을 적용하지 않으므로
/// `total_bytes`로 직접 검사한다. 108MP RGB8(약 309 MiB)은 통과, 200MP RGB8(약 572 MiB) · 20,000×20,000 RGBA8은 거부.
const MAX_DECODE_BYTES: u64 = 512 * 1024 * 1024;
const JPEG_QUALITY: u8 = 80;

/// 확장자(대소문자 무시)로 디코딩 가능한 형식. HEIC · AVIF · SVG 등은 `None`(화면은 종류 아이콘 유지).
pub fn decodable_format(path: &str) -> Option<ImageFormat> {
    let name = path.rsplit('/').next().unwrap_or(path);
    let (stem, ext) = name.rsplit_once('.')?;
    if stem.is_empty() {
        return None;
    }
    match ext.to_ascii_lowercase().as_str() {
        "jpg" | "jpeg" => Some(ImageFormat::Jpeg),
        "png" => Some(ImageFormat::Png),
        "webp" => Some(ImageFormat::WebP),
        "gif" => Some(ImageFormat::Gif),
        "bmp" => Some(ImageFormat::Bmp),
        _ => None,
    }
}

/// 화면이 보낸 크기를 목록용 · 미리보기용 두 값 중 하나로 맞춘다(그 외 값으로 큰 이미지를 만들지 않게).
pub fn clamp_max_px(requested: Option<u32>) -> u32 {
    match requested {
        Some(px) if px > LIST_PX => PREVIEW_PX,
        _ => LIST_PX,
    }
}

// ---------------------------------------------------------------------------
// LRU 캐시 (단위 테스트 대상)
// ---------------------------------------------------------------------------

/// 작은 용량용 LRU. 접근 순번이 가장 오래된 항목을 내보낸다(제거 시 O(n), 200항목 기준 충분).
pub struct LruCache<K, V> {
    cap: usize,
    tick: u64,
    map: HashMap<K, (u64, V)>,
}

impl<K: std::hash::Hash + Eq + Clone, V: Clone> LruCache<K, V> {
    pub fn new(cap: usize) -> Self {
        Self { cap, tick: 0, map: HashMap::new() }
    }

    pub fn get(&mut self, key: &K) -> Option<V> {
        self.tick += 1;
        let tick = self.tick;
        self.map.get_mut(key).map(|(t, v)| {
            *t = tick;
            v.clone()
        })
    }

    pub fn put(&mut self, key: K, value: V) {
        self.tick += 1;
        if !self.map.contains_key(&key) && self.map.len() >= self.cap {
            if let Some(oldest) = self.map.iter().min_by_key(|(_, (t, _))| *t).map(|(k, _)| k.clone()) {
                self.map.remove(&oldest);
            }
        }
        self.map.insert(key, (self.tick, value));
    }

    #[cfg(test)]
    pub fn len(&self) -> usize {
        self.map.len()
    }
}

/// (시리얼, 정규화 경로, 크기, 수정 시각, 긴 변 px). 파일이 바뀌면 크기 · 수정 시각이 달라져 새로 만든다.
type CacheKey = (String, String, u64, String, u32);

// ---------------------------------------------------------------------------
// 디코딩 · 축소 · 인코딩 (단위 테스트 대상)
// ---------------------------------------------------------------------------

/// 원본 바이트 → 긴 변 `max_px` 이하 data URL. 작은 원본은 확대하지 않는다.
/// 알파가 있으면 PNG(투명 유지), 없으면 JPEG(품질 80). 디코딩 실패는 `None`.
pub fn render_data_url(bytes: &[u8], format: ImageFormat, max_px: u32) -> Option<String> {
    render(bytes, format, max_px).ok()
}

fn render(bytes: &[u8], format: ImageFormat, max_px: u32) -> Result<String, String> {
    render_with_limit(bytes, format, max_px, MAX_DECODE_BYTES)
}

fn render_with_limit(bytes: &[u8], format: ImageFormat, max_px: u32, max_decode_bytes: u64) -> Result<String, String> {
    let mut reader = ImageReader::with_format(Cursor::new(bytes), format);
    let mut limits = Limits::default();
    limits.max_image_width = Some(MAX_DIMENSION);
    limits.max_image_height = Some(MAX_DIMENSION);
    reader.limits(limits);
    let mut decoder = reader.into_decoder().map_err(|e| e.to_string())?;
    if decoder.total_bytes() > max_decode_bytes {
        return Err(format!("디코딩 버퍼 상한 초과({} 바이트)", decoder.total_bytes()));
    }
    let orientation = decoder.orientation().ok();
    let mut img = DynamicImage::from_decoder(decoder).map_err(|e| e.to_string())?;
    if let Some(o) = orientation {
        img.apply_orientation(o);
    }
    if img.width() > max_px || img.height() > max_px {
        img = if max_px <= LIST_PX {
            img.thumbnail(max_px, max_px)
        } else {
            img.resize(max_px, max_px, image::imageops::FilterType::Triangle)
        };
    }
    let mut out = Cursor::new(Vec::new());
    let mime = if img.color().has_alpha() {
        DynamicImage::ImageRgba8(img.to_rgba8()).write_to(&mut out, ImageFormat::Png).map_err(|e| e.to_string())?;
        "image/png"
    } else {
        let rgb = img.to_rgb8();
        image::codecs::jpeg::JpegEncoder::new_with_quality(&mut out, JPEG_QUALITY).encode_image(&rgb).map_err(|e| e.to_string())?;
        "image/jpeg"
    };
    Ok(format!("data:{mime};base64,{}", base64::engine::general_purpose::STANDARD.encode(out.into_inner())))
}

// ---------------------------------------------------------------------------
// 원본 읽기 (`adb exec-out`: pty 없는 원시 스트림, 셸 v2 미사용)
// ---------------------------------------------------------------------------

/// `adb -s <serial> exec-out cat -- '<path>'`. 상한 초과 · 비정상 종료 · 시간 초과는 `None`.
/// 경로는 이미 정규화된 `/sdcard/…` 값이다.
pub async fn fetch_bytes(adb: &Path, serial: &str, path: &str, limit: u64) -> Option<Vec<u8>> {
    let script = format!("cat -- {} 2>/dev/null", shell_quote(path));
    let mut child = hidden_command(adb)
        .args(["-s", serial, "exec-out", &script])
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .kill_on_drop(true)
        .spawn()
        .ok()?;
    let stdout = child.stdout.take()?;
    let read = async {
        let mut buf = Vec::new();
        stdout.take(limit + 1).read_to_end(&mut buf).await.ok()?;
        Some(buf)
    };
    let buf = tokio::time::timeout(FETCH_TIMEOUT, read).await.ok().flatten();
    match buf {
        Some(b) if (b.len() as u64) <= limit && !b.is_empty() => {
            let status = tokio::time::timeout(Duration::from_secs(5), child.wait()).await.ok()?.ok()?;
            status.success().then_some(b)
        }
        _ => {
            let _ = child.kill().await;
            None
        }
    }
}

// ---------------------------------------------------------------------------
// 서비스 (앱 상태)
// ---------------------------------------------------------------------------

pub struct ThumbnailService {
    list_cache: Mutex<LruCache<CacheKey, String>>,
    preview_cache: Mutex<LruCache<CacheKey, String>>,
    permits: Semaphore,
}

impl Default for ThumbnailService {
    fn default() -> Self {
        Self {
            list_cache: Mutex::new(LruCache::new(LIST_CACHE_CAP)),
            preview_cache: Mutex::new(LruCache::new(PREVIEW_CACHE_CAP)),
            permits: Semaphore::new(MAX_CONCURRENT),
        }
    }
}

impl ThumbnailService {
    fn cache(&self, max_px: u32) -> &Mutex<LruCache<CacheKey, String>> {
        if max_px <= LIST_PX { &self.list_cache } else { &self.preview_cache }
    }

    /// 경로 검증 실패만 `Err`. 미지원 확장자 · 상한 초과 · 읽기 · 디코딩 실패는 `Ok(None)`(화면은 아이콘 유지).
    pub async fn get(
        &self,
        adb: &Path,
        serial: &str,
        path: &str,
        size: Option<u64>,
        modified_at: Option<String>,
        max_px: Option<u32>,
    ) -> Result<Option<String>, String> {
        let path = normalize_remote_path(path)?;
        if path == ROOT {
            return Ok(None);
        }
        let Some(format) = decodable_format(&path) else { return Ok(None) };
        if size.is_some_and(|s| s > MAX_SOURCE_BYTES) {
            return Ok(None);
        }
        let max_px = clamp_max_px(max_px);
        let key: CacheKey = (serial.to_string(), path.clone(), size.unwrap_or(0), modified_at.unwrap_or_default(), max_px);
        if let Some(hit) = self.cache(max_px).lock().unwrap().get(&key) {
            return Ok(Some(hit));
        }
        let Ok(_permit) = self.permits.acquire().await else { return Ok(None) };
        // 대기 중 같은 요청이 먼저 끝났을 수 있다.
        if let Some(hit) = self.cache(max_px).lock().unwrap().get(&key) {
            return Ok(Some(hit));
        }
        let Some(bytes) = fetch_bytes(adb, serial, &path, MAX_SOURCE_BYTES).await else { return Ok(None) };
        let rendered = tauri::async_runtime::spawn_blocking(move || render_data_url(&bytes, format, max_px)).await.ok().flatten();
        if let Some(url) = &rendered {
            self.cache(max_px).lock().unwrap().put(key, url.clone());
        }
        Ok(rendered)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgb, RgbImage, Rgba, RgbaImage};

    #[test]
    fn decodable_extensions_case_insensitive() {
        for (p, f) in [
            ("/sdcard/a.jpg", ImageFormat::Jpeg),
            ("/sdcard/A.JPEG", ImageFormat::Jpeg),
            ("/sdcard/x/b.Png", ImageFormat::Png),
            ("/sdcard/c.webp", ImageFormat::WebP),
            ("/sdcard/d.GIF", ImageFormat::Gif),
            ("/sdcard/사진 1.bmp", ImageFormat::Bmp),
            ("/sdcard/a.b.jpg", ImageFormat::Jpeg),
        ] {
            assert_eq!(decodable_format(p), Some(f), "{p}");
        }
        for p in ["/sdcard/a.heic", "/sdcard/a.HEIF", "/sdcard/a.avif", "/sdcard/a.svg", "/sdcard/a.mp4", "/sdcard/jpg", "/sdcard/.png", "/sdcard/a."] {
            assert_eq!(decodable_format(p), None, "{p}");
        }
    }

    #[test]
    fn max_px_only_two_values() {
        assert_eq!(clamp_max_px(None), LIST_PX);
        assert_eq!(clamp_max_px(Some(0)), LIST_PX);
        assert_eq!(clamp_max_px(Some(96)), LIST_PX);
        assert_eq!(clamp_max_px(Some(97)), PREVIEW_PX);
        assert_eq!(clamp_max_px(Some(100_000)), PREVIEW_PX);
    }

    #[test]
    fn lru_evicts_least_recently_used() {
        let mut c = LruCache::new(3);
        c.put("a", 1);
        c.put("b", 2);
        c.put("c", 3);
        assert_eq!(c.get(&"a"), Some(1)); // a 최근 사용
        c.put("d", 4); // b 제거
        assert_eq!(c.get(&"b"), None);
        assert_eq!((c.get(&"a"), c.get(&"c"), c.get(&"d")), (Some(1), Some(3), Some(4)));
        c.put("c", 30); // 기존 키 갱신은 제거 없음
        assert_eq!(c.len(), 3);
        assert_eq!(c.get(&"c"), Some(30));
        let mut big = LruCache::new(LIST_CACHE_CAP);
        (0..LIST_CACHE_CAP + 50).for_each(|i| big.put(i, i));
        assert_eq!(big.len(), LIST_CACHE_CAP);
        assert_eq!(big.get(&0), None);
        assert_eq!(big.get(&(LIST_CACHE_CAP + 49)), Some(LIST_CACHE_CAP + 49));
    }

    fn decode_url(url: &str) -> (String, DynamicImage) {
        let (head, b64) = url.split_once(";base64,").unwrap();
        let bytes = base64::engine::general_purpose::STANDARD.decode(b64).unwrap();
        (head.trim_start_matches("data:").to_string(), image::load_from_memory(&bytes).unwrap())
    }

    fn encode(img: DynamicImage, format: ImageFormat) -> Vec<u8> {
        let mut out = Cursor::new(Vec::new());
        img.write_to(&mut out, format).unwrap();
        out.into_inner()
    }

    #[test]
    fn jpeg_and_png_bytes_resize_keeping_aspect() {
        let photo = DynamicImage::ImageRgb8(RgbImage::from_fn(400, 200, |x, _| Rgb([(x % 256) as u8, 80, 160])));
        let jpg = encode(photo.clone(), ImageFormat::Jpeg);
        let (mime, out) = decode_url(&render_data_url(&jpg, ImageFormat::Jpeg, LIST_PX).unwrap());
        assert_eq!((mime.as_str(), out.width(), out.height()), ("image/jpeg", 96, 48));

        let png = encode(photo, ImageFormat::Png);
        let (mime, out) = decode_url(&render_data_url(&png, ImageFormat::Png, PREVIEW_PX).unwrap());
        // 1280보다 작은 원본은 확대하지 않음
        assert_eq!((mime.as_str(), out.width(), out.height()), ("image/jpeg", 400, 200));

        let tall = encode(DynamicImage::ImageRgb8(RgbImage::new(150, 3000)), ImageFormat::Png);
        let (_, out) = decode_url(&render_data_url(&tall, ImageFormat::Png, PREVIEW_PX).unwrap());
        assert_eq!((out.width(), out.height()), (64, 1280));
    }

    #[test]
    fn rgba_png_keeps_transparency() {
        let rgba = DynamicImage::ImageRgba8(RgbaImage::from_fn(300, 300, |x, _| Rgba([255, 0, 0, if x < 150 { 0 } else { 255 }])));
        let png = encode(rgba, ImageFormat::Png);
        let (mime, out) = decode_url(&render_data_url(&png, ImageFormat::Png, LIST_PX).unwrap());
        assert_eq!((mime.as_str(), out.width(), out.height()), ("image/png", 96, 96));
        assert_eq!(out.to_rgba8().get_pixel(0, 0)[3], 0);
        assert_eq!(out.to_rgba8().get_pixel(95, 0)[3], 255);
        // 16비트 PNG도 실패 없이 처리
        let deep = DynamicImage::ImageRgb16(image::ImageBuffer::from_pixel(200, 100, Rgb([60000u16, 0, 0])));
        let (mime, out) = decode_url(&render_data_url(&encode(deep, ImageFormat::Png), ImageFormat::Png, LIST_PX).unwrap());
        assert_eq!((mime.as_str(), out.width()), ("image/jpeg", 96));
    }

    #[test]
    fn decode_buffer_over_limit_is_rejected() {
        let png = encode(DynamicImage::ImageRgb8(RgbImage::new(100, 100)), ImageFormat::Png);
        // 100×100 RGB8 = 30,000 바이트
        assert!(render_with_limit(&png, ImageFormat::Png, LIST_PX, 29_999).is_err());
        assert!(render_with_limit(&png, ImageFormat::Png, LIST_PX, 30_000).is_ok());
        assert!(render_data_url(&png, ImageFormat::Png, LIST_PX).is_some());
    }

    #[test]
    fn broken_or_mismatched_bytes_return_none() {
        assert_eq!(render_data_url(b"", ImageFormat::Jpeg, LIST_PX), None);
        assert_eq!(render_data_url(b"not an image at all", ImageFormat::Png, LIST_PX), None);
        let png = encode(DynamicImage::ImageRgb8(RgbImage::new(10, 10)), ImageFormat::Png);
        assert_eq!(render_data_url(&png[..png.len() / 2], ImageFormat::Png, LIST_PX), None);
        assert_eq!(render_data_url(&png, ImageFormat::Jpeg, LIST_PX), None);
    }

    #[test]
    fn service_rejects_bad_paths_and_skips_unsupported_or_oversize() {
        let svc = ThumbnailService::default();
        let adb = Path::new("Z:\\no-adb.exe"); // 호출되면 None
        tauri::async_runtime::block_on(async {
            assert!(svc.get(adb, "s", "/data/a.jpg", None, None, None).await.is_err());
            assert!(svc.get(adb, "s", "/sdcard/../a.jpg", None, None, None).await.is_err());
            assert_eq!(svc.get(adb, "s", "/sdcard/a.heic", Some(10), None, None).await, Ok(None));
            assert_eq!(svc.get(adb, "s", "/sdcard/a.jpg", Some(MAX_SOURCE_BYTES + 1), None, None).await, Ok(None));
            assert_eq!(svc.get(adb, "s", "/sdcard/a.jpg", Some(10), None, None).await, Ok(None));
            // 캐시 적중은 adb 없이 반환
            let key: CacheKey = ("s".into(), "/sdcard/a.jpg".into(), 10, "2026-12-07 10:00".into(), LIST_PX);
            svc.list_cache.lock().unwrap().put(key, "data:image/jpeg;base64,AA==".into());
            assert_eq!(
                svc.get(adb, "s", "/sdcard//a.jpg", Some(10), Some("2026-12-07 10:00".into()), Some(96)).await,
                Ok(Some("data:image/jpeg;base64,AA==".into()))
            );
            // 수정 시각이 다르면 캐시 미적중
            assert_eq!(svc.get(adb, "s", "/sdcard/a.jpg", Some(10), Some("2026-12-08 10:00".into()), None).await, Ok(None));
        });
    }

    // ---- 실기기 (읽기 전용 · PC 임시 파일은 시험 끝에 삭제) ----

    #[test]
    #[ignore = "실기기 필요: MIRU_TEST_SERIAL=<시리얼> cargo test real_device_thumbnail -- --ignored --nocapture"]
    fn real_device_thumbnail_bytes_match_pull() {
        let serial = std::env::var("MIRU_TEST_SERIAL").expect("MIRU_TEST_SERIAL");
        let adb = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("resources/bin/adb.exe");
        let local = std::env::temp_dir().join(format!("miru-thumb-{}", std::process::id()));
        std::fs::create_dir_all(&local).unwrap();
        let result = std::panic::catch_unwind(|| {
            tauri::async_runtime::block_on(async {
                // /sdcard/Pictures 최상위 + 하위 1단계에서 디코딩 가능 이미지 최대 2건(파일명은 출력하지 않음)
                let mut candidates = Vec::new();
                let top = super::super::files::list(&adb, &serial, "/sdcard/Pictures").await.unwrap();
                for e in &top {
                    if e.is_dir {
                        if let Ok(sub) = super::super::files::list(&adb, &serial, &e.path).await {
                            candidates.extend(sub);
                        }
                    } else {
                        candidates.push(e.clone());
                    }
                }
                let images: Vec<_> = candidates
                    .into_iter()
                    .filter(|e| !e.is_dir && e.size > 0 && e.size <= MAX_SOURCE_BYTES && decodable_format(&e.path).is_some())
                    .collect();
                // 형식별 최대 3건 후보(아주 작은 자리표시 파일 제외) · 형식마다 첫 성공에서 멈춤
                let pick = |f: ImageFormat, min: u64| images.iter().filter(move |e| decodable_format(&e.path) == Some(f) && e.size >= min).take(3);
                let picked: Vec<_> = pick(ImageFormat::Jpeg, 64 * 1024).chain(pick(ImageFormat::Png, 4 * 1024)).collect();
                assert!(!picked.is_empty(), "/sdcard/Pictures에 시험할 이미지 없음");
                println!("디코딩 대상 확장자 {}건 · 후보 {}건", images.len(), picked.len());
                let mut done_formats = Vec::new();
                let mut decode_failures = 0;
                let svc = ThumbnailService::default();
                for (i, e) in picked.iter().enumerate() {
                    let format = decodable_format(&e.path).unwrap();
                    if done_formats.contains(&format) {
                        continue;
                    }
                    let t0 = std::time::Instant::now();
                    let raw = fetch_bytes(&adb, &serial, &e.path, MAX_SOURCE_BYTES).await.expect("exec-out 읽기 실패");
                    let fetch_ms = t0.elapsed().as_millis();
                    let pulled = local.join(format!("p{i}"));
                    let st = hidden_command(&adb)
                        .args(["-s", &serial, "pull", &e.path, &pulled.to_string_lossy()])
                        .output()
                        .await
                        .unwrap();
                    assert!(st.status.success(), "adb pull 실패");
                    let reference = std::fs::read(&pulled).unwrap();
                    assert_eq!(raw.len() as u64, e.size, "exec-out 길이 ≠ ls 크기");
                    assert!(raw == reference, "exec-out 바이트 ≠ adb pull 바이트");
                    if let Err(err) = render(&raw, format, LIST_PX) {
                        // 바이트는 pull과 같으므로 원본 자체가 해당 형식이 아님(오류 종류만 출력)
                        println!("#{i} {format:?} {}바이트 · pull 일치 · 디코딩 불가({})", raw.len(), err.split(':').next().unwrap_or(""));
                        decode_failures += 1;
                        std::fs::remove_file(&pulled).unwrap();
                        continue;
                    }
                    let t1 = std::time::Instant::now();
                    let url = svc.get(&adb, &serial, &e.path, Some(e.size), Some(e.modified_at.clone()), Some(LIST_PX)).await.unwrap().expect("썸네일 실패");
                    let thumb_ms = t1.elapsed().as_millis();
                    let t2 = std::time::Instant::now();
                    let again = svc.get(&adb, &serial, &e.path, Some(e.size), Some(e.modified_at.clone()), Some(LIST_PX)).await.unwrap().unwrap();
                    let cached_us = t2.elapsed().as_micros();
                    assert_eq!(url, again);
                    let t3 = std::time::Instant::now();
                    let preview = svc.get(&adb, &serial, &e.path, Some(e.size), Some(e.modified_at.clone()), Some(PREVIEW_PX)).await.unwrap().expect("미리보기 실패");
                    let preview_ms = t3.elapsed().as_millis();
                    let (mime, img) = decode_url(&url);
                    let (_, big) = decode_url(&preview);
                    println!(
                        "#{i} {:?} 원본 {}바이트 · exec-out {}ms · pull 일치 · 썸네일 {} {}×{} data URL {}자 {}ms · 캐시 {}µs · 미리보기 {}×{} {}자 {}ms",
                        format, raw.len(), fetch_ms, mime, img.width(), img.height(), url.len(), thumb_ms, cached_us,
                        big.width(), big.height(), preview.len(), preview_ms
                    );
                    assert!(img.width().max(img.height()) <= LIST_PX);
                    assert!(big.width().max(big.height()) <= PREVIEW_PX);
                    std::fs::remove_file(&pulled).unwrap();
                    done_formats.push(format);
                }
                println!("성공 형식 {:?} · 디코딩 불가 원본 {}건", done_formats, decode_failures);
                assert!(!done_formats.is_empty(), "썸네일 성공 0건");
            })
        });
        let _ = std::fs::remove_dir_all(&local);
        assert!(!local.exists(), "PC 임시 폴더 잔존");
        result.unwrap();
    }
}
