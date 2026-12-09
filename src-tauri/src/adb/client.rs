//! @file adb/client.rs
//! @brief 번들 adb 단발 명령: 기기 속성 조회 · 물리 키보드 설정 인텐트 · 버전 조회

use crate::proc::hidden_command;
use std::path::Path;
use std::time::Duration;

const ADB_TIMEOUT: Duration = Duration::from_secs(10);

/// 번들 실행 파일을 인자 배열로 실행해 stdout을 돌려준다. 실패 시 stderr 원문을 포함한다.
pub async fn run_command(program: &Path, args: &[&str]) -> Result<String, String> {
    let name = program.file_name().map(|n| n.to_string_lossy().to_string()).unwrap_or_default();
    let output = tokio::time::timeout(ADB_TIMEOUT, hidden_command(program).args(args).kill_on_drop(true).output())
        .await
        .map_err(|_| format!("응답 시간 초과: {name} {}", args.join(" ")))?
        .map_err(|e| format!("실행 실패({}): {e}", program.display()))?;
    let stdout = String::from_utf8_lossy(&output.stdout).to_string();
    if output.status.success() {
        Ok(stdout)
    } else {
        Err(format!(
            "{name} {} 실패: {}",
            args.join(" "),
            String::from_utf8_lossy(&output.stderr).trim()
        ))
    }
}

async fn run_adb(adb: &Path, args: &[&str]) -> Result<String, String> {
    run_command(adb, args).await
}

/// `ro.product.model`(예: `DemoPhone`). 비어 있거나 실패하면 `None`.
pub async fn product_model(adb: &Path, serial: &str) -> Option<String> {
    run_adb(adb, &["-s", serial, "shell", "getprop", "ro.product.model"])
        .await
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

pub async fn open_hard_keyboard_settings(adb: &Path, serial: &str) -> Result<(), String> {
    let out = run_adb(
        adb,
        &["-s", serial, "shell", "am", "start", "-a", "android.settings.HARD_KEYBOARD_SETTINGS"],
    )
    .await?;
    // `am start`는 인텐트 실패 시에도 종료 코드 0으로 "Error: ..."를 출력한다.
    if out.lines().any(|l| l.trim_start().starts_with("Error")) {
        return Err(format!(
            "물리 키보드 설정 화면을 열지 못했습니다. 미러링 창에서 Alt+K를 눌러 보세요. ({})",
            out.trim()
        ));
    }
    Ok(())
}

/// `dumpsys power`의 `mWakefulness=Awake|Dozing|Asleep` 값.
async fn wakefulness(adb: &Path, serial: &str) -> Option<String> {
    let out = run_adb(adb, &["-s", serial, "shell", "dumpsys", "power"]).await.ok()?;
    parse_wakefulness(&out)
}

fn parse_wakefulness(out: &str) -> Option<String> {
    out.lines()
        .filter_map(|l| l.trim().strip_prefix("mWakefulness="))
        .find(|v| !v.is_empty() && !v.chars().all(|c| c.is_ascii_digit()))
        .map(str::to_string)
}

/// 0.5초 간격 3회 연속 같은 값이 나올 때까지(최대 약 5초) 기다린 값. adb 실패 시 `None`.
async fn stable_wakefulness(adb: &Path, serial: &str) -> Option<String> {
    let mut history: Vec<String> = Vec::new();
    for _ in 0..10 {
        tokio::time::sleep(Duration::from_millis(500)).await;
        history.push(wakefulness(adb, serial).await?);
        if history.len() >= 3 && history[history.len() - 3..].iter().all(|v| *v == history[history.len() - 1]) {
            break;
        }
    }
    history.pop()
}

/// scrcpy `--power-off-on-close` 보정. 시험 기기(Android 17)에서 scrcpy 정리 후에도 화면이
/// 켜진 채 남는 사례가 있어, 상태가 안정된 뒤 Awake일 때만 `KEYCODE_SLEEP`(끄기 전용 · 깨우지 않음)을 보낸다.
/// 재전송은 1회로 제한한다. 결과: `Some(true)` 꺼짐 확인 · `Some(false)` 켜짐 유지 · `None` 미확인.
pub async fn ensure_screen_asleep(adb: &Path, serial: &str) -> Option<bool> {
    for _ in 0..2 {
        if stable_wakefulness(adb, serial).await? != "Awake" {
            return Some(true);
        }
        run_adb(adb, &["-s", serial, "shell", "input", "keyevent", "KEYCODE_SLEEP"]).await.ok()?;
    }
    Some(stable_wakefulness(adb, serial).await? != "Awake")
}

// ---------------------------------------------------------------------------
// 무선 pair · connect · disconnect — adb는 실패해도 종료 코드 0을 돌려주는 경우가 있어
// 종료 코드 대신 출력 문구로 판정한다. 문구는 번들 adb.exe(37.0.1) 문자열 원문 기준.
// ---------------------------------------------------------------------------

const PAIR_TIMEOUT: Duration = Duration::from_secs(20);
const CONNECT_TIMEOUT: Duration = Duration::from_secs(20);

/// stdout · stderr를 합쳐 돌려준다. 오류 문구에 인자를 넣지 않는다(`pair`의 비밀번호 · 코드 보호).
async fn adb_output(adb: &Path, args: &[&str], timeout: Duration, action: &str) -> Result<String, String> {
    let output = tokio::time::timeout(timeout, hidden_command(adb).args(args).kill_on_drop(true).output())
        .await
        .map_err(|_| format!("{action} 응답 시간 초과({}초)", timeout.as_secs()))?
        .map_err(|e| format!("adb 실행 실패({}): {e}", adb.display()))?;
    Ok(format!(
        "{}\n{}",
        String::from_utf8_lossy(&output.stdout).trim(),
        String::from_utf8_lossy(&output.stderr).trim()
    )
    .trim()
    .to_string())
}

/// 오류 안내에 붙이는 adb 원문. 비밀 값은 가리고 길이를 제한한다.
fn raw_detail(out: &str, secret: Option<&str>) -> String {
    let text = match secret {
        Some(s) if !s.is_empty() => out.replace(s, "******"),
        _ => out.to_string(),
    };
    let one_line = text.split_whitespace().collect::<Vec<_>>().join(" ");
    if one_line.chars().count() > 200 {
        format!("{}…", one_line.chars().take(200).collect::<String>())
    } else {
        one_line
    }
}

fn lines_lower(out: &str) -> impl Iterator<Item = String> + '_ {
    out.lines().map(|l| l.trim().to_ascii_lowercase())
}

/// 성공 조건: `Successfully paired to ` 줄. 그 외(빈 출력 포함)는 모두 실패.
pub fn parse_pair_output(out: &str, secret: &str) -> Result<(), String> {
    if lines_lower(out).any(|l| l.starts_with("successfully paired to ")) {
        return Ok(());
    }
    let lower = out.to_ascii_lowercase();
    let detail = raw_detail(out, Some(secret));
    Err(if lower.contains("wrong password") {
        "페어링 코드가 틀렸거나 연결이 끊어졌습니다. 폰에 표시된 코드와 페어링 주소를 다시 확인하세요".to_string()
    } else if lower.contains("unable to start") {
        "페어링 연결을 시작하지 못했습니다. 폰의 페어링 화면이 열려 있는지, 페어링 주소(IP:포트)가 맞는지 확인하세요".to_string()
    } else if lower.contains("cannot connect to daemon") {
        format!("adb 서버에 연결하지 못했습니다 ({detail})")
    } else if detail.is_empty() {
        "페어링 실패: adb 응답이 비어 있습니다".to_string()
    } else {
        format!("페어링 실패: {detail}")
    })
}

/// `adb connect` 성공 종류. `AlreadyConnected`는 끊긴 전송 경로가 남아 있어도 나오므로 호출부가 상태를 다시 확인한다.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectOutcome {
    Connected,
    AlreadyConnected,
}

/// 성공 조건: `connected to ` 또는 `already connected to `로 시작하는 줄.
pub fn parse_connect_output(out: &str) -> Result<ConnectOutcome, String> {
    if lines_lower(out).any(|l| l.starts_with("already connected to ")) {
        return Ok(ConnectOutcome::AlreadyConnected);
    }
    if lines_lower(out).any(|l| l.starts_with("connected to ")) {
        return Ok(ConnectOutcome::Connected);
    }
    let lower = out.to_ascii_lowercase();
    let detail = raw_detail(out, None);
    Err(if lower.contains("failed to authenticate") {
        "인증 실패: 이 PC와 아직 페어링되지 않은 기기입니다. 최초 페어링에 페어링 주소와 6자리 코드를 함께 입력하세요".to_string()
    } else if lower.contains("cannot connect to daemon") {
        format!("adb 서버에 연결하지 못했습니다 ({detail})")
    } else if lower.contains("cannot connect to") || lower.contains("failed to connect to") || lower.contains("unable to connect") {
        format!("연결 실패: 연결 주소 · 포트와 같은 Wi-Fi 여부를 확인하세요 ({detail})")
    } else if detail.is_empty() {
        "연결 실패: adb 응답이 비어 있습니다".to_string()
    } else {
        format!("연결 실패: {detail}")
    })
}

/// 성공 조건: `disconnected `로 시작하는 줄(`disconnected everything`은 인자 없는 호출에서만 나오므로 제외).
pub fn parse_disconnect_output(out: &str) -> Result<(), String> {
    if lines_lower(out).any(|l| l.starts_with("disconnected ") && l != "disconnected everything") {
        return Ok(());
    }
    let detail = raw_detail(out, None);
    Err(if out.to_ascii_lowercase().contains("no such device") {
        format!("이미 연결이 끊어진 기기입니다 ({detail})")
    } else {
        format!("연결 해제 실패: {detail}")
    })
}

/// `addr`·`code`는 호출 전 경계에서 검증된 값이어야 한다(인자 배열 직접 전달 · 셸 미경유).
pub async fn pair(adb: &Path, addr: &str, code: &str) -> Result<(), String> {
    let out = adb_output(adb, &["pair", addr, code], PAIR_TIMEOUT, "페어링").await?;
    parse_pair_output(&out, code)
}

pub async fn connect(adb: &Path, addr: &str) -> Result<(), String> {
    connect_outcome(adb, addr).await.map(|_| ())
}

pub async fn connect_outcome(adb: &Path, addr: &str) -> Result<ConnectOutcome, String> {
    let out = adb_output(adb, &["connect", addr], CONNECT_TIMEOUT, "연결").await?;
    parse_connect_output(&out)
}

/// 빈 인자 `adb disconnect`는 모든 TCP 기기를 끊으므로 호출부에서 비어 있지 않은 Wi-Fi 시리얼만 넘긴다.
pub async fn disconnect(adb: &Path, serial: &str) -> Result<(), String> {
    if serial.is_empty() {
        return Err("연결 해제할 기기가 지정되지 않았습니다".into());
    }
    let out = adb_output(adb, &["disconnect", serial], ADB_TIMEOUT, "연결 해제").await?;
    parse_disconnect_output(&out)
}

/// `adb -s <serial> get-state` 결과(`device` 등). 실패 시 `None`.
pub async fn device_state(adb: &Path, serial: &str) -> Option<String> {
    run_adb(adb, &["-s", serial, "get-state"])
        .await
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
}

/// `ro.serialno`(하드웨어 시리얼, 예: `TESTSERIAL001`). 같은 폰의 여러 무선 전송 경로를 묶는 기준.
pub async fn hardware_serial(adb: &Path, serial: &str) -> Option<String> {
    run_adb(adb, &["-s", serial, "shell", "getprop", "ro.serialno"])
        .await
        .ok()
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_graphic()))
}

// ---------------------------------------------------------------------------
// adb 내장 mDNS(`adb mdns services`) — 자동 연결된 `…._adb-tls-connect._tcp` 시리얼과 `IP:포트` 대응
// ---------------------------------------------------------------------------

pub const MDNS_CONNECT_TYPE: &str = "_adb-tls-connect._tcp";

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MdnsService {
    /// 인스턴스 이름(예: `adb-TESTSERIAL001-AbCdEf`).
    pub instance: String,
    /// 서비스 유형(예: `_adb-tls-connect._tcp`).
    pub service_type: String,
    /// `IP:포트`.
    pub addr: String,
}

impl MdnsService {
    /// adb가 이 서비스로 자동 연결했을 때의 기기 시리얼(`<인스턴스>.<서비스 유형>`).
    pub fn device_serial(&self) -> String {
        format!("{}.{}", self.instance, self.service_type)
    }

    pub fn ip(&self) -> &str {
        self.addr.rsplit_once(':').map_or(self.addr.as_str(), |(ip, _)| ip)
    }
}

/// `adb mdns services` 출력(`인스턴스\t유형\tIP:포트`)을 해석한다. 머리 줄 · 형식 밖 줄은 건너뛴다.
pub fn parse_mdns_services(out: &str) -> Vec<MdnsService> {
    out.lines()
        .filter_map(|line| {
            let mut cols = line.trim_end().split('\t');
            let (instance, service_type, addr) = (cols.next()?.trim(), cols.next()?.trim(), cols.next()?.trim());
            let valid = !instance.is_empty()
                && service_type.starts_with('_')
                && addr.rsplit_once(':').is_some_and(|(ip, port)| !ip.is_empty() && port.parse::<u16>().is_ok_and(|p| p != 0));
            valid.then(|| MdnsService { instance: instance.into(), service_type: service_type.into(), addr: addr.into() })
        })
        .collect()
}

/// adb 내장 mDNS가 찾은 서비스. 실패 · 빈 출력은 빈 목록(보조 정보이므로 오류로 다루지 않음).
pub async fn mdns_services(adb: &Path) -> Vec<MdnsService> {
    run_adb(adb, &["mdns", "services"]).await.map(|out| parse_mdns_services(&out)).unwrap_or_default()
}

/// `adb mdns services`의 서비스 인스턴스 `adb-<ro.serialno>-<임의 6자>`에서 하드웨어 시리얼을 뽑는다.
pub fn serialno_from_instance(instance: &str) -> Option<&str> {
    instance
        .strip_prefix("adb-")
        .and_then(|rest| rest.rsplit_once('-'))
        .map(|(serialno, _)| serialno)
        .filter(|s| !s.is_empty())
}

/// `(시리얼, 상태)` 목록(`adb devices`). 실패 시 빈 목록.
pub async fn device_states(adb: &Path) -> Vec<(String, String)> {
    run_adb(adb, &["devices"])
        .await
        .map(|out| {
            super::tracker::parse_device_lines(&out).into_iter().map(|d| (d.serial, d.state)).collect()
        })
        .unwrap_or_default()
}

/// `ip`의 연결 서비스로 adb가 이미 자동 연결해 온라인(`device`)인 시리얼과 그 `IP:포트`.
pub fn find_auto_connected(ip: &str, services: &[MdnsService], devices: &[(String, String)]) -> Option<(String, String)> {
    services
        .iter()
        .filter(|s| s.service_type == MDNS_CONNECT_TYPE && s.ip() == ip)
        .find_map(|s| {
            let serial = s.device_serial();
            devices.iter().any(|(d, state)| *d == serial && state == "device").then(|| (serial, s.addr.clone()))
        })
}

/// 저장된 `saved_addr`(`IP:포트`)로 재연결이 실패했을 때 `adb mdns services`에서 시도할 `_adb-tls-connect._tcp` 연결 주소 후보.
/// IPv4 주소만 쓰고(IPv6 · 포트 0 제외) 우선순위 순서로 모두 돌려준다:
/// (1) `hardware_serial`이 일치하는 서비스 → (2) 같은 IPv4 주소의 서비스(다른 하드웨어 시리얼이 확인된 서비스는 제외).
/// `exclude`(이미 시도해 실패한 주소)는 건너뛴다.
pub fn find_updated_connect_addrs(
    saved_addr: &str,
    hardware_serial: Option<&str>,
    services: &[MdnsService],
    exclude: Option<&str>,
) -> Vec<String> {
    let hw = hardware_serial.filter(|s| !s.is_empty());
    let connect_services: Vec<&MdnsService> = services
        .iter()
        .filter(|s| s.service_type == MDNS_CONNECT_TYPE && Some(s.addr.as_str()) != exclude)
        .filter(|s| s.ip().parse::<std::net::Ipv4Addr>().is_ok())
        .collect();
    let by_hw = connect_services.iter().filter(|s| hw.is_some() && serialno_from_instance(&s.instance) == hw);
    let saved_ip = saved_addr.rsplit_once(':').map(|(ip, _)| ip).filter(|ip| ip.parse::<std::net::Ipv4Addr>().is_ok());
    let by_ip = connect_services.iter().filter(|s| {
        saved_ip == Some(s.ip())
            && hw.is_none_or(|wanted| serialno_from_instance(&s.instance).is_none_or(|found| found == wanted))
    });
    let mut out: Vec<String> = Vec::new();
    for s in by_hw.chain(by_ip) {
        if !out.contains(&s.addr) {
            out.push(s.addr.clone());
        }
    }
    out
}

/// `adb version` 두 번째 줄의 `Version 37.0.1-...` 값.
pub async fn adb_version(adb: &Path) -> Result<String, String> {
    let out = run_adb(adb, &["version"]).await?;
    Ok(parse_adb_version(&out).unwrap_or_else(|| out.lines().next().unwrap_or_default().to_string()))
}

fn parse_adb_version(out: &str) -> Option<String> {
    out.lines()
        .find_map(|l| l.trim().strip_prefix("Version "))
        .map(str::to_string)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_adb_version_line() {
        let out = "Android Debug Bridge version 1.0.41\nVersion 37.0.1-15733141\nInstalled as C:\\x\\adb.exe\n";
        assert_eq!(parse_adb_version(out).as_deref(), Some("37.0.1-15733141"));
    }

    #[test]
    fn parses_wakefulness_text_value() {
        let out = "POWER MANAGER\n  mWakefulness=Dozing\n  mWakefulnessChanging=false\nPowerGroup\n    mWakefulness=3\n";
        assert_eq!(parse_wakefulness(out).as_deref(), Some("Dozing"));
        assert_eq!(parse_wakefulness("  mWakefulness=1\n").as_deref(), None);
    }

    #[test]
    fn pair_output_success_only_on_positive_line() {
        assert!(parse_pair_output("Successfully paired to 192.168.0.7:37011 [guid=adb-TEST-abc]", "123456").is_ok());
        // exit 0이어도 실패 문구면 실패
        let wrong = parse_pair_output("Failed: Wrong password or connection was dropped.", "123456").unwrap_err();
        assert!(wrong.contains("코드가 틀렸거나"));
        let start = parse_pair_output("Failed: Unable to start pairing client.", "123456").unwrap_err();
        assert!(start.contains("시작하지 못했습니다"));
        // "Successfully paired"가 들어 있어도 Failed 접두 문구는 실패
        assert!(parse_pair_output("Failed: Successfully paired but server returned unknown response=x", "1").is_err());
        assert!(parse_pair_output("", "123456").unwrap_err().contains("비어"));
    }

    #[test]
    fn pair_error_never_contains_secret() {
        let err = parse_pair_output("error: weird output with Abc123Xyz789 inside", "Abc123Xyz789").unwrap_err();
        assert!(!err.contains("Abc123Xyz789"));
        assert!(err.contains("******"));
    }

    #[test]
    fn connect_output_variants() {
        assert_eq!(parse_connect_output("connected to 192.0.2.7:41234"), Ok(ConnectOutcome::Connected));
        assert_eq!(parse_connect_output("already connected to 192.0.2.7:41234"), Ok(ConnectOutcome::AlreadyConnected));
        let refused = parse_connect_output(
            "cannot connect to 192.168.0.7:41234: 대상 컴퓨터에서 연결을 거부했으므로 연결하지 못했습니다. (10061)",
        )
        .unwrap_err();
        assert!(refused.starts_with("연결 실패") && refused.contains("10061"));
        assert!(parse_connect_output("failed to connect to 192.168.0.7:41234").is_err());
        assert!(parse_connect_output("failed to authenticate to 192.168.0.7:41234").unwrap_err().contains("페어링되지"));
        assert!(parse_connect_output("").is_err());
    }

    /// 시험 기기 실측 출력(2026-12-07, 번들 adb 37.0.1). 식별 값은 가상 값으로 치환함.
    const MDNS_REAL: &str = "List of discovered mdns services\nadb-TESTSERIAL001-AbCdEf\t_adb-tls-connect._tcp\t192.0.2.15:45199\n";

    #[test]
    fn parses_real_mdns_services_output() {
        let services = parse_mdns_services(MDNS_REAL);
        assert_eq!(services.len(), 1);
        assert_eq!(services[0].instance, "adb-TESTSERIAL001-AbCdEf");
        assert_eq!(services[0].addr, "192.0.2.15:45199");
        assert_eq!(services[0].ip(), "192.0.2.15");
        assert_eq!(services[0].device_serial(), "adb-TESTSERIAL001-AbCdEf._adb-tls-connect._tcp");
        assert_eq!(serialno_from_instance(&services[0].instance), Some("TESTSERIAL001"));
        // 빈 출력 · 데몬 오류 · 형식 밖 줄은 빈 목록
        assert!(parse_mdns_services("").is_empty());
        assert!(parse_mdns_services("List of discovered mdns services\n").is_empty());
        assert!(parse_mdns_services("* daemon not running; starting now at tcp:5037\nerror: x").is_empty());
        assert!(parse_mdns_services("adb-X-abc\t_adb-tls-connect._tcp\t192.168.0.2:0\n").is_empty());
        assert_eq!(serialno_from_instance("ADB_WIFI_MIRU_x"), None);
        assert_eq!(serialno_from_instance("adb-"), None);
    }

    #[test]
    fn auto_connected_requires_online_mdns_serial_with_same_ip() {
        let services = parse_mdns_services(
            "adb-TESTSERIAL001-AbCdEf\t_adb-tls-connect._tcp\t192.0.2.15:45199\n\
             adb-OTHER-zzzzzz\t_adb-tls-connect._tcp\t192.0.2.99:40000\n\
             ADB_WIFI_MIRU_abc\t_adb-tls-pairing._tcp\t192.0.2.15:37011\n",
        );
        let serial = "adb-TESTSERIAL001-AbCdEf._adb-tls-connect._tcp".to_string();
        let online = vec![(serial.clone(), "device".to_string())];
        assert_eq!(
            find_auto_connected("192.0.2.15", &services, &online),
            Some((serial.clone(), "192.0.2.15:45199".to_string()))
        );
        // 다른 IP · 오프라인 · 미연결이면 없음
        assert_eq!(find_auto_connected("192.0.2.16", &services, &online), None);
        assert_eq!(find_auto_connected("192.0.2.15", &services, &[(serial, "offline".into())]), None);
        assert_eq!(find_auto_connected("192.0.2.15", &services, &[("192.0.2.15:45199".into(), "device".into())]), None);
    }

    #[test]
    fn updated_connect_addrs_prefer_hardware_serial_then_same_ip() {
        let services = parse_mdns_services(
            "adb-TESTSERIAL001-AbCdEf	_adb-tls-connect._tcp	192.0.2.25:45200
             adb-TESTSERIAL002-ZyXwVu	_adb-tls-connect._tcp	192.0.2.15:41111
             ADB_WIFI_MIRU_abc	_adb-tls-pairing._tcp	192.0.2.15:37011
",
        );
        let saved = "192.0.2.15:40000";
        // 1) hardware_serial 일치 우선(IP가 바뀌어도 찾는다)
        assert_eq!(find_updated_connect_addrs(saved, Some("TESTSERIAL001"), &services, Some(saved)), vec!["192.0.2.25:45200"]);
        // 2) hardware_serial이 없고 같은 IPv4의 새 포트가 있으면 찾는다(v0.1.0 하위 호환)
        assert_eq!(find_updated_connect_addrs(saved, None, &services, Some(saved)), vec!["192.0.2.15:41111"]);
        // 3) 같은 IP라도 다른 hardware_serial로 확인된 기기는 연결하지 않는다
        assert!(find_updated_connect_addrs(saved, Some("TESTSERIAL999"), &services, Some(saved)).is_empty());
        // 4) 이미 실패한 같은 주소는 제외한다
        assert!(find_updated_connect_addrs("192.0.2.25:45200", Some("TESTSERIAL001"), &services, Some("192.0.2.25:45200")).is_empty());
    }

    #[test]
    fn updated_connect_addrs_keep_all_ipv4_candidates_in_order_and_drop_ipv6() {
        // stale 포트가 먼저 나와도 뒤의 후보까지 모두 돌려주고, IPv6 서비스는 제외한다.
        let services = parse_mdns_services(
            "adb-TESTSERIAL001-AbCdEf	_adb-tls-connect._tcp	fe80::1:45000
             adb-TESTSERIAL001-AbCdEf	_adb-tls-connect._tcp	192.0.2.15:45001
             adb-TESTSERIAL001-GhIjKl	_adb-tls-connect._tcp	192.0.2.15:45002
             adb-TESTSERIAL001-GhIjKl	_adb-tls-connect._tcp	192.0.2.15:45002
",
        );
        assert_eq!(
            find_updated_connect_addrs("192.0.2.15:40000", Some("TESTSERIAL001"), &services, Some("192.0.2.15:40000")),
            vec!["192.0.2.15:45001", "192.0.2.15:45002"]
        );
        // 끊긴 `already connected` 경로를 정리한 뒤에는 같은 주소도 다시 후보가 된다(exclude 없음).
        let same = parse_mdns_services("adb-TESTSERIAL001-AbCdEf	_adb-tls-connect._tcp	192.0.2.15:40000
");
        assert_eq!(find_updated_connect_addrs("192.0.2.15:40000", Some("TESTSERIAL001"), &same, None), vec!["192.0.2.15:40000"]);
    }

    #[test]
    fn disconnect_output_variants() {
        assert!(parse_disconnect_output("disconnected 192.168.0.7:41234").is_ok());
        assert!(parse_disconnect_output("disconnected everything").is_err());
        assert!(parse_disconnect_output("error: no such device '192.168.0.7:41234'").unwrap_err().contains("이미"));
    }
}
