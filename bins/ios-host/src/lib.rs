#![allow(unsafe_code, reason = "the exported C ABI is called by PacketTunnel")]

use std::ffi::{CStr, c_char, c_void};
use std::net::{IpAddr, SocketAddr};
use std::os::fd::{FromRawFd, OwnedFd};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex, OnceLock, mpsc};

use async_trait::async_trait;
use concord_api::{Control, ControlOptions, EventBus};
use concord_common::sync::lock;
use concord_common::{FlowKey, ProcessInfo, RawSocket};
use concord_engine::{Engine, EngineConfig, HostProfile};
use concord_ffi::{Deliver, Hub, Receiver, Release};
use concord_platform::{InterfaceInfo, Platform, Protection};
use concord_rpc::Server;
use tokio::runtime::{Builder, Runtime};
use tokio_util::sync::CancellationToken;

#[derive(Default)]
struct IosPlatform {
    physical_interface: Mutex<Option<Arc<str>>>,
    system_dns: Mutex<Vec<SocketAddr>>,
}

#[async_trait]
impl Platform for IosPlatform {
    fn protect(&self, _socket: RawSocket) -> Protection {
        Protection::Protected
    }

    async fn find_owner(&self, _flow: &FlowKey) -> Option<ProcessInfo> {
        None
    }

    fn default_interface(&self) -> Option<InterfaceInfo> {
        let name = lock(&self.physical_interface).clone()?;
        concord_platform::interface_by_name(&name)
    }

    fn system_dns(&self) -> Option<Vec<std::net::SocketAddr>> {
        Some(lock(&self.system_dns).clone())
    }
}

struct Core {
    runtime: Runtime,
    control: Arc<Control>,
    platform: Arc<IosPlatform>,
    _hub: Arc<Hub>,
}

static NEXT_SESSION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);
type Sessions = Mutex<std::collections::HashMap<u64, (Arc<Hub>, u64)>>;
static SESSIONS: OnceLock<Sessions> = OnceLock::new();

fn sessions() -> &'static Sessions {
    SESSIONS.get_or_init(|| Mutex::new(std::collections::HashMap::new()))
}

struct IosReceiver {
    deliver: Deliver,
    release: Option<Release>,
    context: *mut c_void,
}

// SAFETY: open requires thread-safe callbacks and a context valid across worker threads.
unsafe impl Send for IosReceiver {}

impl Receiver for IosReceiver {
    fn deliver(&mut self, message: Vec<u8>) -> bool {
        // SAFETY: the receiver retains the context and message outlives this synchronous call.
        unsafe { (self.deliver)(self.context, message.as_ptr(), message.len()) }
    }
}

impl Drop for IosReceiver {
    fn drop(&mut self) {
        if let Some(release) = self.release {
            // SAFETY: drop runs once, after the last delivery to this receiver.
            unsafe { release(self.context) }
        }
    }
}

static CORE: OnceLock<Mutex<Option<Arc<Core>>>> = OnceLock::new();

fn start() -> std::io::Result<Arc<Core>> {
    concord_platform::ignore_sigpipe();
    let workers = concord_platform::assignable_cpus().map_or(1, |count| count.get());
    let runtime = Builder::new_multi_thread()
        .worker_threads(workers)
        .thread_name("concord")
        .enable_all()
        .build()?;
    let entered = runtime.enter();
    let bus = EventBus::new();
    let platform = Arc::new(IosPlatform::default());
    let mut host = HostProfile::ios();
    host.mitm = true;
    let engine = Engine::new(EngineConfig {
        sink: bus.clone(),
        host,
        platform: platform.clone(),
    });
    let control = Control::new(
        engine,
        bus.clone(),
        ControlOptions {
            privileged: false,
            capabilities: vec!["tun.inherited".into()],
            build: env!("CARGO_PKG_VERSION").into(),
            profile_controller: false,
        },
    );
    let server = Arc::new(Server::new(control.clone()));
    runtime.spawn(concord_controller::serve(
        control.clone(),
        CancellationToken::new(),
    ));
    drop(entered);
    let hub = Hub::new(runtime.handle().clone(), server);
    let subscriber = tracing_subscriber::fmt()
        .with_target(false)
        .with_ansi(false)
        .with_max_level(tracing::Level::INFO)
        .with_writer(std::io::stderr)
        .finish();
    if let Err(error) = tracing::subscriber::set_global_default(subscriber) {
        eprintln!("[Concord] tracing subscriber unavailable: {error}");
    }
    tracing::info!("[Concord] runtime started workers={workers}");
    Ok(Arc::new(Core {
        runtime,
        control,
        platform,
        _hub: hub,
    }))
}

fn ensure_core() -> std::io::Result<Arc<Core>> {
    let slot = CORE.get_or_init(|| Mutex::new(None));
    let mut core = lock(slot);
    if let Some(started) = core.as_ref() {
        return Ok(started.clone());
    }
    let started = start()?;
    *core = Some(started.clone());
    Ok(started)
}

#[unsafe(no_mangle)]
pub extern "C" fn concord_ios_start() -> i32 {
    let started = catch_unwind(AssertUnwindSafe(|| ensure_core().is_ok()));
    if started.unwrap_or(false) { 0 } else { -1 }
}

#[unsafe(no_mangle)]
pub extern "C" fn concord_ios_shutdown() -> i32 {
    let stopped = catch_unwind(AssertUnwindSafe(|| {
        let Some(slot) = CORE.get() else {
            return true;
        };
        let Some(core) = lock(slot).take() else {
            return true;
        };
        let closed = std::mem::take(&mut *lock(sessions()));
        for (_, (hub, session)) in closed {
            hub.close(session);
        }
        let (done, wait) = mpsc::sync_channel(1);
        let control = core.control.clone();
        core.runtime.spawn(async move {
            control.shutdown().await;
            let _ = done.send(());
        });
        wait.recv().is_ok()
    }));
    if stopped.unwrap_or(false) { 0 } else { -1 }
}

#[unsafe(no_mangle)]
/// Sets the physical interface used by auto-detect. An empty name clears it.
///
/// # Safety
/// `name` must point to a valid NUL-terminated C string for the duration of the call.
pub unsafe extern "C" fn concord_ios_set_interface(name: *const c_char) -> i32 {
    let updated = catch_unwind(AssertUnwindSafe(|| {
        if name.is_null() {
            return false;
        }
        // SAFETY: the caller passes a valid NUL-terminated string for this call.
        let Ok(name) = (unsafe { CStr::from_ptr(name) }).to_str() else {
            return false;
        };
        let Some(core) = CORE.get().and_then(|slot| lock(slot).clone()) else {
            return false;
        };
        if name.is_empty() {
            let changed = lock(&core.platform.physical_interface).take().is_some();
            if changed {
                tracing::info!("[Concord] physical interface cleared");
                core.control.engine().network_changed();
            }
            return true;
        }
        if concord_platform::interface_by_name(name).is_none() {
            return false;
        }
        #[cfg(target_os = "ios")]
        concord_tsnet::ios::set_default_interface(name);
        let next: Arc<str> = name.into();
        let changed = {
            let mut selected = lock(&core.platform.physical_interface);
            if selected.as_deref() == Some(name) {
                false
            } else {
                *selected = Some(next);
                true
            }
        };
        if changed {
            tracing::info!("[Concord] physical interface={name}");
            core.control.engine().network_changed();
        }
        true
    }));
    if updated.unwrap_or(false) { 0 } else { -1 }
}

#[unsafe(no_mangle)]
/// Sets the physical network's DNS servers as a comma-separated list.
///
/// # Safety
/// `servers` must point to a valid NUL-terminated C string for the duration of the call.
pub unsafe extern "C" fn concord_ios_set_dns_servers(servers: *const c_char) -> i32 {
    let updated = catch_unwind(AssertUnwindSafe(|| {
        if servers.is_null() {
            return false;
        }
        // SAFETY: the caller passes a valid NUL-terminated string for this call.
        let Ok(servers) = (unsafe { CStr::from_ptr(servers) }).to_str() else {
            return false;
        };
        let mut parsed = Vec::new();
        for value in servers
            .split(',')
            .map(str::trim)
            .filter(|value| !value.is_empty())
        {
            if let Ok(address) = value.parse::<SocketAddr>() {
                parsed.push(address);
            } else if let Ok(address) = value.parse::<IpAddr>() {
                parsed.push(SocketAddr::new(address, 53));
            } else {
                return false;
            }
        }
        if parsed.is_empty() {
            return false;
        }
        let Some(core) = CORE.get().and_then(|slot| lock(slot).clone()) else {
            return false;
        };
        let changed = {
            let mut held = lock(&core.platform.system_dns);
            if *held == parsed {
                false
            } else {
                *held = parsed;
                true
            }
        };
        if changed {
            tracing::info!(
                "[Concord] system DNS servers count={}",
                lock(&core.platform.system_dns).len()
            );
            core.control.engine().network_changed();
        }
        true
    }));
    if updated.unwrap_or(false) { 0 } else { -1 }
}

/// # Safety
/// Callbacks must work on any thread and must not unwind. Delivery borrows the
/// bytes only during the call. Keep the context valid until release, which can
/// run even on open failure, or for the receiver's lifetime if release is absent.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn concord_ios_open(
    deliver: Deliver,
    context: *mut c_void,
    release: Option<Release>,
) -> u64 {
    let receiver = IosReceiver {
        deliver,
        context,
        release,
    };
    catch_unwind(AssertUnwindSafe(|| {
        CORE.get()
            .and_then(|slot| lock(slot).clone())
            .map_or(0, |core| {
                let local = core._hub.open(Box::new(receiver));
                let global = NEXT_SESSION.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                lock(sessions()).insert(global, (core._hub.clone(), local));
                global
            })
    }))
    .unwrap_or_default()
}

/// # Safety
/// For nonzero length, data must point to len initialized bytes in one
/// allocation that remain readable and unmodified until this call returns.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn concord_ios_send(session: u64, data: *const u8, len: usize) -> i32 {
    if len > 0 && (data.is_null() || len > isize::MAX as usize) {
        return 0;
    }
    let message = if len == 0 {
        &[]
    } else {
        // SAFETY: the caller guarantees the borrowed buffer and the length was checked above.
        unsafe { std::slice::from_raw_parts(data, len) }
    };
    catch_unwind(AssertUnwindSafe(|| {
        i32::from(
            lock(sessions())
                .get(&session)
                .cloned()
                .is_some_and(|(hub, local)| hub.send(local, message)),
        )
    }))
    .unwrap_or_default()
}

#[unsafe(no_mangle)]
pub extern "C" fn concord_ios_close(session: u64) {
    let _ = catch_unwind(AssertUnwindSafe(|| {
        if let Some((hub, local)) = lock(sessions()).remove(&session) {
            hub.close(local);
        }
    }));
}

/// # Safety
/// A nonnegative fd must be open. The caller transfers ownership even on failure.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn concord_ios_adopt_fd(fd: i32) -> u64 {
    if fd < 0 {
        return 0;
    }
    // SAFETY: the caller transferred an open descriptor and will no longer close it.
    let owned = unsafe { OwnedFd::from_raw_fd(fd) };
    catch_unwind(AssertUnwindSafe(|| {
        CORE.get()
            .and_then(|slot| lock(slot).clone())
            .map_or(0, |core| core._hub.adopt_fd(owned))
    }))
    .unwrap_or_default()
}

#[unsafe(no_mangle)]
pub extern "C" fn concord_ios_ready() -> bool {
    CORE.get().is_some_and(|slot| lock(slot).is_some())
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    #![allow(
        clippy::unwrap_used,
        clippy::disallowed_methods,
        reason = "the host test drives synthetic utun packets and loopback servers"
    )]

    use std::ffi::{CString, c_void};
    use std::io::{Read, Write};
    use std::net::{Ipv4Addr, SocketAddr, TcpListener, TcpStream, UdpSocket};
    use std::os::fd::IntoRawFd;
    use std::os::unix::fs::MetadataExt;
    use std::os::unix::net::UnixDatagram;
    use std::path::{Path, PathBuf};
    use std::sync::mpsc::{self, Receiver};
    use std::thread;
    use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

    use serde_json::json;

    use super::*;

    const CLIENT: Ipv4Addr = Ipv4Addr::new(172, 19, 0, 1);
    const DNS: Ipv4Addr = Ipv4Addr::new(172, 19, 0, 2);
    const SYN: u8 = 0x02;
    const RST: u8 = 0x04;
    const PSH: u8 = 0x08;
    const ACK: u8 = 0x10;

    struct TempHome(PathBuf);

    impl TempHome {
        fn new() -> Self {
            let nonce = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .unwrap()
                .as_nanos();
            let path = std::env::temp_dir()
                .join(format!("concord-ios-test-{}-{nonce}", std::process::id()));
            std::fs::create_dir_all(&path).unwrap();
            Self(path)
        }
    }

    impl Drop for TempHome {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    struct Sink {
        replies: mpsc::Sender<Vec<u8>>,
    }

    unsafe extern "C" fn deliver(context: *mut c_void, data: *const u8, len: usize) -> bool {
        // SAFETY: the context is the Box retained by `Session`, and the callback contract
        // guarantees `data` is readable for `len` bytes.
        let (sink, bytes) = unsafe {
            (
                &*context.cast::<Sink>(),
                std::slice::from_raw_parts(data, len),
            )
        };
        sink.replies.send(bytes.to_vec()).is_ok()
    }

    unsafe extern "C" fn release(context: *mut c_void) {
        // SAFETY: `concord_open_callback` calls release once with the pointer from
        // `Box::into_raw`.
        drop(unsafe { Box::from_raw(context.cast::<Sink>()) });
    }

    struct Session {
        id: u64,
        replies: Receiver<Vec<u8>>,
        next: u64,
    }

    impl Session {
        fn open() -> Self {
            assert_eq!(concord_ios_start(), 0);
            let (sender, replies) = mpsc::channel();
            let context = Box::into_raw(Box::new(Sink { replies: sender }));
            // SAFETY: the pointer is retained by the callback and released exactly once by
            // `release`; the function pointers match the C ABI.
            let id = unsafe { concord_ios_open(deliver, context.cast(), Some(release)) };
            assert_ne!(id, 0);
            Self {
                id,
                replies,
                next: 0,
            }
        }

        fn call(&mut self, method: &str, params: &str) -> String {
            self.next += 1;
            let request = format!(
                r#"{{"jsonrpc":"2.0","id":{},"method":"{method}","params":{params}}}"#,
                self.next
            );
            // SAFETY: the request bytes stay alive for the call and the session is open.
            let sent = unsafe { concord_ios_send(self.id, request.as_ptr(), request.len()) };
            assert_eq!(sent, 1);
            let reply = self
                .replies
                .recv_timeout(Duration::from_secs(10))
                .unwrap_or_else(|err| panic!("{method} did not answer: {err}"));
            let text = String::from_utf8(reply).unwrap();
            assert!(!text.contains(r#""error""#), "{method} failed: {text}");
            text
        }
    }

    impl Drop for Session {
        fn drop(&mut self) {
            concord_ios_close(self.id);
        }
    }

    fn write_config(home: &Path, dns_port: u16) {
        let config = format!(
            r#"hosts:
  a.test: 1.2.3.4
mixed-port: 0
mode: direct
log-level: warning
dns:
  enable: true
  listen: 127.0.0.1:{dns_port}
  enhanced-mode: redir-host
  nameserver:
    - 127.0.0.1:1
tun:
  enable: false
  auto-detect-interface: true
mitm:
  enable: true
  hostname:
    - example.test
rules:
  - MATCH,DIRECT
"#
        );
        std::fs::write(home.join("config.yaml"), config).unwrap();
    }

    fn checksum(bytes: &[u8]) -> u16 {
        let sum = bytes.chunks(2).fold(0u32, |sum, chunk| {
            let word = if chunk.len() == 2 {
                u16::from_be_bytes([chunk[0], chunk[1]])
            } else {
                u16::from(chunk[0]) << 8
            };
            sum + u32::from(word)
        });
        let sum = (sum & 0xffff) + (sum >> 16);
        let sum = (sum & 0xffff) + (sum >> 16);
        !(sum as u16)
    }

    fn ipv4(src: Ipv4Addr, dst: Ipv4Addr, protocol: u8, id: u16, payload: &[u8]) -> Vec<u8> {
        let len = 20 + payload.len();
        let mut packet = vec![0u8; len];
        packet[0] = 0x45;
        packet[2..4].copy_from_slice(&(len as u16).to_be_bytes());
        packet[4..6].copy_from_slice(&id.to_be_bytes());
        packet[6] = 0x40;
        packet[8] = 64;
        packet[9] = protocol;
        packet[12..16].copy_from_slice(&src.octets());
        packet[16..20].copy_from_slice(&dst.octets());
        let header = checksum(&packet[..20]).to_be_bytes();
        packet[10..12].copy_from_slice(&header);
        packet[20..].copy_from_slice(payload);
        packet
    }

    fn pseudo(src: SocketAddr, dst: SocketAddr, protocol: u8, len: usize) -> Vec<u8> {
        let std::net::IpAddr::V4(src) = src.ip() else {
            unreachable!()
        };
        let std::net::IpAddr::V4(dst) = dst.ip() else {
            unreachable!()
        };
        let mut bytes = Vec::with_capacity(12 + len);
        bytes.extend_from_slice(&src.octets());
        bytes.extend_from_slice(&dst.octets());
        bytes.extend_from_slice(&[0, protocol]);
        bytes.extend_from_slice(&(len as u16).to_be_bytes());
        bytes
    }

    fn tcp(
        src: SocketAddr,
        dst: SocketAddr,
        seq: u32,
        ack: u32,
        flags: u8,
        payload: &[u8],
        id: u16,
    ) -> Vec<u8> {
        let mut segment = vec![0u8; 20 + payload.len()];
        segment[0..2].copy_from_slice(&src.port().to_be_bytes());
        segment[2..4].copy_from_slice(&dst.port().to_be_bytes());
        segment[4..8].copy_from_slice(&seq.to_be_bytes());
        segment[8..12].copy_from_slice(&ack.to_be_bytes());
        segment[12] = 0x50;
        segment[13] = flags;
        segment[14..16].copy_from_slice(&65_535u16.to_be_bytes());
        segment[20..].copy_from_slice(payload);
        let mut sum = pseudo(src, dst, 6, segment.len());
        sum.extend_from_slice(&segment);
        segment[16..18].copy_from_slice(&checksum(&sum).to_be_bytes());
        ipv4(src.ip().v4(), dst.ip().v4(), 6, id, &segment)
    }

    fn udp(src: SocketAddr, dst: SocketAddr, payload: &[u8], id: u16) -> Vec<u8> {
        let len = 8 + payload.len();
        let mut segment = vec![0u8; len];
        segment[0..2].copy_from_slice(&src.port().to_be_bytes());
        segment[2..4].copy_from_slice(&dst.port().to_be_bytes());
        segment[4..6].copy_from_slice(&(len as u16).to_be_bytes());
        segment[8..].copy_from_slice(payload);
        let mut sum = pseudo(src, dst, 17, len);
        sum.extend_from_slice(&segment);
        let value = checksum(&sum);
        segment[6..8].copy_from_slice(&value.to_be_bytes());
        ipv4(src.ip().v4(), dst.ip().v4(), 17, id, &segment)
    }

    trait Ipv4Ext {
        fn v4(self) -> Ipv4Addr;
    }

    impl Ipv4Ext for std::net::IpAddr {
        fn v4(self) -> Ipv4Addr {
            match self {
                std::net::IpAddr::V4(addr) => addr,
                std::net::IpAddr::V6(_) => unreachable!(),
            }
        }
    }

    fn tun_send(peer: &UnixDatagram, packet: &[u8]) {
        let mut framed = vec![0, 0, 0, 2];
        framed.extend_from_slice(packet);
        peer.send(&framed).unwrap();
    }

    fn ipv4_part(raw: &[u8]) -> Option<(u8, Ipv4Addr, Ipv4Addr, &[u8])> {
        if raw.len() < 20 || raw[0] >> 4 != 4 {
            return None;
        }
        let ihl = usize::from(raw[0] & 0x0f) * 4;
        let total = usize::from(u16::from_be_bytes([raw[2], raw[3]]));
        if ihl < 20 || total < ihl || total > raw.len() {
            return None;
        }
        let src = Ipv4Addr::new(raw[12], raw[13], raw[14], raw[15]);
        let dst = Ipv4Addr::new(raw[16], raw[17], raw[18], raw[19]);
        Some((raw[9], src, dst, &raw[ihl..total]))
    }

    struct ParsedTcp {
        src: SocketAddr,
        dst: SocketAddr,
        seq: u32,
        ack: u32,
        flags: u8,
        payload: Vec<u8>,
    }

    fn parse_tcp(raw: &[u8]) -> Option<ParsedTcp> {
        let (protocol, src, dst, segment) = ipv4_part(raw)?;
        if protocol != 6 || segment.len() < 20 {
            return None;
        }
        let header_len = usize::from(segment[12] >> 4) * 4;
        if header_len < 20 || header_len > segment.len() {
            return None;
        }
        Some(ParsedTcp {
            src: SocketAddr::new(src.into(), u16::from_be_bytes([segment[0], segment[1]])),
            dst: SocketAddr::new(dst.into(), u16::from_be_bytes([segment[2], segment[3]])),
            seq: u32::from_be_bytes(segment[4..8].try_into().unwrap()),
            ack: u32::from_be_bytes(segment[8..12].try_into().unwrap()),
            flags: segment[13],
            payload: segment[header_len..].to_vec(),
        })
    }

    struct ParsedUdp {
        src: SocketAddr,
        dst: SocketAddr,
        payload: Vec<u8>,
    }

    fn parse_udp(raw: &[u8]) -> Option<ParsedUdp> {
        let (protocol, src, dst, segment) = ipv4_part(raw)?;
        if protocol != 17 || segment.len() < 8 {
            return None;
        }
        let len = usize::from(u16::from_be_bytes([segment[4], segment[5]]));
        if len < 8 || len > segment.len() {
            return None;
        }
        Some(ParsedUdp {
            src: SocketAddr::new(src.into(), u16::from_be_bytes([segment[0], segment[1]])),
            dst: SocketAddr::new(dst.into(), u16::from_be_bytes([segment[2], segment[3]])),
            payload: segment[8..len].to_vec(),
        })
    }

    fn receive_tcp(
        peer: &UnixDatagram,
        src: SocketAddr,
        dst: SocketAddr,
        accept: impl Fn(&ParsedTcp) -> bool,
    ) -> ParsedTcp {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            let mut buf = [0u8; 65_535];
            let read = match peer.recv(&mut buf) {
                Ok(read) => read,
                Err(err)
                    if matches!(
                        err.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) =>
                {
                    continue;
                }
                Err(err) => panic!("TUN read failed: {err}"),
            };
            let Some(parsed) = parse_tcp(&buf[4..read]) else {
                continue;
            };
            if parsed.src == src && parsed.dst == dst && accept(&parsed) {
                return parsed;
            }
        }
        panic!("timed out waiting for TCP from {src} to {dst}");
    }

    fn receive_udp(peer: &UnixDatagram, src: SocketAddr, dst: SocketAddr) -> ParsedUdp {
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            let mut buf = [0u8; 65_535];
            let read = match peer.recv(&mut buf) {
                Ok(read) => read,
                Err(err)
                    if matches!(
                        err.kind(),
                        std::io::ErrorKind::WouldBlock | std::io::ErrorKind::TimedOut
                    ) =>
                {
                    continue;
                }
                Err(err) => panic!("TUN read failed: {err}"),
            };
            let Some(parsed) = parse_udp(&buf[4..read]) else {
                continue;
            };
            if parsed.src == src && parsed.dst == dst {
                return parsed;
            }
        }
        panic!("timed out waiting for UDP from {src} to {dst}");
    }

    fn wait_port(addr: SocketAddr, open: bool) -> bool {
        let deadline = Instant::now() + Duration::from_secs(2);
        while Instant::now() < deadline {
            if TcpStream::connect_timeout(&addr, Duration::from_millis(100)).is_ok() == open {
                return true;
            }
            thread::sleep(Duration::from_millis(20));
        }
        false
    }

    fn dns_question(name: &str) -> Vec<u8> {
        let mut query = vec![0x12, 0x34, 0x01, 0x00, 0, 1, 0, 0, 0, 0, 0, 0];
        for label in name.split('.') {
            query.push(label.len() as u8);
            query.extend_from_slice(label.as_bytes());
        }
        query.extend_from_slice(&[0, 0, 1, 0, 1]);
        query
    }

    fn host_ipv4() -> Ipv4Addr {
        let probe = UdpSocket::bind("0.0.0.0:0").unwrap();
        probe.connect("192.0.2.1:9").unwrap();
        match probe.local_addr().unwrap().ip() {
            std::net::IpAddr::V4(ip) if !ip.is_loopback() => ip,
            _ => panic!("the host test needs a non-loopback IPv4 interface"),
        }
    }

    fn set_interface(name: &CString) -> i32 {
        // SAFETY: the CString pointer is valid and NUL-terminated for the call.
        unsafe { concord_ios_set_interface(name.as_ptr()) }
    }

    fn set_dns_servers(servers: &CString) -> i32 {
        // SAFETY: the CString pointer is valid and NUL-terminated for the call.
        unsafe { concord_ios_set_dns_servers(servers.as_ptr()) }
    }

    #[test]
    fn ffi_starts_tcp_udp_dns_and_reclaims_the_resources_on_stop() {
        let home = TempHome::new();
        let default_interface = concord_platform::default_interface(&[]).unwrap();
        let interface_name = CString::new(default_interface.name.as_ref()).unwrap();
        let missing_interface = CString::new("missing0").unwrap();
        let dns_servers = CString::new("223.5.5.5,1.1.1.1").unwrap();
        let bad_dns_servers = CString::new("not-an-ip").unwrap();
        let dns_probe = TcpListener::bind("127.0.0.1:0").unwrap();
        let dns_listen = dns_probe.local_addr().unwrap();
        drop(dns_probe);
        write_config(&home.0, dns_listen.port());

        let mut session = Session::open();
        assert_eq!(set_interface(&interface_name), 0);
        assert_eq!(set_interface(&missing_interface), -1);
        assert_eq!(set_dns_servers(&dns_servers), 0);
        assert_eq!(set_dns_servers(&bad_dns_servers), -1);
        let hello = session.call(
            "core.hello",
            r#"{"protocol":{"min":1,"max":1},"client":{"name":"host-test","version":"0"}}"#,
        );
        let hello: serde_json::Value = serde_json::from_str(&hello).unwrap();
        assert_eq!(hello["result"]["features"]["mitm"].as_bool(), Some(true));
        session.call(
            "core.init",
            &format!(r#"{{"home":"{}"}}"#, home.0.display()),
        );
        let recipe = json!({
            "source": {
                "compose": {
                    "compose": {"source": {"path": home.0.join("config.yaml")}},
                },
            },
        });
        session.call("config.apply", &recipe.to_string());
        session.call("engine.start", "{}");
        let certificate = session.call("mitm.generateCertificate", "{}");
        assert!(certificate.contains("BEGIN CERTIFICATE"));
        assert!(wait_port(dns_listen, true), "dns.listen did not open");

        let (device, peer) = UnixDatagram::pair().unwrap();
        peer.set_read_timeout(Some(Duration::from_millis(250)))
            .unwrap();
        let raw_fd = device.into_raw_fd();
        let fd_path = format!("/dev/fd/{raw_fd}");
        let fd_before = std::fs::metadata(&fd_path).unwrap();
        // SAFETY: the descriptor is open and its ownership moves to the core.
        let handle = unsafe { concord_ios_adopt_fd(raw_fd) };
        assert_ne!(handle, 0);
        session.call(
            "tun.start",
            &format!(
                r#"{{"source":{{"kind":"inherited","handle":{handle}}},"mtu":1500,"address":["172.19.0.1/30"],"dns":["172.19.0.2"]}}"#
            ),
        );

        let target_ip = host_ipv4();
        let tcp_server = TcpListener::bind((target_ip, 0)).unwrap();
        let tcp_addr = tcp_server.local_addr().unwrap();
        let tcp_task = thread::spawn(move || {
            let (mut stream, _) = tcp_server.accept().unwrap();
            stream
                .set_read_timeout(Some(Duration::from_secs(5)))
                .unwrap();
            let mut request = [0u8; 4];
            stream.read_exact(&mut request).unwrap();
            assert_eq!(&request, b"ping");
            stream.write_all(b"pong").unwrap();
        });

        let tcp_client = SocketAddr::new(CLIENT.into(), 41_000);
        let tcp_target = SocketAddr::new(target_ip.into(), tcp_addr.port());
        tun_send(&peer, &tcp(tcp_client, tcp_target, 1_000, 0, SYN, &[], 1));
        let synack = receive_tcp(&peer, tcp_target, tcp_client, |segment| {
            segment.flags & (SYN | ACK) == SYN | ACK && segment.ack == 1_001
        });
        let server_seq = synack.seq.wrapping_add(1);
        tun_send(
            &peer,
            &tcp(
                tcp_client,
                tcp_target,
                1_001,
                server_seq,
                PSH | ACK,
                b"ping",
                2,
            ),
        );
        let reply = receive_tcp(&peer, tcp_target, tcp_client, |segment| {
            !segment.payload.is_empty()
        });
        assert_eq!(reply.payload, b"pong");
        tcp_task.join().unwrap();
        tun_send(
            &peer,
            &tcp(
                tcp_client,
                tcp_target,
                1_005,
                reply.seq.wrapping_add(reply.payload.len() as u32),
                RST | ACK,
                &[],
                3,
            ),
        );

        let udp_server = UdpSocket::bind((target_ip, 0)).unwrap();
        let udp_addr = udp_server.local_addr().unwrap();
        let udp_task = thread::spawn(move || {
            let mut request = [0u8; 32];
            let (len, client) = udp_server.recv_from(&mut request).unwrap();
            assert_eq!(&request[..len], b"ping");
            udp_server.send_to(b"pong", client).unwrap();
        });
        let udp_client = SocketAddr::new(CLIENT.into(), 41_001);
        let udp_target = SocketAddr::new(target_ip.into(), udp_addr.port());
        tun_send(&peer, &udp(udp_client, udp_target, b"ping", 4));
        let udp_reply = receive_udp(&peer, udp_target, udp_client);
        assert_eq!(udp_reply.payload, b"pong");
        udp_task.join().unwrap();

        let blocked_server = TcpListener::bind((target_ip, 0)).unwrap();
        blocked_server.set_nonblocking(true).unwrap();
        let blocked_target = SocketAddr::new(
            target_ip.into(),
            blocked_server.local_addr().unwrap().port(),
        );
        let cleared = CString::new("").unwrap();
        assert_eq!(set_interface(&cleared), 0);
        let blocked_client = SocketAddr::new(CLIENT.into(), 41_010);
        tun_send(
            &peer,
            &tcp(blocked_client, blocked_target, 2_000, 0, SYN, &[], 6),
        );
        thread::sleep(Duration::from_millis(500));
        assert!(blocked_server.accept().is_err());

        let dns_client = SocketAddr::new(CLIENT.into(), 41_002);
        let dns_target = SocketAddr::new(DNS.into(), 53);
        tun_send(
            &peer,
            &udp(dns_client, dns_target, &dns_question("a.test"), 5),
        );
        let dns_reply = receive_udp(&peer, dns_target, dns_client);
        assert_eq!(&dns_reply.payload[..2], &[0x12, 0x34]);
        assert_ne!(dns_reply.payload[2] & 0x80, 0);
        assert_ne!(
            u16::from_be_bytes([dns_reply.payload[6], dns_reply.payload[7]]),
            0
        );
        assert_eq!(
            &dns_reply.payload[dns_reply.payload.len() - 4..],
            &[1, 2, 3, 4]
        );

        assert_eq!(concord_ios_shutdown(), 0);
        assert!(wait_port(dns_listen, false), "dns.listen survived shutdown");
        let fd_closed = (0..50).any(|_| {
            let current = std::fs::metadata(&fd_path).ok();
            if current
                .as_ref()
                .is_none_or(|meta| meta.dev() != fd_before.dev() || meta.ino() != fd_before.ino())
            {
                true
            } else {
                thread::sleep(Duration::from_millis(20));
                false
            }
        });
        assert!(fd_closed, "the adopted utun descriptor survived shutdown");

        drop(session);
        let mut restarted = Session::open();
        restarted.call(
            "core.hello",
            r#"{"protocol":{"min":1,"max":1},"client":{"name":"host-test","version":"0"}}"#,
        );
        restarted.call(
            "core.init",
            &format!(r#"{{"home":"{}"}}"#, home.0.display()),
        );
        assert_eq!(concord_ios_shutdown(), 0);
    }
}
