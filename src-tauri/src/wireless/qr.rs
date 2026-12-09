//! @file wireless/qr.rs
//! @brief QR 무선 페어링: 랜덤 서비스명 · 비밀번호 · `WIFI:T:ADB` 페이로드 · 로컬 SVG · mDNS 감시 ·
//! pair → connect 파이프라인 · 세션 수명(취소 · 타임아웃 · 앱 종료 시 mDNS 데몬 종료)

use crate::adb::client;
use mdns_sd::{DaemonStatus, Error as MdnsError, IfKind, RecvTimeoutError, ServiceDaemon, ServiceEvent};
use qrcode::QrCode;
use qrcode::render::svg;
use serde::Serialize;
use std::collections::HashMap;
use std::net::{IpAddr, Ipv4Addr, SocketAddrV4};
use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::mpsc;
use tokio::time::Instant;

pub const PAIRING_SERVICE: &str = "_adb-tls-pairing._tcp.local.";
pub const CONNECT_SERVICE: &str = "_adb-tls-connect._tcp.local.";
pub const SERVICE_PREFIX: &str = "ADB_WIFI_MIRU_";
const SERVICE_RANDOM_LEN: usize = 10;
const PASSWORD_LEN: usize = 12;
const MDNS_STOPPED: &str = "mDNS 탐색이 중단되었습니다. 다시 시도하거나 수동 코드 입력을 사용하세요";
const ALPHANUMERIC: &[u8; 62] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";

// ---------------------------------------------------------------------------
// 자격 증명 · 페이로드 · SVG (단위 테스트 대상)
// ---------------------------------------------------------------------------

/// OS CSPRNG 바이트에서 거부 샘플링(248 이상 버림)으로 편향 없이 영숫자를 뽑는다.
pub fn random_alphanumeric(len: usize) -> Result<String, String> {
    let mut out = String::with_capacity(len);
    let mut buf = [0u8; 32];
    while out.len() < len {
        getrandom::fill(&mut buf).map_err(|e| format!("난수 생성 실패: {e}"))?;
        let need = len - out.len();
        out.extend(
            buf.iter()
                .filter(|&&b| b < 248)
                .map(|&b| ALPHANUMERIC[usize::from(b % 62)] as char)
                .take(need),
        );
    }
    Ok(out)
}

/// 영숫자만 쓰므로 `WIFI:` 페이로드와 mDNS 인스턴스 이름에 이스케이프가 필요 없다.
pub struct Credentials {
    pub service_name: String,
    pub password: String,
}

impl Credentials {
    pub fn generate() -> Result<Self, String> {
        Ok(Self {
            service_name: format!("{SERVICE_PREFIX}{}", random_alphanumeric(SERVICE_RANDOM_LEN)?),
            password: random_alphanumeric(PASSWORD_LEN)?,
        })
    }

    /// Android 11+ 무선 디버깅 QR 표준 형식.
    pub fn payload(&self) -> String {
        format!("WIFI:T:ADB;S:{};P:{};;", self.service_name, self.password)
    }
}

pub fn qr_svg(payload: &str) -> Result<String, String> {
    let code = QrCode::new(payload.as_bytes()).map_err(|e| format!("QR 코드 생성 실패: {e}"))?;
    Ok(code
        .render::<svg::Color>()
        .min_dimensions(240, 240)
        .quiet_zone(true)
        .dark_color(svg::Color("#000000"))
        .light_color(svg::Color("#ffffff"))
        .build())
}

// ---------------------------------------------------------------------------
// mDNS 결과 해석 (단위 테스트 대상)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Discovery {
    /// QR 서비스명과 일치하는 페어링 서비스(IP:페어링 포트).
    Pairing(SocketAddrV4),
    /// 연결 서비스(이 IP들 중 하나가 페어링한 폰이면 이 포트로 connect).
    Connect { ips: Vec<Ipv4Addr>, port: u16 },
}

/// 루프백 · 미지정 · 링크 로컬 · 멀티캐스트 · 브로드캐스트를 뺀 IPv4. 사설 대역 우선 · 같은 순위는 주소순.
pub fn usable_ipv4s(addrs: impl IntoIterator<Item = IpAddr>) -> Vec<Ipv4Addr> {
    let mut ips: Vec<Ipv4Addr> = addrs
        .into_iter()
        .filter_map(|ip| match ip {
            IpAddr::V4(v4) => Some(v4),
            IpAddr::V6(_) => None,
        })
        .filter(|ip| !(ip.is_loopback() || ip.is_unspecified() || ip.is_link_local() || ip.is_multicast() || ip.is_broadcast()))
        .collect();
    ips.sort_by_key(|ip| (!ip.is_private(), ip.octets()));
    ips.dedup();
    ips
}

/// `<인스턴스>.<서비스 유형>`의 인스턴스 이름이 QR 서비스명과 같은지(대소문자 무시: DNS 이름 규칙).
pub fn instance_matches(fullname: &str, service_type: &str, service_name: &str) -> bool {
    fullname
        .strip_suffix(service_type)
        .and_then(|rest| rest.strip_suffix('.'))
        .is_some_and(|instance| instance.eq_ignore_ascii_case(service_name))
}

pub fn pairing_target(
    fullname: &str,
    port: u16,
    addrs: impl IntoIterator<Item = IpAddr>,
    service_name: &str,
) -> Option<SocketAddrV4> {
    if port == 0 || !instance_matches(fullname, PAIRING_SERVICE, service_name) {
        return None;
    }
    usable_ipv4s(addrs).first().map(|ip| SocketAddrV4::new(*ip, port))
}

fn to_discovery(event: &ServiceEvent, service_name: &str) -> Option<Discovery> {
    let ServiceEvent::ServiceResolved(svc) = event else {
        return None;
    };
    let addrs = svc.addresses.iter().map(|a| a.to_ip_addr());
    if svc.ty_domain == PAIRING_SERVICE {
        pairing_target(&svc.fullname, svc.port, addrs, service_name).map(Discovery::Pairing)
    } else if svc.ty_domain == CONNECT_SERVICE && svc.port != 0 {
        let ips = usable_ipv4s(addrs);
        (!ips.is_empty()).then_some(Discovery::Connect { ips, port: svc.port })
    } else {
        None
    }
}

// ---------------------------------------------------------------------------
// 파이프라인 (단위 테스트 대상: 탐색 결과 채널 · adb 동작을 주입)
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy)]
pub struct Timing {
    /// 페어링 서비스 대기(mDNS 미수신 시 타임아웃).
    pub pair_wait: Duration,
    /// 페어링 성공 후 같은 IP의 연결 서비스 대기.
    pub connect_wait: Duration,
    /// 페어링 성공 후 adb 서버 내장 mDNS의 자동 연결 확인 기간(이 안에 자동 연결되면 `adb connect` 생략).
    pub auto_connect_wait: Duration,
    /// 자동 연결 확인 간격.
    pub auto_connect_poll: Duration,
}

impl Timing {
    pub const DEFAULT: Self = Self {
        pair_wait: Duration::from_secs(60),
        connect_wait: Duration::from_secs(15),
        auto_connect_wait: Duration::from_secs(3),
        auto_connect_poll: Duration::from_millis(500),
    };
}

/// 파이프라인 태스크가 다른 스레드로 옮겨질 수 있어 반환 Future에 `Send`를 요구한다.
pub trait PairingAdb {
    fn pair(&self, addr: SocketAddrV4, password: &str) -> impl Future<Output = Result<(), String>> + Send;
    fn connect(&self, addr: SocketAddrV4) -> impl Future<Output = Result<(), String>> + Send;
    fn model(&self, serial: &str) -> impl Future<Output = Option<String>> + Send;
    fn hardware_serial(&self, serial: &str) -> impl Future<Output = Option<String>> + Send;
    /// `ip`의 연결 서비스로 adb 서버가 이미 자동 연결한 온라인 시리얼(`…._adb-tls-connect._tcp`)과 `IP:포트`.
    fn auto_connected(&self, ip: Ipv4Addr) -> impl Future<Output = Option<(String, String)>> + Send;
}

/// 번들 adb.exe 실행.
pub struct BundledAdb(pub PathBuf);

impl PairingAdb for BundledAdb {
    async fn pair(&self, addr: SocketAddrV4, password: &str) -> Result<(), String> {
        client::pair(&self.0, &addr.to_string(), password).await
    }
    async fn connect(&self, addr: SocketAddrV4) -> Result<(), String> {
        client::connect(&self.0, &addr.to_string()).await
    }
    async fn model(&self, serial: &str) -> Option<String> {
        client::product_model(&self.0, serial).await
    }
    async fn hardware_serial(&self, serial: &str) -> Option<String> {
        client::hardware_serial(&self.0, serial).await
    }
    async fn auto_connected(&self, ip: Ipv4Addr) -> Option<(String, String)> {
        let services = client::mdns_services(&self.0).await;
        if services.is_empty() {
            return None;
        }
        client::find_auto_connected(&ip.to_string(), &services, &client::device_states(&self.0).await)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Stage {
    Pairing,
    Connecting,
    /// `serial`은 adb 기기 시리얼(자동 연결 시 mDNS 이름), `addr`은 최근 기기에 남길 `IP:포트`.
    Connected { serial: String, addr: String, model: Option<String>, hardware_serial: Option<String> },
    /// 페어링은 됐으나 연결 포트를 못 찾았거나 connect 실패. 수동 탭에서 IP를 채워 이어 간다.
    PairedNeedConnect { ip: Ipv4Addr, message: Option<String> },
    Timeout,
    Error(String),
}

/// `qr:status` 이벤트 본문. 비밀번호는 담지 않는다.
#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
#[serde(rename_all = "camelCase")]
pub struct QrStatus {
    pub session_id: String,
    /// `pairing` · `connecting` · `connected` · `paired_need_connect` · `timeout` · `error`
    pub stage: &'static str,
    pub message: Option<String>,
    pub serial: Option<String>,
    pub ip: Option<String>,
}

impl QrStatus {
    pub fn new(session_id: &str, stage: &Stage) -> Self {
        let (name, message, serial, ip) = match stage {
            Stage::Pairing => ("pairing", None, None, None),
            Stage::Connecting => ("connecting", None, None, None),
            Stage::Connected { serial, .. } => ("connected", None, Some(serial.clone()), None),
            Stage::PairedNeedConnect { ip, message } => ("paired_need_connect", message.clone(), None, Some(ip.to_string())),
            Stage::Timeout => (
                "timeout",
                Some("60초 동안 폰을 찾지 못했습니다. 같은 Wi-Fi인지, Windows 방화벽 알림에서 Miru를 허용했는지 확인하거나 수동 코드 입력을 사용하세요".into()),
                None,
                None,
            ),
            Stage::Error(m) => ("error", Some(m.clone()), None, None),
        };
        Self { session_id: session_id.to_string(), stage: name, message, serial, ip }
    }
}

/// `auto_connect_wait` 동안 `auto_connect_poll` 간격으로 자동 연결 여부를 확인한다(첫 확인은 즉시).
async fn poll_auto_connected(adb: &impl PairingAdb, ip: Ipv4Addr, timing: Timing) -> Option<(String, String)> {
    let deadline = Instant::now() + timing.auto_connect_wait;
    loop {
        if let Some(found) = adb.auto_connected(ip).await {
            return Some(found);
        }
        if Instant::now() + timing.auto_connect_poll > deadline {
            return None;
        }
        tokio::time::sleep(timing.auto_connect_poll).await;
    }
}

async fn wait_connect_port(rx: &mut mpsc::UnboundedReceiver<Discovery>, ip: Ipv4Addr, wait: Duration) -> Option<u16> {
    let deadline = Instant::now() + wait;
    loop {
        match tokio::time::timeout_at(deadline, rx.recv()).await {
            Ok(Some(Discovery::Connect { ips, port })) if ips.contains(&ip) => return Some(port),
            Ok(Some(_)) => {}
            Ok(None) | Err(_) => return None,
        }
    }
}

/// 중간 단계(`Pairing` · `Connecting`)는 `emit`으로 알리고 최종 단계를 돌려준다.
pub async fn run_pipeline(
    rx: &mut mpsc::UnboundedReceiver<Discovery>,
    adb: &impl PairingAdb,
    password: &str,
    timing: Timing,
    emit: &impl Fn(&Stage),
) -> Stage {
    // 페어링 전에 들어온 연결 서비스도 기억한다(무선 디버깅이 이미 켜져 있으면 먼저 광고됨).
    let mut connect_ports: HashMap<Ipv4Addr, u16> = HashMap::new();
    let pair_deadline = Instant::now() + timing.pair_wait;
    let target = loop {
        match tokio::time::timeout_at(pair_deadline, rx.recv()).await {
            Err(_) => return Stage::Timeout,
            Ok(None) => return Stage::Error(MDNS_STOPPED.into()),
            Ok(Some(Discovery::Pairing(addr))) => break addr,
            Ok(Some(Discovery::Connect { ips, port })) => connect_ports.extend(ips.into_iter().map(|ip| (ip, port))),
        }
    };
    emit(&Stage::Pairing);
    if let Err(e) = adb.pair(target, password).await {
        return Stage::Error(e);
    }
    emit(&Stage::Connecting);
    let ip = *target.ip();
    // adb 서버 내장 mDNS가 페어링 직후 자동 연결하면 `adb connect IP:포트`를 더 부르지 않는다(같은 폰 2중 연결 방지).
    if let Some((serial, addr)) = poll_auto_connected(adb, ip, timing).await {
        let model = adb.model(&serial).await;
        let hardware_serial = adb.hardware_serial(&serial).await.or_else(|| {
            serial
                .strip_suffix(&format!(".{}", client::MDNS_CONNECT_TYPE))
                .and_then(client::serialno_from_instance)
                .map(str::to_string)
        });
        return Stage::Connected { serial, addr, model, hardware_serial };
    }
    let port = match connect_ports.get(&ip) {
        Some(&port) => Some(port),
        None => wait_connect_port(rx, ip, timing.connect_wait).await,
    };
    let Some(port) = port else {
        return Stage::PairedNeedConnect { ip, message: None };
    };
    let addr = SocketAddrV4::new(ip, port);
    match adb.connect(addr).await {
        Ok(()) => {
            let serial = addr.to_string();
            let model = adb.model(&serial).await;
            let hardware_serial = adb.hardware_serial(&serial).await;
            Stage::Connected { addr: serial.clone(), serial, model, hardware_serial }
        }
        Err(e) => Stage::PairedNeedConnect { ip, message: Some(e) },
    }
}

/// mDNS 데몬 이벤트를 `Discovery`로 바꿔 넘긴다. 데몬이 종료되면 두 수신 채널이 닫혀 끝난다.
async fn forward_events(
    pair_rx: mdns_sd::Receiver<ServiceEvent>,
    conn_rx: mdns_sd::Receiver<ServiceEvent>,
    service_name: String,
    tx: mpsc::UnboundedSender<Discovery>,
) {
    let (mut pair_open, mut conn_open) = (true, true);
    while pair_open || conn_open {
        let event = tokio::select! {
            r = pair_rx.recv_async(), if pair_open => r.map_err(|_| pair_open = false),
            r = conn_rx.recv_async(), if conn_open => r.map_err(|_| conn_open = false),
        };
        if let Some(found) = event.ok().and_then(|e| to_discovery(&e, &service_name)) {
            if tx.send(found).is_err() {
                return;
            }
        }
    }
}

// ---------------------------------------------------------------------------
// 세션 수명
// ---------------------------------------------------------------------------

/// 종료 명령을 보내고 데몬 스레드의 `Shutdown` 응답을 최대 1초 기다린다. 이미 종료됐으면 `true`.
pub fn shutdown_daemon(daemon: &ServiceDaemon) -> bool {
    for _ in 0..50 {
        match daemon.shutdown() {
            Ok(rx) => {
                return matches!(
                    rx.recv_timeout(Duration::from_secs(1)),
                    Ok(DaemonStatus::Shutdown) | Err(RecvTimeoutError::Disconnected)
                );
            }
            Err(MdnsError::Again) => std::thread::sleep(Duration::from_millis(10)),
            Err(_) => return true,
        }
    }
    false
}

struct Session {
    id: String,
    daemon: ServiceDaemon,
    task: tauri::async_runtime::JoinHandle<()>,
}

impl Session {
    /// 파이프라인 태스크를 중단(진행 중 adb 자식은 `kill_on_drop`으로 종료)하고 데몬을 종료한다.
    fn stop(self) -> bool {
        self.task.abort();
        shutdown_daemon(&self.daemon)
    }
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct StartedPairing {
    pub session_id: String,
    pub qr_svg: String,
    pub timeout_sec: u64,
}

/// 동시에 하나의 QR 세션만 유지한다.
#[derive(Default)]
pub struct PairingManager {
    current: Arc<Mutex<Option<Session>>>,
    /// `start` 전체 직렬화. 동시 호출 2건이 서로의 세션을 덮어써 이전 세션이 남는 경합을 막는다.
    /// `current`는 동기 종료 경로(`shutdown`)에서도 쓰므로 별도 비동기 잠금으로 둔다.
    start_gate: tokio::sync::Mutex<()>,
}

impl PairingManager {
    /// 진행 중 세션을 먼저 정리하고 새 세션을 시작한다. `on_status(세션 ID, 단계)`는 중간 단계마다,
    /// 최종 단계는 데몬 종료 뒤 한 번 호출된다. 취소된 세션은 최종 단계를 알리지 않는다.
    pub async fn start<A, F>(&self, adb: A, timing: Timing, on_status: F) -> Result<StartedPairing, String>
    where
        A: PairingAdb + Send + Sync + 'static,
        F: Fn(&str, &Stage) + Send + Sync + 'static,
    {
        let _gate = self.start_gate.lock().await;
        self.shutdown();
        let creds = Credentials::generate()?;
        let qr_svg = qr_svg(&creds.payload())?;
        let session_id = random_alphanumeric(16)?;
        let daemon = ServiceDaemon::new().map_err(|e| format!("mDNS 탐색을 시작하지 못했습니다(UDP 5353): {e}"))?;
        // 페어링 · 연결은 IPv4만 쓴다. IPv6 인터페이스 질의는 생략한다.
        let _ = daemon.disable_interface(IfKind::IPv6);
        let browsed = daemon.browse(PAIRING_SERVICE).and_then(|p| daemon.browse(CONNECT_SERVICE).map(|c| (p, c)));
        let (pair_rx, conn_rx) = match browsed {
            Ok(rx) => rx,
            Err(e) => {
                shutdown_daemon(&daemon);
                return Err(format!("mDNS 탐색을 시작하지 못했습니다: {e}"));
            }
        };

        // 태스크가 즉시 끝나도 세션 등록 뒤에 정리하도록 등록까지 잠금을 쥔다.
        let mut slot = self.current.lock().unwrap();
        let current = Arc::clone(&self.current);
        let id = session_id.clone();
        let task_daemon = daemon.clone();
        let task = tauri::async_runtime::spawn(async move {
            let (tx, mut rx) = mpsc::unbounded_channel();
            let emit = |stage: &Stage| on_status(&id, stage);
            let forward = forward_events(pair_rx, conn_rx, creds.service_name.clone(), tx);
            let pipeline = run_pipeline(&mut rx, &adb, &creds.password, timing, &emit);
            tokio::pin!(pipeline);
            let final_stage = tokio::select! {
                biased;
                stage = &mut pipeline => stage,
                () = forward => pipeline.as_mut().await,
            };
            let mine = {
                let mut cur = current.lock().unwrap();
                if cur.as_ref().is_some_and(|s| s.id == id) { cur.take() } else { None }
            };
            drop(mine);
            shutdown_daemon(&task_daemon);
            emit(&final_stage);
        });
        // 직렬화로 비어 있어야 하나, 남은 세션이 있으면 잠금 해제 뒤 확실히 정리한다.
        let replaced = slot.replace(Session { id: session_id.clone(), daemon, task });
        drop(slot);
        if let Some(old) = replaced {
            old.stop();
        }
        Ok(StartedPairing { session_id, qr_svg, timeout_sec: timing.pair_wait.as_secs() })
    }

    /// 해당 세션이 진행 중이면 정리하고 `true`. 이미 끝났거나 다른 세션이면 `false`.
    pub fn cancel(&self, session_id: &str) -> bool {
        let session = {
            let mut cur = self.current.lock().unwrap();
            if cur.as_ref().is_some_and(|s| s.id == session_id) { cur.take() } else { None }
        };
        session.map(Session::stop).is_some()
    }

    /// 진행 중 세션 정리(새 세션 시작 · 앱 종료). 데몬 종료 확인 여부를 돌려준다(세션 없으면 `true`).
    pub fn shutdown(&self) -> bool {
        let session = self.current.lock().unwrap().take();
        session.map_or(true, Session::stop)
    }

    #[cfg(test)]
    fn active_id(&self) -> Option<String> {
        self.current.lock().unwrap().as_ref().map(|s| s.id.clone())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::Ipv6Addr;

    #[test]
    fn credentials_and_payload_format() {
        let c = Credentials::generate().unwrap();
        let rand_part = c.service_name.strip_prefix(SERVICE_PREFIX).unwrap();
        assert_eq!(rand_part.len(), 10);
        assert!(rand_part.chars().all(|ch| ch.is_ascii_alphanumeric()));
        assert_eq!(c.password.len(), 12);
        assert!(c.password.chars().all(|ch| ch.is_ascii_alphanumeric()));
        assert_eq!(c.payload(), format!("WIFI:T:ADB;S:{};P:{};;", c.service_name, c.password));
        let other = Credentials::generate().unwrap();
        assert_ne!(c.service_name, other.service_name);
        assert_ne!(c.password, other.password);
    }

    #[test]
    fn random_alphanumeric_covers_alphabet_without_other_chars() {
        let s = random_alphanumeric(5000).unwrap();
        assert_eq!(s.len(), 5000);
        assert!(s.chars().all(|ch| ch.is_ascii_alphanumeric()));
        let distinct: std::collections::HashSet<char> = s.chars().collect();
        assert_eq!(distinct.len(), 62);
    }

    #[test]
    fn svg_is_local_square_with_white_background() {
        let svg = qr_svg("WIFI:T:ADB;S:ADB_WIFI_MIRU_abcdefghij;P:ABCDEFGHIJKL;;").unwrap();
        assert!(svg.starts_with("<?xml"));
        assert!(svg.contains("<svg") && svg.trim_end().ends_with("</svg>"));
        assert!(svg.contains("#ffffff") && svg.contains("#000000"));
        assert!(!svg.contains("http://") || svg.contains("http://www.w3.org/2000/svg"));
        assert!(!svg.contains("https://"));
    }

    #[test]
    fn ipv4_selection_prefers_private_and_skips_unusable() {
        let addrs = [
            IpAddr::V6(Ipv6Addr::LOCALHOST),
            IpAddr::V4(Ipv4Addr::LOCALHOST),
            IpAddr::V4(Ipv4Addr::new(169, 254, 3, 4)),
            IpAddr::V4(Ipv4Addr::new(100, 64, 0, 9)),
            IpAddr::V4(Ipv4Addr::new(192, 168, 0, 7)),
            "fe80::1".parse().unwrap(),
        ];
        assert_eq!(usable_ipv4s(addrs), vec![Ipv4Addr::new(192, 168, 0, 7), Ipv4Addr::new(100, 64, 0, 9)]);
        assert!(usable_ipv4s([IpAddr::V6(Ipv6Addr::LOCALHOST), IpAddr::V4(Ipv4Addr::LOCALHOST)]).is_empty());
    }

    #[test]
    fn pairing_service_name_must_match_exactly() {
        let name = "ADB_WIFI_MIRU_Ab3dE6gH9j";
        let ip = [IpAddr::V4(Ipv4Addr::new(192, 168, 0, 7))];
        let full = format!("{name}.{PAIRING_SERVICE}");
        assert_eq!(pairing_target(&full, 37011, ip, name), Some("192.168.0.7:37011".parse().unwrap()));
        // 대소문자만 다른 경우는 DNS 규칙상 같은 이름
        assert!(pairing_target(&full.to_lowercase(), 37011, ip, name).is_some());
        // 다른 세션 · 접두 일치 · 다른 서비스 유형 · 포트 0 · IPv6만 있는 경우 거부
        assert!(pairing_target(&format!("ADB_WIFI_MIRU_zzzzzzzzzz.{PAIRING_SERVICE}"), 37011, ip, name).is_none());
        assert!(pairing_target(&format!("{name}x.{PAIRING_SERVICE}"), 37011, ip, name).is_none());
        assert!(pairing_target(&format!("{name}.{CONNECT_SERVICE}"), 37011, ip, name).is_none());
        assert!(pairing_target(&full, 0, ip, name).is_none());
        assert!(pairing_target(&full, 37011, [IpAddr::V6(Ipv6Addr::LOCALHOST)], name).is_none());
    }

    // ---- 파이프라인 상태 전이 (가짜 adb · 채널 주입, 네트워크 없음) ----

    #[derive(Default)]
    struct FakeAdb {
        pair_result: Option<String>,
        connect_result: Option<String>,
        calls: Mutex<Vec<String>>,
        /// `auto_connected`가 이 횟수째 확인부터 돌려줄 값(자동 연결 지연 모사). `None`이면 자동 연결 없음.
        auto: Option<(usize, (String, String))>,
        auto_checks: Mutex<usize>,
    }

    impl PairingAdb for FakeAdb {
        async fn pair(&self, addr: SocketAddrV4, password: &str) -> Result<(), String> {
            self.calls.lock().unwrap().push(format!("pair {addr} {password}"));
            self.pair_result.clone().map_or(Ok(()), Err)
        }
        async fn connect(&self, addr: SocketAddrV4) -> Result<(), String> {
            self.calls.lock().unwrap().push(format!("connect {addr}"));
            self.connect_result.clone().map_or(Ok(()), Err)
        }
        async fn model(&self, _serial: &str) -> Option<String> {
            Some("DemoPhone".into())
        }
        async fn hardware_serial(&self, _serial: &str) -> Option<String> {
            Some("TESTSERIAL001".into())
        }
        async fn auto_connected(&self, _ip: Ipv4Addr) -> Option<(String, String)> {
            let mut n = self.auto_checks.lock().unwrap();
            *n += 1;
            self.auto.as_ref().filter(|(from, _)| *n >= *from).map(|(_, found)| found.clone())
        }
    }

    const FAST: Timing = Timing {
        pair_wait: Duration::from_millis(300),
        connect_wait: Duration::from_millis(200),
        auto_connect_wait: Duration::from_millis(60),
        auto_connect_poll: Duration::from_millis(10),
    };
    const PHONE: Ipv4Addr = Ipv4Addr::new(192, 168, 0, 7);

    async fn run(adb: &FakeAdb, events: Vec<Discovery>, close: bool) -> (Stage, Vec<Stage>) {
        let (tx, mut rx) = mpsc::unbounded_channel();
        events.into_iter().for_each(|e| tx.send(e).unwrap());
        let keep = (!close).then_some(tx);
        let seen = Mutex::new(Vec::new());
        let stage = run_pipeline(&mut rx, adb, "PW12charsXYZ", FAST, &|s: &Stage| seen.lock().unwrap().push(s.clone())).await;
        drop(keep);
        (stage, seen.into_inner().unwrap())
    }

    #[tokio::test]
    async fn connect_port_seen_before_pairing_connects() {
        let adb = FakeAdb::default();
        let events = vec![
            Discovery::Connect { ips: vec![Ipv4Addr::new(192, 168, 0, 99)], port: 1111 },
            Discovery::Connect { ips: vec![PHONE], port: 41234 },
            Discovery::Pairing(SocketAddrV4::new(PHONE, 37011)),
        ];
        let (stage, seen) = run(&adb, events, false).await;
        assert_eq!(
            stage,
            Stage::Connected {
                serial: "192.168.0.7:41234".into(),
                addr: "192.168.0.7:41234".into(),
                model: Some("DemoPhone".into()),
                hardware_serial: Some("TESTSERIAL001".into()),
            }
        );
        assert!(*adb.auto_checks.lock().unwrap() >= 2, "자동 연결 확인 기간 동안 반복 확인");
        assert_eq!(seen, vec![Stage::Pairing, Stage::Connecting]);
        let calls = adb.calls.lock().unwrap();
        assert_eq!(*calls, vec!["pair 192.168.0.7:37011 PW12charsXYZ", "connect 192.168.0.7:41234"]);
    }

    const AUTO_SERIAL: &str = "adb-TESTSERIAL001-AbCdEf._adb-tls-connect._tcp";

    #[tokio::test]
    async fn adb_auto_connect_after_pair_skips_duplicate_connect() {
        // 페어링 직후 adb 서버가 mDNS로 자동 연결(3번째 확인에서 관측) → `adb connect` 미호출 · 최근 기기는 IP:포트
        let adb = FakeAdb { auto: Some((3, (AUTO_SERIAL.into(), "192.168.0.7:41234".into()))), ..FakeAdb::default() };
        let events = vec![Discovery::Connect { ips: vec![PHONE], port: 41234 }, Discovery::Pairing(SocketAddrV4::new(PHONE, 37011))];
        let (stage, seen) = run(&adb, events, false).await;
        assert_eq!(
            stage,
            Stage::Connected {
                serial: AUTO_SERIAL.into(),
                addr: "192.168.0.7:41234".into(),
                model: Some("DemoPhone".into()),
                hardware_serial: Some("TESTSERIAL001".into()),
            }
        );
        assert_eq!(seen, vec![Stage::Pairing, Stage::Connecting]);
        assert_eq!(*adb.calls.lock().unwrap(), vec!["pair 192.168.0.7:37011 PW12charsXYZ"]);
        assert_eq!(*adb.auto_checks.lock().unwrap(), 3);
        let status = QrStatus::new("s", &stage);
        assert_eq!((status.stage, status.serial.as_deref()), ("connected", Some(AUTO_SERIAL)));
    }

    #[tokio::test]
    async fn auto_connect_found_without_connect_service_still_connects() {
        // 우리 mDNS가 연결 서비스를 못 받아도 adb 자동 연결이 확인되면 완료
        let adb = FakeAdb { auto: Some((1, (AUTO_SERIAL.into(), "192.168.0.7:41234".into()))), ..FakeAdb::default() };
        let (stage, _) = run(&adb, vec![Discovery::Pairing(SocketAddrV4::new(PHONE, 37011))], false).await;
        assert!(matches!(stage, Stage::Connected { ref serial, .. } if serial == AUTO_SERIAL));
        assert_eq!(adb.calls.lock().unwrap().len(), 1);
    }

    #[tokio::test]
    async fn connect_port_after_pairing_and_other_ip_ignored() {
        let adb = FakeAdb::default();
        let events = vec![
            Discovery::Pairing(SocketAddrV4::new(PHONE, 37011)),
            Discovery::Connect { ips: vec![Ipv4Addr::new(10, 0, 0, 2)], port: 2222 },
            Discovery::Connect { ips: vec![PHONE], port: 40001 },
        ];
        let (stage, _) = run(&adb, events, false).await;
        assert!(matches!(stage, Stage::Connected { ref serial, .. } if serial == "192.168.0.7:40001"));
    }

    #[tokio::test]
    async fn no_connect_port_within_wait_needs_manual_connect() {
        let adb = FakeAdb::default();
        let started = Instant::now();
        let (stage, seen) = run(&adb, vec![Discovery::Pairing(SocketAddrV4::new(PHONE, 37011))], false).await;
        assert_eq!(stage, Stage::PairedNeedConnect { ip: PHONE, message: None });
        assert_eq!(seen, vec![Stage::Pairing, Stage::Connecting]);
        assert!(started.elapsed() >= FAST.connect_wait);
        assert_eq!(QrStatus::new("s", &stage).ip.as_deref(), Some("192.168.0.7"));
    }

    #[tokio::test]
    async fn no_pairing_service_times_out_without_adb_calls() {
        let adb = FakeAdb::default();
        let started = Instant::now();
        let (stage, seen) = run(&adb, vec![Discovery::Connect { ips: vec![PHONE], port: 1 }], false).await;
        assert_eq!(stage, Stage::Timeout);
        assert!(seen.is_empty());
        assert!(started.elapsed() >= FAST.pair_wait);
        assert!(adb.calls.lock().unwrap().is_empty());
        assert_eq!(QrStatus::new("s", &stage).stage, "timeout");
    }

    #[tokio::test]
    async fn pair_failure_is_error_and_status_hides_password() {
        let adb = FakeAdb { pair_result: Some("페어링 코드가 틀렸거나 연결이 끊어졌습니다".into()), ..FakeAdb::default() };
        let (stage, seen) = run(&adb, vec![Discovery::Pairing(SocketAddrV4::new(PHONE, 37011))], false).await;
        assert!(matches!(stage, Stage::Error(_)));
        assert_eq!(seen, vec![Stage::Pairing]);
        let json = serde_json::to_string(&QrStatus::new("s", &stage)).unwrap();
        assert!(!json.contains("PW12charsXYZ"));
        assert!(json.contains("\"sessionId\":\"s\""));
    }

    #[tokio::test]
    async fn connect_failure_falls_back_to_manual_with_message() {
        let adb = FakeAdb { connect_result: Some("연결 실패".into()), ..FakeAdb::default() };
        let events = vec![Discovery::Connect { ips: vec![PHONE], port: 41234 }, Discovery::Pairing(SocketAddrV4::new(PHONE, 37011))];
        let (stage, _) = run(&adb, events, false).await;
        assert_eq!(stage, Stage::PairedNeedConnect { ip: PHONE, message: Some("연결 실패".into()) });
    }

    #[tokio::test]
    async fn closed_discovery_channel_is_error() {
        let adb = FakeAdb::default();
        let (stage, _) = run(&adb, vec![], true).await;
        assert_eq!(stage, Stage::Error(MDNS_STOPPED.into()));
    }

    /// `pair`가 끝나지 않는 adb. 취소로 Future가 버려지면 `dropped`가 켜진다(`kill_on_drop` 대응 확인).
    struct HangingAdb {
        dropped: Arc<std::sync::atomic::AtomicBool>,
    }

    struct DropFlag(Arc<std::sync::atomic::AtomicBool>);

    impl Drop for DropFlag {
        fn drop(&mut self) {
            self.0.store(true, std::sync::atomic::Ordering::SeqCst);
        }
    }

    impl PairingAdb for HangingAdb {
        async fn pair(&self, _: SocketAddrV4, _: &str) -> Result<(), String> {
            let _guard = DropFlag(Arc::clone(&self.dropped));
            std::future::pending::<()>().await;
            Ok(())
        }
        async fn connect(&self, _: SocketAddrV4) -> Result<(), String> {
            Ok(())
        }
        async fn model(&self, _: &str) -> Option<String> {
            None
        }
        async fn hardware_serial(&self, _: &str) -> Option<String> {
            None
        }
        async fn auto_connected(&self, _: Ipv4Addr) -> Option<(String, String)> {
            None
        }
    }

    #[tokio::test]
    async fn cancel_during_pairing_drops_adb_and_emits_no_final_stage() {
        let dropped = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let seen: Arc<Mutex<Vec<Stage>>> = Arc::default();
        let (tx, mut rx) = mpsc::unbounded_channel();
        tx.send(Discovery::Pairing(SocketAddrV4::new(PHONE, 37011))).unwrap();
        let adb = HangingAdb { dropped: Arc::clone(&dropped) };
        let task = {
            let seen = Arc::clone(&seen);
            tokio::spawn(async move {
                let emit = |s: &Stage| seen.lock().unwrap().push(s.clone());
                let stage = run_pipeline(&mut rx, &adb, "PW12charsXYZ", Timing::DEFAULT, &emit).await;
                emit(&stage);
                drop(tx);
            })
        };
        for _ in 0..200 {
            if !seen.lock().unwrap().is_empty() {
                break;
            }
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
        assert!(!seen.lock().unwrap().is_empty(), "pairing 단계 미진입");
        task.abort();
        let result = task.await;
        assert!(result.unwrap_err().is_cancelled());
        assert!(dropped.load(std::sync::atomic::Ordering::SeqCst), "진행 중 adb Future 미해제");
        assert_eq!(*seen.lock().unwrap(), vec![Stage::Pairing], "취소 후 최종 단계 발행");
    }

    // ---- 실제 mdns-sd 데몬 (UDP 5353 바인딩 · 로컬 망 질의 송신) ----

    struct UnreachableAdb;

    impl PairingAdb for UnreachableAdb {
        async fn pair(&self, _: SocketAddrV4, _: &str) -> Result<(), String> {
            Err("시험용".into())
        }
        async fn connect(&self, _: SocketAddrV4) -> Result<(), String> {
            Err("시험용".into())
        }
        async fn model(&self, _: &str) -> Option<String> {
            None
        }
        async fn hardware_serial(&self, _: &str) -> Option<String> {
            None
        }
        async fn auto_connected(&self, _: Ipv4Addr) -> Option<(String, String)> {
            None
        }
    }

    #[test]
    #[ignore = "UDP 5353 바인딩 시 Windows 방화벽 경고 창 가능: 소유자 확인 시점에 --ignored로 실행"]
    fn real_mdns_daemon_starts_browses_and_shuts_down() {
        let daemon = ServiceDaemon::new().expect("daemon");
        daemon.disable_interface(IfKind::IPv6).unwrap();
        let pair_rx = daemon.browse(PAIRING_SERVICE).unwrap();
        let conn_rx = daemon.browse(CONNECT_SERVICE).unwrap();
        if let Ok(DaemonStatus::Running(state)) = daemon.status().unwrap().recv_timeout(Duration::from_secs(1)) {
            let v4 = state.ipv4_socket();
            println!("mdns ipv4 bound={} error={:?}", v4.is_bound(), v4.bind_error());
            for intf in state.enabled_intfs() {
                if let Some(m) = intf.ipv4() {
                    println!("mdns intf {} joined={} error={:?}", intf.name(), m.is_joined(), m.join_error());
                }
            }
            assert!(v4.is_bound(), "IPv4 소켓 바인딩 실패: {:?}", v4.bind_error());
        }
        assert!(shutdown_daemon(&daemon));
        // 데몬 스레드 종료 후 이벤트 채널은 남은 이벤트를 비운 뒤 닫힌다.
        for rx in [pair_rx, conn_rx] {
            let closed = (0..1000).any(|_| matches!(rx.recv_timeout(Duration::from_millis(10)), Err(RecvTimeoutError::Disconnected)));
            assert!(closed, "브라우징 채널이 닫히지 않음");
        }
        assert!(daemon.browse(PAIRING_SERVICE).is_err());
        // 두 번째 종료 호출도 패닉 없이 종료로 판정
        assert!(shutdown_daemon(&daemon));
    }

    #[test]
    #[ignore = "UDP 5353 바인딩 시 Windows 방화벽 경고 창 가능: 소유자 확인 시점에 --ignored로 실행"]
    fn real_mdns_session_timeout_cancel_and_restart() {
        let statuses: Arc<Mutex<Vec<QrStatus>>> = Arc::default();
        let manager = PairingManager::default();
        let fast = Timing { pair_wait: Duration::from_millis(500), connect_wait: Duration::from_millis(100), ..Timing::DEFAULT };
        let sink = {
            let statuses = Arc::clone(&statuses);
            move || {
                let statuses = Arc::clone(&statuses);
                move |id: &str, s: &Stage| statuses.lock().unwrap().push(QrStatus::new(id, s))
            }
        };

        // 1) 타임아웃: 최종 `timeout` 1회 · 세션 정리
        let start = |timing: Timing| tauri::async_runtime::block_on(manager.start(UnreachableAdb, timing, sink()));
        let first = start(fast).unwrap();
        assert_eq!(first.timeout_sec, 0);
        let done = (0..300).any(|_| {
            std::thread::sleep(Duration::from_millis(10));
            !statuses.lock().unwrap().is_empty()
        });
        assert!(done, "타임아웃 상태 미수신");
        let got = statuses.lock().unwrap().clone();
        assert_eq!(got.len(), 1);
        assert_eq!((got[0].session_id.as_str(), got[0].stage), (first.session_id.as_str(), "timeout"));
        assert_eq!(manager.active_id(), None);
        assert!(!manager.cancel(&first.session_id));

        // 2) 새 세션 시작 시 진행 중 세션 교체 · 취소 시 최종 상태 미발행
        let slow = Timing { pair_wait: Duration::from_secs(30), connect_wait: Duration::from_secs(1), ..Timing::DEFAULT };
        let a = start(slow).unwrap();
        let b = start(slow).unwrap();
        assert_ne!(a.session_id, b.session_id);
        assert_eq!(manager.active_id().as_deref(), Some(b.session_id.as_str()));
        assert!(!manager.cancel(&a.session_id));
        assert!(manager.cancel(&b.session_id));
        assert_eq!(manager.active_id(), None);
        std::thread::sleep(Duration::from_millis(300));
        assert_eq!(statuses.lock().unwrap().len(), 1, "취소된 세션이 상태를 발행함");

        // 3) 앱 종료 경로
        start(slow).unwrap();
        assert!(manager.shutdown());
        assert_eq!(manager.active_id(), None);
    }

    /// 동시 시작 2건(멀티스레드 런타임 병렬 실행): 세션은 1개만 남고, 밀려난 세션은 정리되어 최종 상태를 발행하지 않아야 한다.
    /// 정리되지 않은 세션은 `pair_wait` 뒤 `timeout`을 발행하므로 남은 상태 수로 판별한다.
    #[test]
    #[ignore = "UDP 5353 바인딩 시 Windows 방화벽 경고 창 가능: 소유자 확인 시점에 --ignored로 실행"]
    fn real_mdns_concurrent_starts_leave_single_session() {
        let statuses: Arc<Mutex<Vec<QrStatus>>> = Arc::default();
        let manager = Arc::new(PairingManager::default());
        let short = Timing { pair_wait: Duration::from_millis(500), connect_wait: Duration::from_millis(100), ..Timing::DEFAULT };
        let spawn_start = || {
            let manager = Arc::clone(&manager);
            let statuses = Arc::clone(&statuses);
            tauri::async_runtime::spawn(async move {
                let sink = move |id: &str, s: &Stage| statuses.lock().unwrap().push(QrStatus::new(id, s));
                manager.start(UnreachableAdb, short, sink).await
            })
        };
        let (a, b) = (spawn_start(), spawn_start());
        let (a, b) = tauri::async_runtime::block_on(async { (a.await.unwrap().unwrap(), b.await.unwrap().unwrap()) });
        assert_ne!(a.session_id, b.session_id);
        let active = manager.active_id().expect("남은 세션 없음");
        assert!(active == a.session_id || active == b.session_id);
        assert!(manager.cancel(&active));
        assert_eq!(manager.active_id(), None);
        std::thread::sleep(Duration::from_millis(1200));
        assert!(statuses.lock().unwrap().is_empty(), "정리되지 않은 세션이 상태를 발행함");
    }
}
