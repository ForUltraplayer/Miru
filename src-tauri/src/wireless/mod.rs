//! @file wireless/mod.rs
//! @brief 무선 연결 모듈 진입점: 수동 입력 경계 검증 · 최근 무선 기기 기록

pub mod qr;

use crate::AppState;
use crate::adb::ConnectionKind;
use crate::config::store::RecentWirelessDevice;
use std::net::Ipv4Addr;
use std::time::{SystemTime, UNIX_EPOCH};
use tauri::{AppHandle, Emitter, Manager};

const ADDR_HINT: &str = "IP:포트 형식으로 입력하세요(예: 192.168.0.10:37123)";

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
pub fn record_recent(app: &AppHandle, addr: &str, model: Option<String>) {
    let now = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs());
    let state = app.state::<AppState>();
    let list = {
        let mut config = state.config.lock().unwrap();
        let mut next = config.clone();
        next.record_recent_wireless(addr, model, now);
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
}
