//! @file adb/mod.rs
//! @brief ADB 연동 모듈 진입점 · 기기 정보 타입

pub mod client;
pub mod files;
pub mod thumbnail;
pub mod tracker;

use serde::Serialize;
use std::collections::HashSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum ConnectionKind {
    Usb,
    Wifi,
}

impl ConnectionKind {
    /// `devices -l`의 `usb:` 필드가 있으면 USB, 없고 `IP:포트` 또는 mDNS TLS 이름이면 Wi-Fi.
    pub fn detect(serial: &str, has_usb_field: bool) -> Self {
        if has_usb_field {
            Self::Usb
        } else if serial.contains(':') || serial.contains("._adb-tls-connect.") {
            Self::Wifi
        } else {
            Self::Usb
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct DeviceInfo {
    pub serial: String,
    /// adb 상태 문자열 그대로(`device` · `unauthorized` · `offline` · `authorizing` 등).
    pub state: String,
    pub model: Option<String>,
    pub connection: ConnectionKind,
    /// 같은 폰으로 확인돼 이 행에 합친 다른 Wi-Fi 시리얼(연결 해제 시 함께 정리).
    pub alias_serials: Vec<String>,
}

pub fn is_mdns_serial(serial: &str) -> bool {
    serial.ends_with(&format!(".{}", client::MDNS_CONNECT_TYPE))
}

/// Wi-Fi 행이 어느 폰인지 정하는 기준(하드웨어 시리얼). 모르면 `None`(병합하지 않음).
/// 순서: `ro.serialno` → mDNS 시리얼의 인스턴스 이름 → `adb mdns services`에서 같은 `IP:포트`인 인스턴스 이름.
fn phone_key(device: &DeviceInfo, hardware_serial: Option<&str>, mdns: &[client::MdnsService]) -> Option<String> {
    if let Some(serialno) = hardware_serial {
        return Some(serialno.to_string());
    }
    let instance = device
        .serial
        .strip_suffix(&format!(".{}", client::MDNS_CONNECT_TYPE))
        .map(str::to_string)
        .or_else(|| {
            mdns.iter()
                .find(|s| s.service_type == client::MDNS_CONNECT_TYPE && s.addr == device.serial)
                .map(|s| s.instance.clone())
        })?;
    client::serialno_from_instance(&instance).map(str::to_string)
}

/// 같은 폰이 Wi-Fi로 2줄 이상(`IP:포트` + `adb-<serialno>-…._adb-tls-connect._tcp` 등) 잡히면 1행으로 합친다.
/// USB 행은 그대로 둔다(같은 폰의 USB · Wi-Fi는 다른 연결로 표시).
/// 대표 시리얼 우선순위: 미러링 중 > 상태 `device` > `IP:포트` 형식 > 시리얼 사전순.
/// 행 순서는 각 묶음이 처음 나온 위치를 따른다.
pub fn merge_wireless_duplicates(
    rows: Vec<(DeviceInfo, Option<String>)>,
    mirroring: &HashSet<String>,
    mdns: &[client::MdnsService],
) -> Vec<DeviceInfo> {
    let keys: Vec<Option<String>> = rows
        .iter()
        .map(|(d, hw)| (d.connection == ConnectionKind::Wifi).then(|| phone_key(d, hw.as_deref(), mdns)).flatten())
        .collect();
    let rank = |d: &DeviceInfo| (!mirroring.contains(&d.serial), d.state != "device", is_mdns_serial(&d.serial), d.serial.clone());
    let mut seen: HashSet<&str> = HashSet::new();
    keys.iter()
        .enumerate()
        .filter_map(|(i, key)| {
            let Some(key) = key else {
                return Some(rows[i].0.clone());
            };
            if !seen.insert(key.as_str()) {
                return None;
            }
            let mut group: Vec<&DeviceInfo> =
                keys.iter().zip(&rows).filter(|(k, _)| k.as_deref() == Some(key.as_str())).map(|(_, (d, _))| d).collect();
            group.sort_by_key(|d| rank(d));
            let mut merged = group[0].clone();
            merged.model = merged.model.or_else(|| group.iter().find_map(|d| d.model.clone()));
            merged.alias_serials = group[1..].iter().map(|d| d.serial.clone()).collect();
            Some(merged)
        })
        .collect()
}

#[cfg(test)]
mod tests {
    use super::*;

    const MDNS_NAME: &str = "adb-TESTSERIAL001-AbCdEf._adb-tls-connect._tcp";
    const IP_PORT: &str = "192.0.2.15:45199";

    fn dev(serial: &str, state: &str, connection: ConnectionKind) -> DeviceInfo {
        DeviceInfo {
            serial: serial.into(),
            state: state.into(),
            model: Some("DemoPhone".into()),
            connection,
            alias_serials: Vec::new(),
        }
    }

    fn wifi(serial: &str, state: &str) -> DeviceInfo {
        dev(serial, state, ConnectionKind::Wifi)
    }

    fn real_mdns() -> Vec<client::MdnsService> {
        client::parse_mdns_services("adb-TESTSERIAL001-AbCdEf\t_adb-tls-connect._tcp\t192.0.2.15:45199\n")
    }

    #[test]
    fn real_duplicate_pair_merges_into_ip_port_row() {
        // 2026-12-07 시험 기기 실측(가상 값 치환): 같은 폰이 IP:포트 · mDNS 이름 2줄(ro.serialno 모두 TESTSERIAL001)
        let rows = vec![
            (wifi(IP_PORT, "device"), Some("TESTSERIAL001".to_string())),
            (wifi(MDNS_NAME, "device"), Some("TESTSERIAL001".to_string())),
        ];
        let merged = merge_wireless_duplicates(rows, &HashSet::new(), &real_mdns());
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].serial, IP_PORT);
        assert_eq!(merged[0].alias_serials, vec![MDNS_NAME.to_string()]);
    }

    #[test]
    fn merges_without_serialno_using_mdns_map_and_instance_name() {
        // getprop 미확인(None)이어도 mDNS 이름의 인스턴스 · adb mdns services의 IP:포트 대응으로 묶는다
        let rows = vec![(wifi(MDNS_NAME, "device"), None), (wifi(IP_PORT, "device"), None)];
        let merged = merge_wireless_duplicates(rows, &HashSet::new(), &real_mdns());
        assert_eq!(merged.len(), 1);
        assert_eq!(merged[0].serial, IP_PORT);
        // mDNS 대응 정보가 없으면 IP:포트 행은 기준을 몰라 따로 남는다
        let rows = vec![(wifi(MDNS_NAME, "device"), None), (wifi(IP_PORT, "device"), None)];
        assert_eq!(merge_wireless_duplicates(rows, &HashSet::new(), &[]).len(), 2);
    }

    #[test]
    fn representative_priority_mirroring_then_online_then_ip_port() {
        let both = || {
            vec![
                (wifi(IP_PORT, "device"), Some("TESTSERIAL001".to_string())),
                (wifi(MDNS_NAME, "device"), Some("TESTSERIAL001".to_string())),
            ]
        };
        // 1) 미러링 중인 시리얼이 우선(mDNS 이름이라도)
        let mirroring: HashSet<String> = [MDNS_NAME.to_string()].into();
        let m = merge_wireless_duplicates(both(), &mirroring, &[]);
        assert_eq!((m[0].serial.as_str(), m[0].alias_serials.clone()), (MDNS_NAME, vec![IP_PORT.to_string()]));
        // 2) 오프라인 IP:포트보다 온라인 mDNS 이름이 우선(오프라인 행이 미러링 가능한 행을 가리지 않음)
        let rows = vec![
            (wifi(IP_PORT, "offline"), Some("TESTSERIAL001".to_string())),
            (wifi(MDNS_NAME, "device"), Some("TESTSERIAL001".to_string())),
        ];
        assert_eq!(merge_wireless_duplicates(rows, &HashSet::new(), &[])[0].serial, MDNS_NAME);
        // 3) 둘 다 온라인이면 IP:포트(입력 순서 무관)
        let mut rev = both();
        rev.reverse();
        assert_eq!(merge_wireless_duplicates(rev, &HashSet::new(), &[])[0].serial, IP_PORT);
    }

    #[test]
    fn usb_row_and_other_phones_are_not_merged() {
        let rows = vec![
            (dev("TESTSERIAL001", "device", ConnectionKind::Usb), Some("TESTSERIAL001".to_string())),
            (wifi(MDNS_NAME, "device"), Some("TESTSERIAL001".to_string())),
            (wifi("192.0.2.20:40001", "device"), Some("OTHERSERIAL".to_string())),
            (wifi("192.0.2.30:40002", "device"), None),
        ];
        let merged = merge_wireless_duplicates(rows, &HashSet::new(), &[]);
        let serials: Vec<&str> = merged.iter().map(|d| d.serial.as_str()).collect();
        assert_eq!(serials, vec!["TESTSERIAL001", MDNS_NAME, "192.0.2.20:40001", "192.0.2.30:40002"]);
        assert!(merged.iter().all(|d| d.alias_serials.is_empty()));
        assert!(is_mdns_serial(MDNS_NAME) && !is_mdns_serial(IP_PORT));
    }

    #[test]
    fn connection_kind_detection() {
        assert_eq!(ConnectionKind::detect("TESTSERIAL001", true), ConnectionKind::Usb);
        assert_eq!(ConnectionKind::detect("TESTSERIAL001", false), ConnectionKind::Usb);
        assert_eq!(ConnectionKind::detect("192.168.0.5:37199", false), ConnectionKind::Wifi);
        assert_eq!(
            ConnectionKind::detect("adb-TESTSERIAL001-AbCdEf._adb-tls-connect._tcp", false),
            ConnectionKind::Wifi
        );
    }

    #[test]
    #[ignore = "실기기 필요(읽기 전용 adb devices · getprop · mdns services): cargo test real_adb_devices -- --ignored --nocapture"]
    fn real_adb_devices_duplicate_rows_merge() {
        let adb = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("resources/bin/adb.exe");
        tauri::async_runtime::block_on(async {
            let raw = tracker::parse_device_lines(&client::run_command(&adb, &["devices", "-l"]).await.unwrap());
            let mut rows = Vec::new();
            for d in raw {
                let connection = ConnectionKind::detect(&d.serial, d.has_usb_field);
                let hw = client::hardware_serial(&adb, &d.serial).await;
                println!("행 {} · {} · {:?} · ro.serialno={hw:?}", d.serial, d.state, connection);
                rows.push((DeviceInfo { serial: d.serial, state: d.state, model: d.model_hint, connection, alias_serials: Vec::new() }, hw));
            }
            let mdns = client::mdns_services(&adb).await;
            println!("adb mdns services {}건", mdns.len());
            let before = rows.len();
            let hw_of: std::collections::HashMap<String, Option<String>> = rows.iter().map(|(d, hw)| (d.serial.clone(), hw.clone())).collect();
            let merged = merge_wireless_duplicates(rows.clone(), &HashSet::new(), &mdns);
            for d in &merged {
                println!("병합 결과 {} · aliasSerials={:?}", d.serial, d.alias_serials);
            }
            // 하드웨어 시리얼을 지운 경우(getprop 실패 가정)에도 mDNS 대응표로 같은 결과
            let no_hw: Vec<_> = rows.into_iter().map(|(d, _)| (d, None)).collect();
            let merged_mdns = merge_wireless_duplicates(no_hw, &HashSet::new(), &mdns);
            println!("행 {before} → {}(ro.serialno) · {}(mDNS 대응표만)", merged.len(), merged_mdns.len());
            // 병합 후 Wi-Fi 행끼리 같은 ro.serialno를 공유하지 않는다
            let wifi_hw: Vec<String> = merged
                .iter()
                .filter(|d| d.connection == ConnectionKind::Wifi)
                .filter_map(|d| hw_of.get(&d.serial).cloned().flatten())
                .collect();
            assert_eq!(wifi_hw.iter().collect::<HashSet<_>>().len(), wifi_hw.len());
        });
    }

}
