//! nw-netprobe: fast local network-liveness signals and per-cycle probes.
//!
//! Port of `netfast.py` (whole module) plus the local probes of `core.py`
//! (`local_ip`, `gateway`, `ping`, `pms`, `dns_servers`, `PING_HOST_1/2`).
//!
//! Pure logic (ping summary, loss/avg, debounce state machine, DNS dedupe,
//! `route print` parsing, address packing) lives here and is tested without any
//! network. Win32 calls live in `win.rs`, compiled on Windows only; other targets
//! get stubs that report "unavailable" exactly like a broken `iphlpapi` would.

use std::net::{Ipv4Addr, SocketAddr, ToSocketAddrs, UdpSocket};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Arc;
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use crossbeam_channel::{Receiver, RecvTimeoutError, Sender};
use parking_lot::Mutex;

mod route;
pub use route::{ROUTE_DEBOUNCE, RouteWatch, watch_route_changes};

#[cfg(windows)]
mod win;
#[cfg(unix)]
#[path = "unix.rs"]
mod win;

/// Routing question for `link_state` (netfast.py:40-41). Never contacted: UDP
/// `connect()` sends no packet.
pub const PROBE_DEST: Ipv4Addr = Ipv4Addr::new(8, 8, 8, 8);
/// netfast.py:41 uses port 53 (core.py:2336 `local_ip` uses 80; both kept).
pub const PROBE_PORT: u16 = 53;
/// core.py:2336 `local_ip()` connects to 8.8.8.8:80.
pub const LOCAL_IP_PORT: u16 = 80;
/// netfast.py:49 — IcmpSendEcho never returns sooner than this.
pub const ICMP_TIMEOUT_FLOOR_MS: u32 = 500;
/// netfast.py:372 default `gateway_alive` budget.
pub const GATEWAY_ALIVE_TIMEOUT_MS: u32 = 400;
/// Per-echo timeout for `ping`: ping.exe's default `-w 4000` (core.py:2358 ran
/// `ping -n 2` under a 15 s subprocess cap; 2 x 4 s stays under it).
pub const PING_ECHO_TIMEOUT_MS: u32 = 4000;
/// ping.exe's default 32-byte payload, kept so responders see the same echo.
pub const PING_PAYLOAD: &[u8; 32] = b"abcdefghijklmnopqrstuvwabcdefghi";
/// netfast.py:339 payload for the gateway probe.
pub const GATEWAY_PAYLOAD: &[u8] = b"netfast";
/// core.py:175 default.
pub const PING_HOST_1_DEFAULT: &str = "1.1.1.1";
/// core.py:176 default.
pub const PING_HOST_2_DEFAULT: &str = "8.8.8.8";

/// `PING_HOST_1`, `PING_HOST_2` from config (core.py:175-176).
pub fn ping_hosts(cfg: &nw_core::Config) -> (String, String) {
    (
        cfg.str("PING_HOST_1", PING_HOST_1_DEFAULT),
        cfg.str("PING_HOST_2", PING_HOST_2_DEFAULT),
    )
}

// ---------------------------------------------------------------- addresses

/// netfast.py:160 `_dword_from_ipv4`: in_addr DWORD as the Win32 API wants it
/// (octets in memory order; equals `struct.unpack("<I")` on little-endian).
pub fn dword_from_ipv4(ip: Ipv4Addr) -> u32 {
    u32::from_ne_bytes(ip.octets())
}

/// netfast.py:155 `_ipv4_from_dword`.
pub fn ipv4_from_dword(v: u32) -> Ipv4Addr {
    Ipv4Addr::from(v.to_ne_bytes())
}

// ---------------------------------------------------------------- link state

/// netfast.py:261 `link_state()` dict: up, local_ip, gateway, adapter,
/// checked_ms, error.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct LinkState {
    pub up: bool,
    pub local_ip: Option<String>,
    pub gateway: Option<String>,
    pub adapter: Option<String>,
    pub checked_ms: f64,
    pub error: Option<String>,
}

impl LinkState {
    /// netfast.py:438 `_state_key`: the fields whose change matters.
    pub fn key(&self) -> (bool, Option<&str>, Option<&str>) {
        (self.up, self.local_ip.as_deref(), self.gateway.as_deref())
    }
}

/// UDP connect, read the selected source address. Sends no packet.
fn udp_source_ip(dest: Ipv4Addr, port: u16) -> std::io::Result<Ipv4Addr> {
    let sock = UdpSocket::bind((Ipv4Addr::UNSPECIFIED, 0))?;
    sock.connect(SocketAddr::from((dest, port)))?;
    match sock.local_addr()? {
        SocketAddr::V4(a) => Ok(*a.ip()),
        SocketAddr::V6(_) => Ok(Ipv4Addr::UNSPECIFIED),
    }
}

/// netfast.py:251 `link_state()`. Never panics; failures become `up=false`
/// with the error text. Error text is `"OSError: <io error>"` (Python printed
/// `type(exc).__name__: exc`; the Rust io::Error wording differs).
pub fn link_state() -> LinkState {
    let started = Instant::now();
    let mut st = LinkState::default();
    match udp_source_ip(PROBE_DEST, PROBE_PORT) {
        // netfast.py:288 — 0.0.0.0 means no interface was selected.
        Ok(ip) if !ip.is_unspecified() => st.local_ip = Some(ip.to_string()),
        Ok(_) => {}
        Err(e) => st.error = Some(format!("OSError: {e}")),
    }
    st.up = st.local_ip.is_some();
    if st.up {
        let (gw, if_index) = best_route(PROBE_DEST);
        st.gateway = gw;
        if let Some(idx) = if_index {
            st.adapter = adapter_alias(idx);
        }
        if st.gateway.is_none() && if_index.is_none() {
            st.gateway = gateway_from_route_print();
        }
    }
    st.checked_ms = started.elapsed().as_secs_f64() * 1000.0;
    st
}

/// netfast.py:192 `_best_route`: (next hop or None when on-link, if index).
pub fn best_route(dest: Ipv4Addr) -> (Option<String>, Option<u32>) {
    #[cfg(any(windows, unix))]
    {
        win::best_route(dest)
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = dest;
        (None, None)
    }
}

/// netfast.py:165 `_adapter_alias`: interface index to alias ("Wi-Fi").
pub fn adapter_alias(if_index: u32) -> Option<String> {
    #[cfg(any(windows, unix))]
    {
        win::adapter_alias(if_index)
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = if_index;
        None
    }
}

/// netfast.py:220 `_gateway_from_route_print`: last resort, spawns `route`.
pub fn gateway_from_route_print() -> Option<String> {
    #[cfg(any(windows, unix))]
    {
        win::route_print().and_then(|out| gateway_from_route_text(&out))
    }
    #[cfg(not(any(windows, unix)))]
    {
        None
    }
}

/// Parse `route print -4` output (netfast.py:239-248): first `0.0.0.0 0.0.0.0
/// <gw> ...` row whose gateway is a valid IPv4 (skips "On-link").
pub fn gateway_from_route_text(out: &str) -> Option<String> {
    out.lines().find_map(|line| {
        let p: Vec<&str> = line.split_whitespace().collect();
        if p.len() >= 5 && p[0] == "0.0.0.0" && p[1] == "0.0.0.0" {
            p[2].parse::<Ipv4Addr>().ok().map(|ip| ip.to_string())
        } else {
            None
        }
    })
}

/// netfast.py:414 `should_refresh_now`: worth an immediate public-IP refresh?
pub fn should_refresh_now(old: &LinkState, new: &LinkState) -> bool {
    if !new.up {
        return false;
    }
    if !old.up {
        return true;
    }
    old.local_ip != new.local_ip || old.gateway != new.gateway
}

// ---------------------------------------------------------------- core.py probes

/// core.py:2333 `local_ip()`: UDP connect 8.8.8.8:80, raw source address, "?"
/// on failure.
pub fn local_ip() -> String {
    udp_source_ip(PROBE_DEST, LOCAL_IP_PORT)
        .map(|ip| ip.to_string())
        .unwrap_or_else(|_| "?".into())
}

/// core.py:2339 `gateway()`: `link_state().gateway` or "?".
pub fn gateway() -> String {
    // Hot path (500 ms fast loop): routing-table lookup only. `link_state()`
    // also resolves the adapter alias, which nothing here reads.
    if udp_source_ip(PROBE_DEST, PROBE_PORT).is_ok_and(|ip| !ip.is_unspecified()) {
        pick_gateway(best_route(PROBE_DEST), gateway_from_route_print)
    } else {
        "?".into()
    }
}

/// Route-table answer, else (only when the table gave neither gateway nor
/// interface) the `route print` spawn. A route with an interface but no
/// next hop (on-link) is a real answer: no spawn, "?".
pub fn pick_gateway(
    route: (Option<String>, Option<u32>),
    fallback: impl FnOnce() -> Option<String>,
) -> String {
    match route {
        (Some(gw), _) => gw,
        (None, Some(_)) => "?".into(),
        (None, None) => fallback().unwrap_or_else(|| "?".into()),
    }
}

/// Summarise per-echo results (None = lost) like core.py:2356 parsed ping.exe:
/// `("Nms", loss%)` with ms = integer average, minimum 1; `("Timeout", 100)`
/// when nothing answered.
pub fn summarize_ping(rtts: &[Option<u32>]) -> (String, u32) {
    let ok: Vec<u64> = rtts.iter().flatten().map(|&v| u64::from(v)).collect();
    if ok.is_empty() {
        return ("Timeout".into(), 100);
    }
    let sent = rtts.len() as u64;
    let lost = ((sent - ok.len() as u64) * 100 / sent) as u32;
    let avg = ok.iter().sum::<u64>() / ok.len() as u64;
    (format!("{}ms", avg.max(1)), lost)
}

/// core.py:2356 `ping(host)`: `PING_N` ICMP echoes (replaces ping.exe parsing).
/// Unresolvable host -> `("Timeout", 100)` (ping.exe printed no stats);
/// ICMP machinery failure -> `("Err", 100)`.
pub fn ping(host: &str) -> (String, u32) {
    ping_with(host, nw_core::PING_N, PING_ECHO_TIMEOUT_MS)
}

/// `ping` with explicit count and per-echo timeout.
pub fn ping_with(host: &str, count: u32, timeout_ms: u32) -> (String, u32) {
    let Some(dest) = resolve_v4(host) else {
        return ("Timeout".into(), 100);
    };
    match echo_series(dest, count, timeout_ms) {
        Ok(rtts) => summarize_ping(&rtts),
        Err(_) => ("Err".into(), 100),
    }
}

/// C-ROUTE: ONE echo, RTT in ms, or None on loss / unresolvable host / ICMP failure.
pub fn ping_fast(host: &str, timeout_ms: u32) -> Option<u32> {
    let dest = resolve_v4(host)?;
    echo_series(dest, 1, timeout_ms)
        .ok()?
        .into_iter()
        .next()
        .flatten()
}

fn resolve_v4(host: &str) -> Option<Ipv4Addr> {
    let host = host.trim();
    if let Ok(ip) = host.parse::<Ipv4Addr>() {
        return Some(ip);
    }
    (host, 0).to_socket_addrs().ok()?.find_map(|a| match a {
        SocketAddr::V4(v) => Some(*v.ip()),
        SocketAddr::V6(_) => None,
    })
}

fn echo_series(dest: Ipv4Addr, count: u32, timeout_ms: u32) -> Result<Vec<Option<u32>>, String> {
    #[cfg(any(windows, unix))]
    {
        win::echo_series(dest, count, timeout_ms)
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = (dest, count, timeout_ms);
        Err("iphlpapi unavailable: not Windows".into())
    }
}

/// core.py:2373 `pms(v)`: "12ms" -> 12, anything else -> None.
pub fn pms(v: &str) -> Option<i64> {
    v.replace("ms", "").trim().parse().ok()
}

/// core.py:2396 `dns_servers()`: first IPv4 DNS server of each operational
/// adapter, unique, at most 3. Via GetAdaptersAddresses instead of parsing
/// `ipconfig /all` (which only matched English Windows).
pub fn dns_servers() -> Vec<String> {
    #[cfg(any(windows, unix))]
    {
        dedupe_first3(win::first_dns_per_up_adapter())
    }
    #[cfg(not(any(windows, unix)))]
    {
        Vec::new()
    }
}

/// Pure part of `dns_servers`: one entry per adapter (None = no IPv4 first
/// server), keep order, drop duplicates, cap at 3 (core.py:2401-2403).
pub fn dedupe_first3(per_adapter: impl IntoIterator<Item = Option<Ipv4Addr>>) -> Vec<String> {
    let mut out: Vec<String> = Vec::new();
    for ip in per_adapter.into_iter().flatten() {
        let s = ip.to_string();
        if !out.contains(&s) {
            out.push(s);
        }
    }
    out.truncate(3);
    out
}

// ---------------------------------------------------------------- ICMP gateway probe

/// netfast.py:313 `_icmp_probe`: one echo, verdict plus reason ("no gateway",
/// "malformed address", "IcmpCreateFile failed", "no reply (win32 error N)",
/// "reply status N", "rtt N ms").
pub fn icmp_probe(gw: Option<&str>, timeout_ms: u32) -> (bool, String) {
    let Some(gw) = gw.filter(|g| !g.is_empty()) else {
        return (false, "no gateway".into());
    };
    let Ok(dest) = gw.parse::<Ipv4Addr>() else {
        return (false, "malformed address".into());
    };
    #[cfg(any(windows, unix))]
    {
        win::icmp_probe(dest, timeout_ms)
    }
    #[cfg(not(any(windows, unix)))]
    {
        let _ = (dest, timeout_ms);
        (false, "iphlpapi unavailable: not Windows".into())
    }
}

/// netfast.py:372 `gateway_alive`. Budgets under the 500 ms IcmpSendEcho floor
/// run on a throwaway thread that is abandoned at the deadline (it exits on its
/// own at the OS timeout). Never panics; every failure is `false`.
pub fn gateway_alive(gw: Option<&str>, timeout_ms: u32) -> bool {
    let Some(gw) = gw.filter(|g| !g.is_empty()) else {
        return false;
    };
    if timeout_ms >= ICMP_TIMEOUT_FLOOR_MS {
        return icmp_probe(Some(gw), timeout_ms).0;
    }
    let (tx, rx) = crossbeam_channel::bounded(1);
    let gw = gw.to_owned();
    let spawned = thread::Builder::new()
        .name("gateway-probe".into())
        .spawn(move || {
            let _ = tx.send(icmp_probe(Some(&gw), timeout_ms).0);
        });
    if spawned.is_err() {
        return false;
    }
    rx.recv_timeout(Duration::from_millis(u64::from(timeout_ms)))
        .unwrap_or(false)
}

// ---------------------------------------------------------------- NetWatcher

/// Debounce state machine of netfast.py:530 `_observe`, without threads.
/// First sample is a silent baseline; `debounce` consecutive agreeing samples
/// announce a change; a sample equal to the current state resets the pending.
#[derive(Debug)]
pub struct Debouncer {
    debounce: u32,
    state: Option<LinkState>,
    pending: Option<LinkState>,
    pending_count: u32,
}

impl Debouncer {
    /// netfast.py:474 `max(1, debounce)`.
    pub fn new(debounce: u32) -> Self {
        Self {
            debounce: debounce.max(1),
            state: None,
            pending: None,
            pending_count: 0,
        }
    }

    /// Last announced state (None before the first sample).
    pub fn state(&self) -> Option<&LinkState> {
        self.state.as_ref()
    }

    /// Feed one sample; returns `(old, new)` when a transition is announced.
    pub fn observe(&mut self, sample: LinkState) -> Option<(LinkState, LinkState)> {
        let Some(cur) = &self.state else {
            self.state = Some(sample);
            return None;
        };
        if sample.key() == cur.key() {
            self.pending = None;
            self.pending_count = 0;
            return None;
        }
        match &self.pending {
            Some(p) if p.key() == sample.key() => self.pending_count += 1,
            _ => {
                self.pending = Some(sample);
                self.pending_count = 1;
            }
        }
        if self.pending_count < self.debounce {
            return None;
        }
        self.pending_count = 0;
        let new = self.pending.take()?;
        let old = self.state.replace(new.clone())?;
        Some((old, new))
    }
}

/// Sampler: `None` means "failed, skip this sample" (netfast.py:518-526).
pub type StateFn = Box<dyn Fn() -> Option<LinkState> + Send + Sync>;
/// Called as `on_change(old, new)` from the polling thread.
pub type OnChange = Box<dyn Fn(&LinkState, &LinkState) + Send + Sync>;

struct Shared {
    state_fn: StateFn,
    on_change: Option<OnChange>,
    deb: Mutex<Debouncer>,
}

impl Shared {
    fn poll_once(&self) -> Option<LinkState> {
        // A panicking sampler is skipped, keeping the last good state.
        let sample = catch_unwind(AssertUnwindSafe(|| (self.state_fn)()))
            .ok()
            .flatten()?;
        let event = self.deb.lock().observe(sample.clone());
        if let (Some((old, new)), Some(cb)) = (event, &self.on_change) {
            // Outside the lock; a panicking callback is swallowed.
            if catch_unwind(AssertUnwindSafe(|| cb(&old, &new))).is_err() {
                log::debug!("NetWatcher on_change panicked; ignored");
            }
        }
        Some(sample)
    }
}

/// netfast.py:447 `NetWatcher`: polls on its own thread, reports only debounced
/// meaningful flips (up/down, local IP, gateway). Dropping it stops the thread.
pub struct NetWatcher {
    shared: Arc<Shared>,
    interval: Duration,
    stop_tx: Option<Sender<()>>,
    done_rx: Option<Receiver<()>>,
    thread: Option<JoinHandle<()>>,
}

impl NetWatcher {
    /// netfast.py:462 defaults: interval 1 s, debounce 2, sampler `link_state`.
    pub fn new(
        on_change: Option<OnChange>,
        interval: Duration,
        debounce: u32,
        state_fn: Option<StateFn>,
    ) -> Self {
        let state_fn = state_fn.unwrap_or_else(|| Box::new(|| Some(link_state())));
        Self {
            shared: Arc::new(Shared {
                state_fn,
                on_change,
                deb: Mutex::new(Debouncer::new(debounce)),
            }),
            interval,
            stop_tx: None,
            done_rx: None,
            thread: None,
        }
    }

    /// Channel flavour for the UI shell: transitions arrive as `(old, new)`.
    pub fn with_channel(
        interval: Duration,
        debounce: u32,
        state_fn: Option<StateFn>,
    ) -> (Self, Receiver<(LinkState, LinkState)>) {
        let (tx, rx) = crossbeam_channel::unbounded();
        let cb: OnChange = Box::new(move |o, n| {
            let _ = tx.send((o.clone(), n.clone()));
        });
        (Self::new(Some(cb), interval, debounce, state_fn), rx)
    }

    /// Most recently announced state (netfast.py:484).
    pub fn state(&self) -> Option<LinkState> {
        self.shared.deb.lock().state().cloned()
    }

    /// One sample through the state machine (netfast.py:511).
    pub fn poll_once(&self) -> Option<LinkState> {
        self.shared.poll_once()
    }

    /// Start polling; idempotent while running (netfast.py:489).
    pub fn start(&mut self) {
        if self.is_running() {
            return;
        }
        let (stop_tx, stop_rx) = crossbeam_channel::bounded::<()>(0);
        let (done_tx, done_rx) = crossbeam_channel::bounded::<()>(0);
        let shared = Arc::clone(&self.shared);
        let interval = self.interval;
        let spawned = thread::Builder::new()
            .name("NetWatcher".into())
            .spawn(move || {
                let _done = done_tx; // dropped on exit -> stop() sees Disconnected
                loop {
                    shared.poll_once();
                    if !matches!(
                        stop_rx.recv_timeout(interval),
                        Err(RecvTimeoutError::Timeout)
                    ) {
                        break;
                    }
                }
            });
        match spawned {
            Ok(h) => {
                self.thread = Some(h);
                self.stop_tx = Some(stop_tx);
                self.done_rx = Some(done_rx);
            }
            Err(e) => log::debug!("NetWatcher thread spawn failed: {e}"),
        }
    }

    /// Signal and wait up to `timeout` (default interval + 1 s) (netfast.py:499).
    pub fn stop(&mut self, timeout: Option<Duration>) {
        self.stop_tx = None; // disconnect wakes the loop
        let wait = timeout.unwrap_or(self.interval + Duration::from_secs(1));
        if let Some(done) = self.done_rx.take() {
            let _ = done.recv_timeout(wait);
        }
        if let Some(h) = self.thread.take()
            && h.is_finished()
        {
            let _ = h.join();
        }
    }

    /// True while the polling thread is alive.
    pub fn is_running(&self) -> bool {
        self.thread.as_ref().is_some_and(|t| !t.is_finished())
    }
}

impl Drop for NetWatcher {
    fn drop(&mut self) {
        // Signal only; do not block the dropping thread.
        self.stop_tx = None;
    }
}

#[cfg(test)]
mod tests;
