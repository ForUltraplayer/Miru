//! @file wireless/mod.rs
//! @brief 무선 연결 모듈 진입점: 수동 입력 경계 검증 · 최근 무선 기기 기록

pub mod qr;

use crate::AppState;
use crate::adb::{ConnectionKind, client};
use crate::config::store::RecentWirelessDevice;
use std::net::Ipv4Addr;
use std::path::Path;
use std::time::{SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter, Manager};

const ADDR_HINT: &str = "IP:포트 형식으로 입력하세요(예: 192.168.0.10:37123)";
pub const RECONNECT_PORT_CHANGED_MSG: &str =
    "무선 디버깅 포트가 바뀌었거나 꺼져 있습니다. 폰에서 무선 디버깅을 확인하거나 새 포트를 수동 입력해 주세요";

/// 마지막 글자 받침 유무에 맞는 조사를 고른다(`을`/`를` · `은`/`는`). 한글이 아니면 받침 없음으로 본다.
fn josa<'a>(word: &str, with_final: &'a str, without_final: &'a str) -> &'a str {
    let has_final = word.chars().last().is_some_and(|c| ('가'..='힣').contains(&c) && (c as u32 - 0xAC00) % 28 != 0);
    if has_final { with_final } else { without_final }
}

fn reject_unsafe_chars(input: &str, what: &str) -> Result<(), String> {
    if input.is_empty() {
        return Err(format!("{what}{} 입력하세요", josa(what, "을", "를")));
    }
    if !input.chars().all(|c| c.is_ascii_graphic()) {
        return Err(format!("{what}에 공백이나 허용되지 않는 문자가 있습니다"));
    }
    if input.starts_with('-') {
        return Err(format!("{what}{} '-'로 시작할 수 없습니다", josa(what, "은", "는")));
    }
    Ok(())
}

fn valid_hostname(host: &str) -> bool {
    host.len() <= 253
        && host.split('.').all(|label| {
            (1..=63).contains(&label.len())
                && label.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
                && !label.starts_with('-')
                && !label.ends_with('-')
        })
}

/// `IPv4:포트` 또는 `호스트명:포트`(포트 1~65535). IPv6 · 공백 · 제어문자 · `-` 시작 값은 거부한다.
pub fn validate_addr(input: &str, what: &str) -> Result<(), String> {
    reject_unsafe_chars(input, what)?;
    let (host, port) = input.split_once(':').ok_or_else(|| format!("{what}: {ADDR_HINT}"))?;
    if host.is_empty() || port.contains(':') {
        return Err(format!("{what}: {ADDR_HINT}"));
    }
    let numeric_host = host.chars().all(|c| c.is_ascii_digit() || c == '.');
    let host_ok = if numeric_host { host.parse::<Ipv4Addr>().is_ok() } else { valid_hostname(host) };
    if !host_ok {
        return Err(format!("{what}의 IP 주소가 올바르지 않습니다: {host}"));
    }
    let port_ok = !port.is_empty()
        && port.len() <= 5
        && port.chars().all(|c| c.is_ascii_digit())
        && port.parse::<u32>().is_ok_and(|p| (1..=65535).contains(&p));
    if !port_ok {
        return Err(format!("{what}의 포트는 1~65535 숫자여야 합니다"));
    }
    Ok(())
}

pub fn validate_pairing_code(code: &str) -> Result<(), String> {
    if code.len() == 6 && code.chars().all(|c| c.is_ascii_digit()) {
        Ok(())
    } else {
        Err("페어링 코드는 숫자 6자리입니다".into())
    }
}

/// `adb disconnect` 대상: 비어 있지 않은 Wi-Fi 시리얼(`IP:포트` · mDNS TLS 이름)만 허용한다.
pub fn validate_wifi_serial(serial: &str) -> Result<(), String> {
    reject_unsafe_chars(serial, "기기 시리얼")?;
    if ConnectionKind::detect(serial, false) != ConnectionKind::Wifi {
        return Err("Wi-Fi로 연결된 기기만 연결 해제할 수 있습니다".into());
    }
    Ok(())
}

/// 최근 무선 기기 목록을 갱신 · 저장하고 `wireless:recent`로 알린다. 저장 실패는 연결 결과에 영향 없음.
pub fn record_recent(app: &AppHandle, addr: &str, model: Option<String>, hardware_serial: Option<String>) {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let state = app.state::<AppState>();
    let list = {
        let mut config = state.config.lock().unwrap();
        let mut next = config.clone();
        next.record_recent_wireless(addr, model, hardware_serial, now);
        if state.store.save(&next).is_ok() {
            *config = next;
        }
        config.recent_wireless_devices.clone()
    };
    emit_recent(app, list);
}

pub fn emit_recent(app: &AppHandle, list: Vec<RecentWirelessDevice>) {
    let _ = app.emit("wireless:recent", list);
}

// ---------------------------------------------------------------------------
// 최근 무선 기기 자동 포트 복구 재연결 (단위 테스트 대상: ReconnectAdb 주입)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ReconnectedDevice {
    pub serial: String,
    pub addr: String,
    pub model: Option<String>,
    pub hardware_serial: Option<String>,
    pub state: String,
}

pub trait ReconnectAdb {
    fn connect(&self, addr: &str) -> impl Future<Output = Result<client::ConnectOutcome, String>> + Send;
    fn disconnect(&self, serial: &str) -> impl Future<Output = ()> + Send;
    /// `(시리얼, 상태)` 목록(`adb devices`).
    fn devices(&self) -> impl Future<Output = Vec<(String, String)>> + Send;
    fn mdns_services(&self) -> impl Future<Output = Vec<client::MdnsService>> + Send;
    fn product_model(&self, serial: &str) -> impl Future<Output = Option<String>> + Send;
    fn hardware_serial(&self, serial: &str) -> impl Future<Output = Option<String>> + Send;
    fn device_state(&self, serial: &str) -> impl Future<Output = Option<String>> + Send;
}

struct BundledReconnectAdb<'a>(&'a Path);

impl ReconnectAdb for BundledReconnectAdb<'_> {
    async fn connect(&self, addr: &str) -> Result<client::ConnectOutcome, String> {
        client::connect_outcome(self.0, addr).await
    }
    async fn disconnect(&self, serial: &str) {
        let _ = client::disconnect(self.0, serial).await;
    }
    async fn devices(&self) -> Vec<(String, String)> {
        client::device_states(self.0).await
    }
    async fn mdns_services(&self) -> Vec<client::MdnsService> {
        client::mdns_services(self.0).await
    }
    async fn product_model(&self, serial: &str) -> Option<String> {
        client::product_model(self.0, serial).await
    }
    async fn hardware_serial(&self, serial: &str) -> Option<String> {
        client::hardware_serial(self.0, serial).await
    }
    async fn device_state(&self, serial: &str) -> Option<String> {
        client::device_state(self.0, serial).await
    }
}

pub const RECONNECT_OTHER_DEVICE_MSG: &str =
    "저장된 기기와 다른 기기가 응답해 연결을 해제했습니다(공유기 IP 재할당 가능성). 폰의 무선 디버깅 화면에서 IP:포트를 확인해 수동 연결해 주세요";

fn sanitize_hw_serial(hw: Option<&str>) -> Option<&str> {
    hw.filter(|s| !s.is_empty() && !s.starts_with('-') && s.chars().all(|c| c.is_ascii_graphic()))
}

fn is_daemon_error(e: &str) -> bool {
    e.contains("adb 서버에 연결하지 못했습니다")
}

fn is_auth_error(e: &str) -> bool {
    e.contains("인증 실패")
}

/// mDNS 자동 연결 시리얼(`adb-<ro.serialno>-<임의>._adb-tls-connect._tcp`)의 하드웨어 시리얼.
fn serialno_from_mdns_serial(serial: &str) -> Option<&str> {
    serial
        .strip_suffix(client::MDNS_CONNECT_TYPE)
        .and_then(|s| s.strip_suffix('.'))
        .and_then(client::serialno_from_instance)
}

async fn finish_reconnect(adb: &impl ReconnectAdb, serial: String, addr: String, hw: Option<String>) -> ReconnectedDevice {
    let model = adb.product_model(&serial).await;
    let state = adb.device_state(&serial).await.unwrap_or_else(|| "connecting".into());
    ReconnectedDevice { serial, addr, model, hardware_serial: hw, state }
}

/// 같은 폰이 이미 온라인(`device`)이면 그 연결을 돌려준다(중복 `adb connect` 방지).
/// 같은 `IP:포트`가 온라인이어도 저장된 하드웨어 시리얼과 다르면 다른 폰이므로 건드리지 않는다.
async fn find_already_online(
    adb: &impl ReconnectAdb,
    addr: &str,
    hw: Option<&str>,
    online: &[String],
) -> Option<ReconnectedDevice> {
    if let Some(want) = hw
        && let Some(serial) = online.iter().find(|s| serialno_from_mdns_serial(s) == Some(want))
    {
        let services = adb.mdns_services().await;
        let found_addr = services.iter().find(|s| s.device_serial() == *serial).map_or(addr.to_string(), |s| s.addr.clone());
        return Some(finish_reconnect(adb, serial.clone(), found_addr, Some(want.to_string())).await);
    }
    if online.iter().any(|s| s == addr) {
        let actual = adb.hardware_serial(addr).await;
        if hw.is_none_or(|want| actual.as_deref().is_none_or(|a| a == want)) {
            let hw = actual.or_else(|| hw.map(str::to_string));
            return Some(finish_reconnect(adb, addr.to_string(), addr.to_string(), hw).await);
        }
    }
    let want = hw?;
    let ip = addr.rsplit_once(':').map(|(ip, _)| ip)?;
    for serial in online.iter().filter(|s| *s != addr && s.rsplit_once(':').is_some_and(|(i, _)| i == ip)) {
        if adb.hardware_serial(serial).await.as_deref() == Some(want) {
            return Some(finish_reconnect(adb, serial.clone(), serial.clone(), Some(want.to_string())).await);
        }
    }
    None
}

enum Attempt {
    Connected(ReconnectedDevice),
    /// `already connected`였지만 `device`가 아니어서 끊은 경로(같은 주소를 mDNS 후보로 다시 허용).
    Stale,
    /// 연결된 기기의 `ro.serialno`가 저장 값과 다름(이번에 만든 연결은 끊음).
    OtherDevice,
    Failed(String),
}

async fn try_connect(adb: &impl ReconnectAdb, addr: &str, hw: Option<&str>, pre_online: &[String]) -> Attempt {
    let outcome = match adb.connect(addr).await {
        Ok(o) => o,
        Err(e) => return Attempt::Failed(e),
    };
    if outcome == client::ConnectOutcome::AlreadyConnected && adb.device_state(addr).await.as_deref() != Some("device") {
        adb.disconnect(addr).await;
        return Attempt::Stale;
    }
    let actual = adb.hardware_serial(addr).await;
    if let (Some(want), Some(found)) = (hw, actual.as_deref())
        && want != found
    {
        if !pre_online.iter().any(|s| s == addr) {
            adb.disconnect(addr).await;
        }
        return Attempt::OtherDevice;
    }
    let hw = actual.or_else(|| hw.map(str::to_string));
    Attempt::Connected(finish_reconnect(adb, addr.to_string(), addr.to_string(), hw).await)
}

/// 최근 무선 기기 재연결.
///
/// 1. 같은 폰이 이미 온라인이면 그대로 돌려준다.
/// 2. 저장된 주소로 `adb connect`(`already connected`는 `get-state` 확인).
/// 3. 실패 시 `adb mdns services`의 IPv4 후보를 순서대로 모두 시도한다.
///
/// 연결된 기기의 `ro.serialno`가 저장 값과 다르면 이번에 만든 연결을 끊고 다음 후보로 넘어간다.
pub async fn reconnect_recent_with(
    adb: &impl ReconnectAdb,
    addr: &str,
    hardware_serial: Option<&str>,
) -> Result<ReconnectedDevice, String> {
    validate_addr(addr, "연결 주소")?;
    let hw = sanitize_hw_serial(hardware_serial);
    let online: Vec<String> =
        adb.devices().await.into_iter().filter(|(_, state)| state == "device").map(|(serial, _)| serial).collect();
    if let Some(found) = find_already_online(adb, addr, hw, &online).await {
        return Ok(found);
    }
    let mut errors: Vec<String> = Vec::new();
    let mut other_device = false;
    let mut exclude = Some(addr);
    match try_connect(adb, addr, hw, &online).await {
        Attempt::Connected(d) => return Ok(d),
        Attempt::Stale => exclude = None,
        Attempt::OtherDevice => other_device = true,
        Attempt::Failed(e) if is_daemon_error(&e) => return Err(e),
        Attempt::Failed(e) => errors.push(e),
    }
    let services = adb.mdns_services().await;
    for candidate in client::find_updated_connect_addrs(addr, hw, &services, exclude) {
        if validate_addr(&candidate, "연결 주소").is_err() {
            continue;
        }
        match try_connect(adb, &candidate, hw, &online).await {
            Attempt::Connected(d) => return Ok(d),
            Attempt::Stale => {}
            Attempt::OtherDevice => other_device = true,
            Attempt::Failed(e) if is_daemon_error(&e) => return Err(e),
            Attempt::Failed(e) => errors.push(e),
        }
    }
    if let Some(auth) = errors.into_iter().find(|e| is_auth_error(e)) {
        Err(auth)
    } else if other_device {
        Err(RECONNECT_OTHER_DEVICE_MSG.into())
    } else {
        Err(RECONNECT_PORT_CHANGED_MSG.into())
    }
}

pub async fn reconnect_recent(
    adb: &Path,
    addr: &str,
    hardware_serial: Option<&str>,
) -> Result<ReconnectedDevice, String> {
    reconnect_recent_with(&BundledReconnectAdb(adb), addr, hardware_serial).await
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn error_particles_follow_final_consonant() {
        assert_eq!(validate_wifi_serial("").unwrap_err(), "기기 시리얼을 입력하세요");
        assert_eq!(validate_wifi_serial("-x").unwrap_err(), "기기 시리얼은 '-'로 시작할 수 없습니다");
        assert_eq!(validate_addr("", "연결 주소").unwrap_err(), "연결 주소를 입력하세요");
        assert_eq!(validate_addr("-1:5", "연결 주소").unwrap_err(), "연결 주소는 '-'로 시작할 수 없습니다");
    }

    #[test]
    fn addr_accepts_ipv4_and_hostname_with_port_bounds() {
        for ok in ["192.168.0.10:37123", "10.0.0.1:1", "10.0.0.1:65535", "pixel-7.local:5555", "phone:40000"] {
            assert!(validate_addr(ok, "연결 주소").is_ok(), "{ok}");
        }
    }

    #[test]
    fn addr_rejects_bad_format_ports_and_injection() {
        let bad = [
            "",
            "192.168.0.10",
            "192.168.0.10:",
            ":5555",
            "192.168.0.10:0",
            "192.168.0.10:65536",
            "192.168.0.10:+555",
            "192.168.0.10:00005555",
            "192.168.0.256:5555",
            "192.168.0:5555",
            "::1:5555",
            "[fe80::1]:5555",
            " 192.168.0.10:5555",
            "192.168.0.10:5555 ",
            "192.168.0.10:5555 --help",
            "192.168.0.10:5555\n",
            "192.168.0.10:5555\u{0}",
            "-s:5555",
            "host_name:5555",
            "-host:5555",
            "host-:5555",
            "한글:5555",
            "a..b:5555",
        ];
        for b in bad {
            assert!(validate_addr(b, "연결 주소").is_err(), "{b:?}");
        }
    }

    #[test]
    fn pairing_code_exactly_six_digits() {
        assert!(validate_pairing_code("012345").is_ok());
        for b in ["", "12345", "1234567", "12345a", " 123456", "123456 ", "12 456", "１２３４５６", "-12345"] {
            assert!(validate_pairing_code(b).is_err(), "{b:?}");
        }
    }

    #[test]
    fn disconnect_only_wifi_serials() {
        assert!(validate_wifi_serial("192.168.0.7:41234").is_ok());
        assert!(validate_wifi_serial("adb-TESTSERIAL001-AbCdEf._adb-tls-connect._tcp").is_ok());
        assert!(validate_wifi_serial("").is_err());
        assert!(validate_wifi_serial("TESTSERIAL001").is_err());
        assert!(validate_wifi_serial("-a:1").is_err());
        assert!(validate_wifi_serial("192.168.0.7:41234 x").is_err());
    }

    use std::collections::HashMap;

    /// `connected`: `connected to` 응답 주소 · `already`: `already connected to` 응답 주소.
    /// `states`: `get-state`(기본 `device`) · `hw_by_addr`: 주소별 `ro.serialno`(기본 `hw`).
    #[derive(Default)]
    struct FakeReconnectAdb {
        ok_addrs: Vec<String>,
        already: Vec<String>,
        devices: Vec<(String, String)>,
        states: HashMap<String, String>,
        hw_by_addr: HashMap<String, String>,
        services: Vec<client::MdnsService>,
        calls: std::sync::Mutex<Vec<String>>,
        hw: Option<String>,
        fail_msg: Option<String>,
    }

    impl FakeReconnectAdb {
        fn calls(&self) -> Vec<String> {
            self.calls.lock().unwrap().clone()
        }
        fn connects(&self) -> Vec<String> {
            self.calls().into_iter().filter(|c| c.starts_with("connect ") || c.starts_with("disconnect ")).collect()
        }
    }

    impl ReconnectAdb for FakeReconnectAdb {
        async fn connect(&self, addr: &str) -> Result<client::ConnectOutcome, String> {
            self.calls.lock().unwrap().push(format!("connect {addr}"));
            if self.already.iter().any(|a| a == addr) {
                Ok(client::ConnectOutcome::AlreadyConnected)
            } else if self.ok_addrs.iter().any(|a| a == addr) {
                Ok(client::ConnectOutcome::Connected)
            } else {
                Err(self.fail_msg.clone().unwrap_or_else(|| "연결 실패: refused".into()))
            }
        }
        async fn disconnect(&self, serial: &str) {
            self.calls.lock().unwrap().push(format!("disconnect {serial}"));
        }
        async fn devices(&self) -> Vec<(String, String)> {
            self.calls.lock().unwrap().push("devices".into());
            self.devices.clone()
        }
        async fn mdns_services(&self) -> Vec<client::MdnsService> {
            self.calls.lock().unwrap().push("mdns".into());
            self.services.clone()
        }
        async fn product_model(&self, _serial: &str) -> Option<String> {
            Some("DemoPhone".into())
        }
        async fn hardware_serial(&self, serial: &str) -> Option<String> {
            self.hw_by_addr.get(serial).cloned().or_else(|| self.hw.clone())
        }
        async fn device_state(&self, serial: &str) -> Option<String> {
            Some(self.states.get(serial).cloned().unwrap_or_else(|| "device".into()))
        }
    }

    const MDNS_SERIAL: &str = "adb-TESTSERIAL001-AbCdEf._adb-tls-connect._tcp";

    #[tokio::test]
    async fn reconnect_uses_saved_addr_without_mdns_when_unchanged() {
        let adb = FakeReconnectAdb {
            ok_addrs: vec!["192.0.2.15:40000".into()],
            hw: Some("TESTSERIAL001".into()),
            ..FakeReconnectAdb::default()
        };
        let res = reconnect_recent_with(&adb, "192.0.2.15:40000", Some("TESTSERIAL001")).await.unwrap();
        assert_eq!(res.addr, "192.0.2.15:40000");
        assert_eq!(res.hardware_serial.as_deref(), Some("TESTSERIAL001"));
        assert_eq!(adb.calls(), vec!["devices", "connect 192.0.2.15:40000"]);
    }

    #[tokio::test]
    async fn reconnect_recovers_changed_port_via_mdns_hardware_serial() {
        let adb = FakeReconnectAdb {
            ok_addrs: vec!["192.0.2.15:45199".into()],
            services: client::parse_mdns_services(
                "adb-TESTSERIAL001-AbCdEf\t_adb-tls-connect._tcp\t192.0.2.15:45199\n",
            ),
            hw: Some("TESTSERIAL001".into()),
            ..FakeReconnectAdb::default()
        };
        let res = reconnect_recent_with(&adb, "192.0.2.15:40000", Some("TESTSERIAL001")).await.unwrap();
        assert_eq!(res.addr, "192.0.2.15:45199");
        assert_eq!(res.serial, "192.0.2.15:45199");
        assert_eq!(res.model.as_deref(), Some("DemoPhone"));
        assert_eq!(adb.calls(), vec!["devices", "connect 192.0.2.15:40000", "mdns", "connect 192.0.2.15:45199"]);
    }

    #[tokio::test]
    async fn reconnect_recovers_changed_port_via_same_ip_for_legacy_entry() {
        let adb = FakeReconnectAdb {
            ok_addrs: vec!["192.0.2.15:45201".into()],
            services: client::parse_mdns_services(
                "adb-TESTSERIAL001-AbCdEf\t_adb-tls-connect._tcp\t192.0.2.15:45201\n",
            ),
            hw: Some("TESTSERIAL001".into()),
            ..FakeReconnectAdb::default()
        };
        let res = reconnect_recent_with(&adb, "192.0.2.15:40000", None).await.unwrap();
        assert_eq!(res.addr, "192.0.2.15:45201");
        assert_eq!(res.hardware_serial.as_deref(), Some("TESTSERIAL001"));
    }

    #[tokio::test]
    async fn reconnect_returns_clear_korean_guidance_when_port_not_found() {
        let adb = FakeReconnectAdb::default();
        let err = reconnect_recent_with(&adb, "192.0.2.15:40000", Some("TESTSERIAL001")).await.unwrap_err();
        assert_eq!(err, RECONNECT_PORT_CHANGED_MSG);
        // 인증 실패는 그대로 전달한다
        let auth_adb = FakeReconnectAdb {
            fail_msg: Some("인증 실패: 페어링 필요".into()),
            ..FakeReconnectAdb::default()
        };
        let err = reconnect_recent_with(&auth_adb, "192.0.2.15:40000", None).await.unwrap_err();
        assert!(err.contains("인증 실패"));
    }

    #[tokio::test]
    async fn reconnect_skips_connect_when_same_phone_already_online() {
        // 1) mDNS 자동 연결 시리얼(같은 하드웨어 시리얼)이 온라인 → adb connect 생략
        let adb = FakeReconnectAdb {
            devices: vec![(MDNS_SERIAL.into(), "device".into())],
            services: client::parse_mdns_services("adb-TESTSERIAL001-AbCdEf\t_adb-tls-connect._tcp\t192.0.2.15:45199\n"),
            hw: Some("TESTSERIAL001".into()),
            ..FakeReconnectAdb::default()
        };
        let res = reconnect_recent_with(&adb, "192.0.2.15:40000", Some("TESTSERIAL001")).await.unwrap();
        assert_eq!((res.serial.as_str(), res.addr.as_str(), res.state.as_str()), (MDNS_SERIAL, "192.0.2.15:45199", "device"));
        assert!(adb.connects().is_empty(), "{:?}", adb.calls());

        // 2) 같은 IP:포트가 온라인 → adb connect 생략
        let adb = FakeReconnectAdb {
            devices: vec![("192.0.2.15:40000".into(), "device".into())],
            hw: Some("TESTSERIAL001".into()),
            ..FakeReconnectAdb::default()
        };
        let res = reconnect_recent_with(&adb, "192.0.2.15:40000", Some("TESTSERIAL001")).await.unwrap();
        assert_eq!(res.serial, "192.0.2.15:40000");
        assert!(adb.connects().is_empty(), "{:?}", adb.calls());

        // 3) 같은 IP의 다른 포트로 이미 온라인인 같은 폰 → 그 연결을 쓴다
        let adb = FakeReconnectAdb {
            devices: vec![("192.0.2.15:45555".into(), "device".into())],
            hw: Some("TESTSERIAL001".into()),
            ..FakeReconnectAdb::default()
        };
        let res = reconnect_recent_with(&adb, "192.0.2.15:40000", Some("TESTSERIAL001")).await.unwrap();
        assert_eq!(res.serial, "192.0.2.15:45555");
        assert!(adb.connects().is_empty(), "{:?}", adb.calls());

        // 4) 오프라인 · 다른 상태는 온라인으로 보지 않는다
        let adb = FakeReconnectAdb {
            devices: vec![(MDNS_SERIAL.into(), "offline".into())],
            ok_addrs: vec!["192.0.2.15:40000".into()],
            hw: Some("TESTSERIAL001".into()),
            ..FakeReconnectAdb::default()
        };
        reconnect_recent_with(&adb, "192.0.2.15:40000", Some("TESTSERIAL001")).await.unwrap();
        assert_eq!(adb.connects(), vec!["connect 192.0.2.15:40000"]);
    }

    #[tokio::test]
    async fn stale_already_connected_is_dropped_and_recovered_via_mdns() {
        // 끊긴 경로에 `already connected` → get-state가 device가 아니면 끊고 mDNS로 진입(같은 주소도 다시 후보).
        let adb = FakeReconnectAdb {
            already: vec!["192.0.2.15:40000".into()],
            states: HashMap::from([("192.0.2.15:40000".to_string(), "offline".to_string())]),
            ok_addrs: vec!["192.0.2.15:45199".into()],
            services: client::parse_mdns_services("adb-TESTSERIAL001-AbCdEf\t_adb-tls-connect._tcp\t192.0.2.15:45199\n"),
            hw: Some("TESTSERIAL001".into()),
            ..FakeReconnectAdb::default()
        };
        let res = reconnect_recent_with(&adb, "192.0.2.15:40000", Some("TESTSERIAL001")).await.unwrap();
        assert_eq!(res.addr, "192.0.2.15:45199");
        assert_eq!(
            adb.connects(),
            vec!["connect 192.0.2.15:40000", "disconnect 192.0.2.15:40000", "connect 192.0.2.15:45199"]
        );

        // `already connected`이고 device면 그대로 성공
        let adb = FakeReconnectAdb {
            already: vec!["192.0.2.15:40000".into()],
            hw: Some("TESTSERIAL001".into()),
            ..FakeReconnectAdb::default()
        };
        assert_eq!(reconnect_recent_with(&adb, "192.0.2.15:40000", Some("TESTSERIAL001")).await.unwrap().addr, "192.0.2.15:40000");
        assert_eq!(adb.connects(), vec!["connect 192.0.2.15:40000"]);
    }

    #[tokio::test]
    async fn mdns_candidates_are_tried_in_order_without_giving_up_after_first_failure() {
        let adb = FakeReconnectAdb {
            ok_addrs: vec!["192.0.2.15:45002".into()],
            services: client::parse_mdns_services(
                "adb-TESTSERIAL001-AbCdEf\t_adb-tls-connect._tcp\tfe80::1:45000\n\
                 adb-TESTSERIAL001-AbCdEf\t_adb-tls-connect._tcp\t192.0.2.15:45001\n\
                 adb-TESTSERIAL001-GhIjKl\t_adb-tls-connect._tcp\t192.0.2.15:45002\n",
            ),
            hw: Some("TESTSERIAL001".into()),
            ..FakeReconnectAdb::default()
        };
        let res = reconnect_recent_with(&adb, "192.0.2.15:40000", Some("TESTSERIAL001")).await.unwrap();
        assert_eq!(res.addr, "192.0.2.15:45002");
        assert_eq!(
            adb.connects(),
            vec!["connect 192.0.2.15:40000", "connect 192.0.2.15:45001", "connect 192.0.2.15:45002"]
        );
    }

    #[tokio::test]
    async fn different_ro_serialno_is_disconnected_and_rejected() {
        // DHCP 재할당: 저장 주소에 다른 폰이 응답 → 이번에 만든 연결을 끊고 거부
        let adb = FakeReconnectAdb {
            ok_addrs: vec!["192.0.2.15:40000".into()],
            hw_by_addr: HashMap::from([("192.0.2.15:40000".to_string(), "TESTSERIAL002".to_string())]),
            hw: Some("TESTSERIAL001".into()),
            ..FakeReconnectAdb::default()
        };
        let err = reconnect_recent_with(&adb, "192.0.2.15:40000", Some("TESTSERIAL001")).await.unwrap_err();
        assert_eq!(err, RECONNECT_OTHER_DEVICE_MSG);
        assert_eq!(adb.connects(), vec!["connect 192.0.2.15:40000", "disconnect 192.0.2.15:40000"]);

        // 다른 폰이 응답해도 mDNS에서 원래 폰(새 IP)을 찾으면 그쪽으로 연결
        let adb = FakeReconnectAdb {
            ok_addrs: vec!["192.0.2.15:40000".into(), "192.0.2.30:45000".into()],
            hw_by_addr: HashMap::from([("192.0.2.15:40000".to_string(), "TESTSERIAL002".to_string())]),
            services: client::parse_mdns_services("adb-TESTSERIAL001-AbCdEf\t_adb-tls-connect._tcp\t192.0.2.30:45000\n"),
            hw: Some("TESTSERIAL001".into()),
            ..FakeReconnectAdb::default()
        };
        let res = reconnect_recent_with(&adb, "192.0.2.15:40000", Some("TESTSERIAL001")).await.unwrap();
        assert_eq!((res.addr.as_str(), res.hardware_serial.as_deref()), ("192.0.2.30:45000", Some("TESTSERIAL001")));

        // 사용자가 이미 연결해 둔 다른 폰(같은 주소 · 온라인)은 끊지 않는다
        let adb = FakeReconnectAdb {
            devices: vec![("192.0.2.15:40000".into(), "device".into())],
            already: vec!["192.0.2.15:40000".into()],
            hw_by_addr: HashMap::from([("192.0.2.15:40000".to_string(), "TESTSERIAL002".to_string())]),
            hw: Some("TESTSERIAL001".into()),
            ..FakeReconnectAdb::default()
        };
        let err = reconnect_recent_with(&adb, "192.0.2.15:40000", Some("TESTSERIAL001")).await.unwrap_err();
        assert_eq!(err, RECONNECT_OTHER_DEVICE_MSG);
        assert!(adb.calls().iter().all(|c| !c.starts_with("disconnect")), "{:?}", adb.calls());
    }

    #[test]
    fn mdns_serial_yields_hardware_serial() {
        assert_eq!(serialno_from_mdns_serial(MDNS_SERIAL), Some("TESTSERIAL001"));
        assert_eq!(serialno_from_mdns_serial("192.0.2.15:40000"), None);
        assert_eq!(serialno_from_mdns_serial("TESTSERIAL001"), None);
    }
}
