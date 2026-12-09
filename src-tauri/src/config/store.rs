//! @file config/store.rs
//! @brief `%APPDATA%\Miru\config.json` 설정 모델 · 검증 · 원자적 읽기/쓰기

use serde::{Deserialize, Serialize};
use std::fs;
use std::io::Write;
use std::path::{Path, PathBuf};

pub const MAX_SIZE_CHOICES: [u32; 3] = [1920, 1600, 1280];
pub const MAX_FPS_CHOICES: [u32; 2] = [60, 120];
pub const BIT_RATE_CHOICES: [&str; 3] = ["8M", "12M", "16M"];
pub const MAX_RECENT_WIRELESS: usize = 5;

/// 최근 연결한 무선 기기. `addr`은 `adb connect`에 쓴 `IP:포트`(연결 후 adb 시리얼과 같음).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RecentWirelessDevice {
    pub addr: String,
    pub model: Option<String>,
    /// 폰 `ro.serialno`. 무선 디버깅 포트(또는 IP) 변경 시 `adb mdns services`에서 같은 기기를 찾는 데 쓴다.
    #[serde(default)]
    pub hardware_serial: Option<String>,
    /// Unix 시각(초).
    pub last_connected_at: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default, rename_all = "camelCase")]
pub struct AppConfig {
    pub turn_screen_off_on_start: bool,
    /// `turn_screen_off_on_start`가 켜져 있을 때만 `--power-off-on-close`로 반영된다.
    pub power_off_on_close: bool,
    pub korean_ime_assist: bool,
    /// scrcpy 창에서 빠져나갈 때 직전 창의 한글 상태 복원(`korean_ime_assist` ON일 때만 의미 있음).
    pub korean_ime_restore: bool,
    /// scrcpy 창이 전경일 때 PC 한/영 키(`VK_HANGUL`)를 폰 언어 전환 키로 바꾼다(`korean_ime_assist` ON일 때만 의미 있음).
    pub korean_hangul_key_remap: bool,
    pub audio_enabled: bool,
    pub always_on_top: bool,
    /// `None`이면 원본 해상도.
    pub max_size: Option<u32>,
    pub max_fps: u32,
    pub video_bit_rate: String,
    /// 최신순 최대 5개. 백엔드만 갱신한다(`save_config`는 이 값을 화면에서 받지 않음).
    pub recent_wireless_devices: Vec<RecentWirelessDevice>,
    /// 메인 창 닫기 시 종료 대신 시스템 트레이로 숨김(미러링 · IME 훅 · 기기 감시 유지).
    pub minimize_to_tray_on_close: bool,
    /// 앱 종료 시 Miru가 띄운 scrcpy 미러링도 함께 종료.
    pub stop_mirrors_on_exit: bool,
}

impl Default for AppConfig {
    fn default() -> Self {
        Self {
            turn_screen_off_on_start: true,
            power_off_on_close: true,
            korean_ime_assist: true,
            korean_ime_restore: true,
            korean_hangul_key_remap: true,
            audio_enabled: true,
            always_on_top: false,
            max_size: None,
            max_fps: 60,
            video_bit_rate: "8M".to_string(),
            recent_wireless_devices: Vec::new(),
            minimize_to_tray_on_close: true,
            stop_mirrors_on_exit: true,
        }
    }
}

/// `host:port`의 host 부분(마지막 `:` 앞).
fn addr_host(addr: &str) -> &str {
    addr.rsplit_once(':').map_or(addr, |(host, _)| host)
}

impl AppConfig {
    /// 화면에서 보낸 설정에 백엔드 전용 값(최근 무선 기기)을 현재 값으로 유지한다.
    /// 화면은 기동 시 읽은 설정 전체를 다시 보내므로 그대로 저장하면 그 사이 추가된 기기가 지워진다.
    pub fn with_backend_fields_from(mut self, current: &AppConfig) -> Self {
        self.recent_wireless_devices = current.recent_wireless_devices.clone();
        self
    }

    /// 맨 앞에 기록하고 최대 5개로 자른다. 같은 `hardware_serial` 또는 같은 IP(host) 항목은 교체한다
    /// (무선 디버깅 연결 포트는 켤 때마다 바뀌므로 한 기기를 하나만 남김).
    /// 새 모델명 · 하드웨어 시리얼을 모르면 이전 항목의 값을 유지한다.
    pub fn record_recent_wireless(
        &mut self,
        addr: &str,
        model: Option<String>,
        hardware_serial: Option<String>,
        now: u64,
    ) {
        let host = addr_host(addr);
        let hw_clean = hardware_serial.filter(|s| !s.is_empty());
        let previous = self
            .recent_wireless_devices
            .iter()
            .find(|d| hw_clean.as_deref().is_some_and(|hw| d.hardware_serial.as_deref() == Some(hw)))
            .or_else(|| self.recent_wireless_devices.iter().find(|d| addr_host(&d.addr) == host));
        let previous_model = previous.and_then(|d| d.model.clone());
        let previous_hw = previous.and_then(|d| d.hardware_serial.clone());
        let final_hw = hw_clean.or(previous_hw);
        self.recent_wireless_devices.retain(|d| {
            !(final_hw.as_deref().is_some_and(|hw| d.hardware_serial.as_deref() == Some(hw)) || addr_host(&d.addr) == host)
        });
        self.recent_wireless_devices.insert(
            0,
            RecentWirelessDevice {
                addr: addr.to_string(),
                model: model.or(previous_model),
                hardware_serial: final_hw,
                last_connected_at: now,
            },
        );
        self.recent_wireless_devices.truncate(MAX_RECENT_WIRELESS);
    }

    /// 지운 항목이 있으면 `true`.
    pub fn remove_recent_wireless(&mut self, addr: &str) -> bool {
        let before = self.recent_wireless_devices.len();
        self.recent_wireless_devices.retain(|d| d.addr != addr);
        self.recent_wireless_devices.len() != before
    }
}

impl AppConfig {
    /// 화면에서 고를 수 있는 값만 허용한다. 저장 경계(`save_config`)와 로드 시 한 번 검사한다.
    pub fn validate(&self) -> Result<(), String> {
        if let Some(size) = self.max_size {
            if !MAX_SIZE_CHOICES.contains(&size) {
                return Err(format!("지원하지 않는 해상도 상한입니다: {size}"));
            }
        }
        if !MAX_FPS_CHOICES.contains(&self.max_fps) {
            return Err(format!("지원하지 않는 최대 FPS입니다: {}", self.max_fps));
        }
        if !BIT_RATE_CHOICES.contains(&self.video_bit_rate.as_str()) {
            return Err(format!(
                "지원하지 않는 비트레이트입니다: {}",
                self.video_bit_rate
            ));
        }
        Ok(())
    }
}

/// `%APPDATA%\Miru\config.json`. APPDATA가 없으면 실행 파일 옆을 쓴다.
pub fn default_config_path() -> PathBuf {
    std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::current_exe()
                .ok()
                .and_then(|exe| exe.parent().map(Path::to_path_buf))
        })
        .unwrap_or_else(|| PathBuf::from("."))
        .join("Miru")
        .join("config.json")
}

pub struct ConfigStore {
    path: PathBuf,
}

impl ConfigStore {
    pub fn new(path: PathBuf) -> Self {
        Self { path }
    }

    #[cfg(test)]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// 파일이 없거나 손상·범위 밖 값이면 기본값을 돌려준다(손상 파일은 `.bak`으로 보존).
    pub fn load(&self) -> AppConfig {
        let Ok(text) = fs::read_to_string(&self.path) else {
            return AppConfig::default();
        };
        match serde_json::from_str::<AppConfig>(&text) {
            Ok(mut config) if config.validate().is_ok() => {
                config.recent_wireless_devices.truncate(MAX_RECENT_WIRELESS);
                config
            }
            _ => {
                let _ = fs::copy(&self.path, self.path.with_extension("json.bak"));
                AppConfig::default()
            }
        }
    }

    /// 임시 파일에 쓰고 flush 후 rename으로 교체한다(Windows `MoveFileExW` 교체).
    pub fn save(&self, config: &AppConfig) -> Result<(), String> {
        config.validate()?;
        if let Some(dir) = self.path.parent() {
            fs::create_dir_all(dir).map_err(|e| format!("설정 폴더 생성 실패: {e}"))?;
        }
        let tmp = self.path.with_extension("json.tmp");
        let json = serde_json::to_string_pretty(config).map_err(|e| e.to_string())?;
        let mut file = fs::File::create(&tmp).map_err(|e| format!("설정 임시 파일 생성 실패: {e}"))?;
        file.write_all(json.as_bytes())
            .and_then(|_| file.sync_all())
            .map_err(|e| format!("설정 쓰기 실패: {e}"))?;
        drop(file);
        fs::rename(&tmp, &self.path).map_err(|e| format!("설정 파일 교체 실패: {e}"))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp_store(name: &str) -> ConfigStore {
        let dir = std::env::temp_dir().join(format!("miru-test-{name}-{}", std::process::id()));
        let _ = fs::remove_dir_all(&dir);
        ConfigStore::new(dir.join("config.json"))
    }

    #[test]
    fn defaults_match_design() {
        let c = AppConfig::default();
        assert!(c.turn_screen_off_on_start);
        assert!(c.power_off_on_close);
        assert!(c.korean_ime_assist);
        assert!(c.korean_ime_restore);
        assert!(c.korean_hangul_key_remap);
        assert!(c.audio_enabled);
        assert!(!c.always_on_top);
        assert_eq!(c.max_size, None);
        assert_eq!(c.max_fps, 60);
        assert_eq!(c.video_bit_rate, "8M");
    }

    #[test]
    fn serializes_camel_case_with_null_max_size() {
        let v: serde_json::Value = serde_json::to_value(AppConfig::default()).unwrap();
        assert_eq!(v["turnScreenOffOnStart"], true);
        assert_eq!(v["powerOffOnClose"], true);
        assert_eq!(v["koreanImeAssist"], true);
        assert_eq!(v["koreanImeRestore"], true);
        assert_eq!(v["koreanHangulKeyRemap"], true);
        assert_eq!(v["audioEnabled"], true);
        assert_eq!(v["alwaysOnTop"], false);
        assert!(v["maxSize"].is_null());
        assert_eq!(v["maxFps"], 60);
        assert_eq!(v["videoBitRate"], "8M");
    }

    #[test]
    fn missing_fields_fall_back_to_defaults() {
        let c: AppConfig = serde_json::from_str(r#"{"alwaysOnTop":true,"maxSize":1280}"#).unwrap();
        assert!(c.always_on_top);
        assert_eq!(c.max_size, Some(1280));
        assert!(c.audio_enabled);
        assert!(c.korean_ime_restore);
        assert!(c.korean_hangul_key_remap);
        assert_eq!(c.max_fps, 60);
    }

    #[test]
    fn hangul_key_remap_roundtrips_when_off() {
        // Phase 2 이전 config.json(필드 없음)은 위 테스트에서 기본값 ON으로 읽힌다.
        let c: AppConfig = serde_json::from_str(r#"{"koreanHangulKeyRemap":false}"#).unwrap();
        assert!(!c.korean_hangul_key_remap);
        assert!(c.korean_ime_assist);
        let v = serde_json::to_value(&c).unwrap();
        assert_eq!(v["koreanHangulKeyRemap"], false);
    }

    #[test]
    fn validate_rejects_out_of_range() {
        let bad_size = AppConfig { max_size: Some(1000), ..AppConfig::default() };
        let bad_fps = AppConfig { max_fps: 30, ..AppConfig::default() };
        let bad_rate = AppConfig { video_bit_rate: "4M".into(), ..AppConfig::default() };
        assert!(bad_size.validate().is_err());
        assert!(bad_fps.validate().is_err());
        assert!(bad_rate.validate().is_err());
        assert!(AppConfig::default().validate().is_ok());
    }

    #[test]
    fn save_then_load_roundtrip() {
        let store = temp_store("roundtrip");
        assert_eq!(store.load(), AppConfig::default());
        let c = AppConfig { audio_enabled: false, max_fps: 120, video_bit_rate: "16M".into(), ..AppConfig::default() };
        store.save(&c).unwrap();
        assert_eq!(store.load(), c);
        assert!(!store.path().with_extension("json.tmp").exists());
        let _ = fs::remove_dir_all(store.path().parent().unwrap());
    }

    #[test]
    fn corrupt_file_loads_defaults_and_keeps_backup() {
        let store = temp_store("corrupt");
        fs::create_dir_all(store.path().parent().unwrap()).unwrap();
        fs::write(store.path(), "{ not json").unwrap();
        assert_eq!(store.load(), AppConfig::default());
        assert!(store.path().with_extension("json.bak").exists());
        let _ = fs::remove_dir_all(store.path().parent().unwrap());
    }

    #[test]
    fn phase2_config_without_recent_list_loads() {
        // Phase 2.5 시점 config.json 전체 필드(최근 무선 기기 필드 없음)
        let old = r#"{"turnScreenOffOnStart":true,"powerOffOnClose":true,"koreanImeAssist":true,
            "koreanImeRestore":true,"koreanHangulKeyRemap":false,"audioEnabled":false,"alwaysOnTop":true,
            "maxSize":null,"maxFps":120,"videoBitRate":"12M"}"#;
        let store = temp_store("phase2-compat");
        fs::create_dir_all(store.path().parent().unwrap()).unwrap();
        fs::write(store.path(), old).unwrap();
        let c = store.load();
        assert!(c.recent_wireless_devices.is_empty());
        assert!(!c.audio_enabled && c.always_on_top && !c.korean_hangul_key_remap);
        assert_eq!(c.max_fps, 120);
        assert!(!store.path().with_extension("json.bak").exists());
        let v = serde_json::to_value(&c).unwrap();
        assert!(v["recentWirelessDevices"].as_array().unwrap().is_empty());
        let _ = fs::remove_dir_all(store.path().parent().unwrap());
    }

    #[test]
    fn recent_wireless_keeps_five_newest_and_dedupes_by_ip_and_hardware_serial() {
        let mut c = AppConfig::default();
        for i in 1..=7u64 {
            c.record_recent_wireless(&format!("192.0.2.{i}:4000{i}"), Some(format!("M{i}")), Some(format!("TESTSERIAL00{i}")), i);
        }
        let addrs: Vec<&str> = c.recent_wireless_devices.iter().map(|d| d.addr.as_str()).collect();
        assert_eq!(addrs, ["192.0.2.7:40007", "192.0.2.6:40006", "192.0.2.5:40005", "192.0.2.4:40004", "192.0.2.3:40003"]);
        // 같은 IP · 다른 포트로 재연결: 맨 앞으로 이동 · 개수 유지 · 모델명/하드웨어 시리얼 모르면 이전 값 유지
        c.record_recent_wireless("192.0.2.4:41999", None, None, 100);
        assert_eq!(c.recent_wireless_devices.len(), 5);
        assert_eq!(c.recent_wireless_devices[0].addr, "192.0.2.4:41999");
        assert_eq!(c.recent_wireless_devices[0].model.as_deref(), Some("M4"));
        assert_eq!(c.recent_wireless_devices[0].hardware_serial.as_deref(), Some("TESTSERIAL004"));
        assert_eq!(c.recent_wireless_devices[0].last_connected_at, 100);
        assert_eq!(c.recent_wireless_devices.iter().filter(|d| d.addr.starts_with("192.0.2.4:")).count(), 1);
        // 같은 hardware_serial이 새 IP와 새 포트로 재연결되면 기존 항목을 교체한다
        c.record_recent_wireless("192.0.2.99:45555", None, Some("TESTSERIAL004".into()), 200);
        assert_eq!(c.recent_wireless_devices.len(), 5);
        assert_eq!(c.recent_wireless_devices[0].addr, "192.0.2.99:45555");
        assert_eq!(c.recent_wireless_devices[0].model.as_deref(), Some("M4"));
        assert!(!c.recent_wireless_devices.iter().any(|d| d.addr == "192.0.2.4:41999"));
        assert!(c.remove_recent_wireless("192.0.2.99:45555"));
        assert!(!c.remove_recent_wireless("192.0.2.99:45555"));
        assert_eq!(c.recent_wireless_devices.len(), 4);
    }

    #[test]
    fn recent_wireless_roundtrip_and_overlong_list_truncated_on_load() {
        let store = temp_store("recent");
        let mut c = AppConfig::default();
        c.record_recent_wireless("192.0.2.2:5555", Some("DemoPhone".into()), Some("TESTSERIAL001".into()), 1_765_000_000);
        store.save(&c).unwrap();
        let v: serde_json::Value = serde_json::from_str(&fs::read_to_string(store.path()).unwrap()).unwrap();
        assert_eq!(v["recentWirelessDevices"][0]["lastConnectedAt"], 1_765_000_000u64);
        assert_eq!(v["recentWirelessDevices"][0]["hardwareSerial"], "TESTSERIAL001");
        assert_eq!(store.load(), c);
        // v0.1.0 형식(hardwareSerial 필드 없음)도 오류 · .bak 없이 하위 호환 로드된다
        let many: Vec<String> = (1..=8)
            .map(|i| format!(r#"{{"addr":"192.0.2.{i}:5555","model":null,"lastConnectedAt":{i}}}"#))
            .collect();
        fs::write(store.path(), format!(r#"{{"recentWirelessDevices":[{}]}}"#, many.join(","))).unwrap();
        let loaded = store.load();
        assert_eq!(loaded.recent_wireless_devices.len(), MAX_RECENT_WIRELESS);
        assert!(loaded.recent_wireless_devices.iter().all(|d| d.hardware_serial.is_none()));
        assert!(!store.path().with_extension("json.bak").exists());
        let _ = fs::remove_dir_all(store.path().parent().unwrap());
    }

    #[test]
    fn ui_save_keeps_backend_recent_list() {
        let mut current = AppConfig::default();
        current.record_recent_wireless("192.0.2.9:37000", None, Some("TESTSERIAL001".into()), 5);
        // 화면은 기동 시 읽은(최근 기기 없는) 설정에 토글만 바꿔 보낸다
        let incoming = AppConfig { always_on_top: true, ..AppConfig::default() };
        let merged = incoming.with_backend_fields_from(&current);
        assert!(merged.always_on_top);
        assert_eq!(merged.recent_wireless_devices, current.recent_wireless_devices);
    }

    #[test]
    fn tray_and_exit_policy_default_on_and_phase3_config_compatible() {
        let c = AppConfig::default();
        assert!(c.minimize_to_tray_on_close && c.stop_mirrors_on_exit);
        let v = serde_json::to_value(&c).unwrap();
        assert_eq!(v["minimizeToTrayOnClose"], true);
        assert_eq!(v["stopMirrorsOnExit"], true);
        // Phase 3 config.json(트레이 · 종료 필드 없음) → 기본값 ON · 다른 값 유지 · .bak 미생성
        let old = r#"{"turnScreenOffOnStart":false,"powerOffOnClose":true,"koreanImeAssist":true,
            "koreanImeRestore":true,"koreanHangulKeyRemap":true,"audioEnabled":true,"alwaysOnTop":false,
            "maxSize":1920,"maxFps":60,"videoBitRate":"8M",
            "recentWirelessDevices":[{"addr":"192.168.0.9:37000","model":"DemoPhone","lastConnectedAt":5}]}"#;
        let store = temp_store("phase3-compat");
        fs::create_dir_all(store.path().parent().unwrap()).unwrap();
        fs::write(store.path(), old).unwrap();
        let loaded = store.load();
        assert!(loaded.minimize_to_tray_on_close && loaded.stop_mirrors_on_exit);
        assert!(!loaded.turn_screen_off_on_start);
        assert_eq!(loaded.max_size, Some(1920));
        assert_eq!(loaded.recent_wireless_devices.len(), 1);
        assert!(!store.path().with_extension("json.bak").exists());
        // OFF 값 저장 · 재로드 유지, 화면 저장 시 백엔드 목록과 함께 보존
        let off = AppConfig { minimize_to_tray_on_close: false, stop_mirrors_on_exit: false, ..loaded.clone() };
        store.save(&off).unwrap();
        assert_eq!(store.load(), off);
        let merged = AppConfig { minimize_to_tray_on_close: false, ..AppConfig::default() }.with_backend_fields_from(&loaded);
        assert!(!merged.minimize_to_tray_on_close && merged.stop_mirrors_on_exit);
        let _ = fs::remove_dir_all(store.path().parent().unwrap());
    }

    #[test]
    fn save_rejects_invalid_config() {
        let store = temp_store("invalid");
        let c = AppConfig { max_fps: 90, ..AppConfig::default() };
        assert!(store.save(&c).is_err());
        assert!(!store.path().exists());
    }
}
