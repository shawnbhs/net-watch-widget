//! nw-engine-net: the network half of the Python sidecar, in-process.
//! Owner: W4-NET (wave 4). Public signatures are CONTROLLER-FROZEN.
//!
//! Ports sidecar.py `refresh_once`/`net_loop` (:149-250), `checks_once`
//! (:252-286), `hw_loop` (:288-308), `tz_once` (:310-318), `net_state_push`/
//! `net_adopt`/`net_toggle` (:814-844), `fg_loop` (:2611-2633) and the non-AI
//! stdin verbs (`refresh`, `checks`, `net_toggle`, `copy`, `open`,
//! `open_log`, `style_pane`, `fg_widget`). Emits F2-sidecar.md §4 messages.
//!
//! Every side effect (HTTP, ping, powershell, clipboard, toast, log file,
//! foreground probe, CPU/GPU sampling, wall clock) sits behind the private
//! [`Effects`] trait; tests drive the same loops with a fake and
//! [`spawn_real`] wires the wave-3 crates.

use std::sync::Arc;
use std::sync::atomic::Ordering;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use nw_bus::{EngineSide, Shared};
use nw_core::REFRESH_SECS;
use nw_lookup::{ChecksMsg, GeoTables, HttpJson, Lookups, NetState, Probes};
use nw_netcut::{NetState as SwState, NetSwitch, Outcome};
use serde::Serialize;
use serde_json::Value;
use time::OffsetDateTime;

/// How long [`NetEngine::join`] waits before detaching a stuck loop.
const JOIN_BUDGET: Duration = Duration::from_secs(5);
/// Granularity of the stop check while waiting for the next net cycle.
const SLICE: f64 = 0.1;

// ---------------------------------------------------------------- effects

/// Every side effect of the net engine. Failures are values, never panics.
trait Effects: Send + Sync {
    /// Local wall clock.
    fn now(&self) -> OffsetDateTime;
    /// Country labels for [`NetState::apply`].
    fn geo(&self) -> &dyn GeoTables;
    /// sidecar.py:154-174 the six parallel lookups; `Err` is the Python
    /// exception path of `refresh_once`.
    fn gather(&self, host1: &str, host2: &str) -> Result<Lookups, String>;
    /// sidecar.py:252-281 body after the `loading` emit.
    fn checks(&self, ip: &str, p1: &str, loss1: u32) -> ChecksMsg;
    /// `core.log(old, new)` (sidecar.py:190).
    fn log_ip_change(&self, old: &str, new: &str);
    /// `core.toast(title, msg)` (sidecar.py:191).
    fn toast(&self, title: &str, msg: &str);
    /// One `core.hw()` + history step (sidecar.py:289-302).
    fn hw_sample(&self) -> Result<nw_hw::HwMsg, String>;
    /// sidecar.py:310-316 `tz_once` body.
    fn tz(&self) -> nw_hw::TzMsg;
    /// sidecar.py:818-823 `net_adopt` state.
    fn net_adopt(&self) -> SwState;
    /// sidecar.py:826-841; `None` while another toggle runs.
    fn net_toggle(&self, emit: &mut dyn FnMut(SwState)) -> Option<Outcome>;
    /// `os.name == "nt"` gate of `fg_loop`.
    fn fg_supported(&self) -> bool;
    /// One `fg_loop` iteration: a report when it changed or the heartbeat is due.
    fn fg_poll(&self, widget: isize, at: Instant) -> Option<nw_winshell::FgReport>;
    /// `core.clip` (sidecar.py:2437).
    fn copy_text(&self, text: &str) -> bool;
    /// Open a validated https URL in the browser.
    fn open_url(&self, url: &str) -> bool;
    /// `core.ourl(core.LOG_FILE)` (sidecar.py:2476).
    fn open_log(&self) -> bool;
    /// `chrome.rounded` (sidecar.py:849-865).
    fn round_corners(&self, hwnd: isize) -> bool;
    /// W6 C-FAST: ONE echo, RTT ms or `None` (timeout/error).
    fn ping_fast(&self, host: &str) -> Option<u32>;
    /// W6 C-FAST: local IPv4 ("?" when unknown).
    fn local_ip(&self) -> String;
    /// W6 C-FAST: default gateway ("?" when unknown).
    fn gateway(&self) -> String;
    /// W6 C-ROUTE/C-TRACE hook: register watchers that call `wake` on a
    /// route or egress-country change. The returned guard lives as long as
    /// the engine (drop unregisters). Default: no watchers.
    fn start_watchers(&self, _wake: Arc<dyn Fn() + Send + Sync>) -> Box<dyn std::any::Any + Send> {
        Box::new(())
    }
}

/// Fast-loop period (W6 C-FAST).
const FAST_INTERVAL: f64 = 0.5;

/// `{"t":"fast"}` payload (W6 C-FAST).
#[derive(Serialize)]
struct FastMsg {
    ping1: String,
    ping1_ms: Option<u32>,
    ping2: String,
    ping2_ms: Option<u32>,
    local: String,
    gw: String,
}

/// A single lost echo must not flash "?": keep the last reply for up to
/// `HOLD_MISSES` consecutive misses (~1.5 s at the 500 ms fast loop).
const HOLD_MISSES: u8 = 3;

#[derive(Default)]
struct Hold {
    last: Option<u32>,
    miss: u8,
}

impl Hold {
    fn feed(&mut self, v: Option<u32>) -> Option<u32> {
        if v.is_some() {
            self.last = v;
            self.miss = 0;
            return v;
        }
        self.miss = self.miss.saturating_add(1);
        if self.miss > HOLD_MISSES {
            self.last = None;
        }
        self.last
    }
}

fn ms_label(v: Option<u32>) -> String {
    v.map_or_else(|| "?".into(), |n| format!("{n} ms"))
}

// ---------------------------------------------------------------- engine

struct Inner {
    shared: Arc<Shared>,
    bus: EngineSide,
    fx: Arc<dyn Effects>,
    host1: String,
    host2: String,
}

/// Running net engine. Threads stop on `shared.stop`.
pub struct NetEngine {
    inner: Arc<Inner>,
    handles: Vec<JoinHandle<()>>,
}

impl NetEngine {
    /// Join threads (call after `shared.stop.set()`), bounded wait.
    pub fn join(self) {
        let deadline = Instant::now() + JOIN_BUDGET;
        for h in self.handles {
            while !h.is_finished() && Instant::now() < deadline {
                std::thread::sleep(Duration::from_millis(10));
            }
            if h.is_finished() {
                let _ = h.join();
            } // else detached: it exits on its own once its blocking call returns
        }
    }
}

impl nw_bus::CmdHandler for NetEngine {
    fn handle(&self, cmd: &Value) -> bool {
        self.inner.handle(cmd)
    }
}

fn spawn_named(name: &str, f: impl FnOnce() + Send + 'static) -> Option<JoinHandle<()>> {
    std::thread::Builder::new()
        .name(name.to_string())
        .spawn(f)
        .ok()
}

fn emit_ser<T: Serialize>(bus: &EngineSide, kind: &str, v: &T) {
    match serde_json::to_value(v) {
        Ok(val) => bus.emit(kind, val),
        Err(e) => bus.error(kind, &e.to_string()),
    }
}

fn bad_ip(ip: &str) -> bool {
    ip == "?" || ip == "Error"
}

/// Python `int(v or 0)`; anything unparsable is 0 (sidecar.py:2417-2421, :859).
fn py_int(v: Option<&Value>) -> isize {
    match v {
        Some(Value::Number(n)) => n
            .as_i64()
            .map(|i| i as isize)
            .or_else(|| n.as_f64().map(|f| f as isize))
            .unwrap_or(0),
        Some(Value::Bool(true)) => 1,
        Some(Value::String(s)) => s.trim().parse::<isize>().unwrap_or(0),
        _ => 0,
    }
}

impl Inner {
    /// sidecar.py:107-110 `emit("netstate", ...)` plus the `_state` mirror.
    fn emit_net_state(&self, st: SwState) {
        {
            let mut n = self.shared.net.lock();
            n.net_up = st.up;
            n.net_busy = st.busy;
        }
        self.bus.send(st.message());
    }

    /// sidecar.py:166-237 `refresh_once`; the Python exception path is `Err`.
    fn cycle_once(self: &Arc<Self>, st: &mut NetState) -> Result<(), String> {
        let shared = &self.shared;
        // Not revoked first (sidecar.py:151 did): that cut every request slower
        // than one cycle. A new route, a failure or age still ends the evidence.
        let l = self.fx.gather(&self.host1, &self.host2)?;
        let cyc = st.apply(l, self.fx.geo(), &self.host1, &self.host2, self.fx.now());

        shared.geo.set_egress(&cyc.egress.0, &cyc.egress.1); // :178
        if let Some(ch) = &cyc.change {
            self.fx.log_ip_change(&ch.old, &ch.new); // :190
            let (title, msg) = ch.toast();
            self.fx.toast(title, &msg); // :191
        }
        if let Some(h) = &cyc.hist {
            emit_ser(&self.bus, "hist", h); // :192
        }
        if cyc.geo_invalidate {
            shared.geo.invalidate(); // :195-200
        }
        {
            let mut n = shared.net.lock();
            n.ip = st.ip.clone();
            n.ip2 = st.ip2.clone();
            n.checks_ip = st.checks_ip.clone();
            n.code = st.code.clone();
            n.p1 = st.p1.clone();
            n.loss1 = st.loss1;
        }
        if let Some(ip) = cyc.run_checks {
            self.spawn_checks(ip); // :208-210
        }
        emit_ser(&self.bus, "net", &cyc.net); // :222
        emit_ser(&self.bus, "tehran", &cyc.tehran); // :233
        Ok(())
    }

    /// `_refresh_now.wait(REFRESH_SECS)` + clear (sidecar.py:247-249); stop
    /// also ends the wait.
    fn wait_cycle(&self) {
        let end = Instant::now() + Duration::from_secs(REFRESH_SECS);
        loop {
            let left = end.saturating_duration_since(Instant::now()).as_secs_f64();
            if left <= 0.0
                || self.shared.stop.is_set()
                || self.shared.refresh_now.wait(left.min(SLICE))
            {
                break;
            }
        }
        self.shared.refresh_now.clear();
    }

    /// sidecar.py:240-249 `net_loop`.
    fn net_loop(self: &Arc<Self>) {
        let mut st = NetState::default();
        while !self.shared.stop.is_set() {
            if let Err(e) = self.cycle_once(&mut st) {
                self.shared.geo.revoke_egress();
                self.bus.error("net", &e);
            }
            self.wait_cycle();
        }
    }

    fn spawn_checks(self: &Arc<Self>, ip: String) {
        let me = self.clone();
        let _ = spawn_named("nw-checks", move || me.checks_once(&ip));
    }

    /// sidecar.py:252-286 `checks_once`.
    fn checks_once(&self, ip: &str) {
        emit_ser(&self.bus, "checks", &ChecksMsg::LOADING);
        let (p1, loss1) = {
            let n = self.shared.net.lock();
            (n.p1.clone(), n.loss1)
        };
        let m = self.fx.checks(ip, &p1, loss1);
        emit_ser(&self.bus, "checks", &m);
    }

    /// W6 C-FAST: 500 ms loop, both pings in parallel (1 echo each).
    fn fast_loop(self: &Arc<Self>) {
        let (mut h1, mut h2) = (Hold::default(), Hold::default());
        while !self.shared.stop.is_set() {
            let (p1, p2) = std::thread::scope(|s| {
                let a = s.spawn(|| self.fx.ping_fast(&self.host1));
                let b = self.fx.ping_fast(&self.host2);
                (a.join().ok().flatten(), b)
            });
            let (p1, p2) = (h1.feed(p1), h2.feed(p2));
            let m = FastMsg {
                ping1: ms_label(p1),
                ping1_ms: p1,
                ping2: ms_label(p2),
                ping2_ms: p2,
                local: self.fx.local_ip(),
                gw: self.fx.gateway(),
            };
            emit_ser(&self.bus, "fast", &m);
            self.shared.stop.wait(FAST_INTERVAL);
        }
    }

    /// sidecar.py:288-308 `hw_loop` (every `HW_INTERVAL`).
    fn hw_loop(self: &Arc<Self>) {
        while !self.shared.stop.is_set() {
            match self.fx.hw_sample() {
                Ok(m) => emit_ser(&self.bus, "hw", &m),
                Err(e) => self.bus.error("hw", &e),
            }
            self.shared.stop.wait(nw_hw::HW_INTERVAL.as_secs_f64());
        }
    }

    /// Hold the watcher guard until stop; route/trace change wakes the 3 s cycle.
    fn watch_loop(self: &Arc<Self>) {
        let sh = self.shared.clone();
        let _guard = self.fx.start_watchers(Arc::new(move || {
            sh.geo.revoke_egress();
            sh.refresh_now.set();
        }));
        while !self.shared.stop.is_set() {
            self.shared.stop.wait(0.5);
        }
    }

    /// sidecar.py:310-318 `tz_once`.
    fn tz_once(self: &Arc<Self>) {
        let m = self.fx.tz();
        self.shared.net.lock().tz = m.tz.clone();
        emit_ser(&self.bus, "tz", &m);
    }

    /// sidecar.py:818-823 `net_adopt`.
    fn net_adopt(self: &Arc<Self>) {
        let st = self.fx.net_adopt();
        self.emit_net_state(st);
    }

    /// sidecar.py:826-841 `net_toggle`.
    fn net_toggle(&self) {
        let res = self.fx.net_toggle(&mut |st| self.emit_net_state(st));
        if res.is_some() {
            self.shared.refresh_now.set(); // :841; not reached while busy
        }
    }

    /// sidecar.py:2611-2633 `fg_loop`.
    fn fg_loop(self: &Arc<Self>) {
        if !self.fx.fg_supported() {
            return;
        }
        while !self.shared.stop.is_set() {
            let widget = self.shared.fg_widget.load(Ordering::SeqCst);
            if let Some(rep) = self.fx.fg_poll(widget, Instant::now()) {
                emit_ser(&self.bus, "fg", &rep);
            }
            self.shared
                .stop
                .wait(nw_winshell::POLL_INTERVAL.as_secs_f64());
        }
    }

    /// sidecar.py:2392-2486 `handle`, the verbs this engine owns.
    fn handle(self: &Arc<Self>, cmd: &Value) -> bool {
        let Some(name) = cmd.get("cmd").and_then(Value::as_str) else {
            return false;
        };
        match name {
            // :2403 sets _ai_now too; the host fans `refresh` to every engine.
            "refresh" => self.shared.refresh_now.set(),
            "checks" => {
                let ip = self
                    .shared
                    .snap()
                    .ip
                    .filter(|ip| !ip.is_empty() && !bad_ip(ip));
                match ip {
                    Some(ip) => self.spawn_checks(ip),
                    None => emit_ser(&self.bus, "checks", &ChecksMsg::FAILED),
                }
            }
            "net_toggle" => {
                let me = self.clone();
                let _ = spawn_named("nw-net-toggle", move || me.net_toggle());
            }
            "copy" => {
                // `text` defaults to "" (cmd.get("text", "")); an empty clip is harmless.
                let text = cmd.get("text").and_then(Value::as_str).unwrap_or("");
                self.fx.copy_text(text);
            }
            "open" => match cmd
                .get("url")
                .and_then(Value::as_str)
                .and_then(nw_shelllogic::cmd::validate_open_url)
            {
                Some(href) => {
                    self.fx.open_url(&href);
                }
                None => log::warn!("open refused: url failed validation"),
            },
            "open_log" => {
                self.fx.open_log();
            }
            "style_pane" => {
                let h = py_int(cmd.get("hwnd"));
                if h != 0 && !self.fx.round_corners(h) {
                    self.bus.error("style_pane", "rounded refused");
                }
            }
            "fg_widget" => self
                .shared
                .fg_widget
                .store(py_int(cmd.get("hwnd")), Ordering::SeqCst),
            _ => return false,
        }
        true
    }
}

type Job = fn(&Arc<Inner>);

/// Start the loops in the Python `main()` order (sidecar.py:2636):
/// net, hw, tz, net_adopt, fg.
fn start(
    fx: Arc<dyn Effects>,
    bus: EngineSide,
    shared: Arc<Shared>,
    host1: String,
    host2: String,
) -> NetEngine {
    let inner = Arc::new(Inner {
        shared,
        bus,
        fx,
        host1,
        host2,
    });
    let jobs: [(&str, Job); 7] = [
        ("nw-net", Inner::net_loop),
        ("nw-fast", Inner::fast_loop),
        ("nw-watch", Inner::watch_loop),
        ("nw-hw", Inner::hw_loop),
        ("nw-tz", Inner::tz_once),
        ("nw-net-adopt", Inner::net_adopt),
        ("nw-fg", Inner::fg_loop),
    ];
    let mut handles = Vec::new();
    for (name, f) in jobs {
        let me = inner.clone();
        match spawn_named(name, move || f(&me)) {
            Some(h) => handles.push(h),
            None => inner.bus.error(name, "thread spawn failed"),
        }
    }
    NetEngine { inner, handles }
}

// ---------------------------------------------------------------- real effects

struct GeoT;
impl GeoTables for GeoT {
    fn flag(&self, cc: &str) -> String {
        nw_geo::flag(cc)
    }
    fn clabel(&self, cc: &str, ip: &str) -> (String, String, String) {
        nw_geo::clabel(cc, ip)
    }
}

struct RealProbes;
impl Probes for RealProbes {
    fn ping(&self, host: &str) -> (String, u32) {
        nw_netprobe::ping(host)
    }
    fn local_ip(&self) -> String {
        nw_netprobe::local_ip()
    }
    fn gateway(&self) -> String {
        nw_netprobe::gateway()
    }
}

/// Cloudflare trace fetch (core.py:2773): ureq agent without proxy, UA
/// `Mozilla/5.0`, http(s) only, global timeout; all enforced by `UreqHttp`.
struct TraceHttp(nw_lookup::UreqHttp);
impl nw_geo::TraceFetch for TraceHttp {
    fn fetch(&self, url: &str, timeout_s: u64) -> Option<String> {
        self.0.get_text(url, timeout_s)
    }
}

type RealHw = nw_hw::HwSampler<nw_hw::SysCpuRam, nw_hw::NvidiaSmi>;

/// Kill-switch backend behind the [`NetSwitch`] seam.
struct Backend(Box<dyn nw_netcut::NetBackend + Send + Sync>);

impl nw_netcut::NetBackend for Backend {
    fn cut(&self) -> Outcome {
        self.0.cut()
    }
    fn restore(&self) -> Outcome {
        self.0.restore()
    }
    fn is_down(&self) -> bool {
        self.0.is_down()
    }
}

#[cfg(windows)]
fn os_backend(cfg: &nw_core::Config) -> Backend {
    Backend(Box::new(nw_netcut::NetCut::from_config(
        cfg,
        nw_netcut::WinPowershell::default(),
    )))
}

#[cfg(not(windows))]
fn os_backend(cfg: &nw_core::Config) -> Backend {
    Backend(Box::new(nw_netcut::UnixNetCut::from_config(
        cfg,
        nw_netcut::SysRunner,
    )))
}

struct RealFx {
    http: nw_lookup::UreqHttp,
    hw: parking_lot::Mutex<RealHw>,
    fg: parking_lot::Mutex<nw_winshell::FgProbe<nw_winshell::Win32Fg>>,
    sw: NetSwitch,
    nc: Backend,
    log_path: std::path::PathBuf,
}

impl RealFx {
    fn new(cfg: &nw_core::Config) -> Self {
        Self::with_backend(cfg, os_backend(cfg))
    }

    fn with_backend(cfg: &nw_core::Config, nc: Backend) -> Self {
        Self {
            http: nw_lookup::UreqHttp::new(),
            hw: parking_lot::Mutex::new(nw_hw::HwSampler::new(
                nw_hw::SysCpuRam::new(),
                nw_hw::NvidiaSmi::default(),
            )),
            fg: parking_lot::Mutex::new(nw_winshell::FgProbe::new(
                nw_winshell::Win32Fg,
                std::process::id(),
            )),
            sw: NetSwitch::default(),
            nc,
            log_path: nw_winshell::ip_log_path(cfg),
        }
    }
}

impl Effects for RealFx {
    fn now(&self) -> OffsetDateTime {
        nw_lookup::local_now()
    }
    fn geo(&self) -> &dyn GeoTables {
        &GeoT
    }
    fn gather(&self, host1: &str, host2: &str) -> Result<Lookups, String> {
        Ok(nw_lookup::gather(&self.http, &RealProbes, host1, host2))
    }
    fn checks(&self, ip: &str, p1: &str, loss1: u32) -> ChecksMsg {
        nw_lookup::checks_once(&self.http, &GeoT, ip, p1, loss1, nw_netprobe::dns_servers)
    }
    fn log_ip_change(&self, old: &str, new: &str) {
        nw_winshell::append_ip_change(&self.log_path, old, new);
    }
    fn toast(&self, title: &str, msg: &str) {
        nw_winshell::toast(title, msg);
    }
    fn hw_sample(&self) -> Result<nw_hw::HwMsg, String> {
        Ok(self.hw.lock().tick())
    }
    fn tz(&self) -> nw_hw::TzMsg {
        nw_hw::tz_once(
            nw_hw::windows_tz_id,
            |tz| nw_geo::tz_cc(tz).map(str::to_string),
            nw_geo::is_suspect_tz,
        )
    }
    fn net_adopt(&self) -> SwState {
        self.sw.adopt(&self.nc)
    }
    fn net_toggle(&self, emit: &mut dyn FnMut(SwState)) -> Option<Outcome> {
        self.sw.toggle(&self.nc, emit)
    }
    fn fg_supported(&self) -> bool {
        cfg!(windows)
    }
    fn fg_poll(&self, widget: isize, at: Instant) -> Option<nw_winshell::FgReport> {
        let mut p = self.fg.lock();
        p.set_widget(widget);
        p.poll(at)
    }
    fn copy_text(&self, text: &str) -> bool {
        nw_winshell::copy_text(text)
    }
    fn open_url(&self, url: &str) -> bool {
        nw_winshell::open_url(url)
    }
    fn open_log(&self) -> bool {
        nw_winshell::open_path(&self.log_path)
    }
    fn round_corners(&self, hwnd: isize) -> bool {
        nw_winshell::round_corners(hwnd, false)
    }
    fn ping_fast(&self, host: &str) -> Option<u32> {
        nw_netprobe::ping_fast(host, 450)
    }
    fn local_ip(&self) -> String {
        nw_netprobe::local_ip()
    }
    fn gateway(&self) -> String {
        nw_netprobe::gateway()
    }
    fn start_watchers(&self, wake: Arc<dyn Fn() + Send + Sync>) -> Box<dyn std::any::Any + Send> {
        // C-ROUTE: route/interface change wakes the 3 s cycle at once.
        Box::new(nw_netprobe::watch_route_changes(wake))
    }
}

/// The process-wide shared state with the REAL geo gate (Cloudflare trace
/// fetch over a no-proxy HTTPS client, nw-geo).
pub fn real_shared() -> Arc<Shared> {
    Shared::new(Arc::new(nw_geo::GeoGate::new(
        Box::new(TraceHttp(nw_lookup::UreqHttp::fresh())),
        Box::new(nw_core::SystemClock),
    )))
}

/// Start every net thread with the real Windows/network effects.
pub fn spawn_real(cfg: &nw_core::Config, bus: EngineSide, shared: Arc<Shared>) -> NetEngine {
    let (h1, h2) = nw_netprobe::ping_hosts(cfg);
    // C-TRACE: 2 s Cloudflare trace; country flip / IR revokes egress first
    // (AI blocked at once), then wakes the 3 s cycle for a fresh verdict.
    let (st, wk) = (shared.clone(), shared.clone());
    let _ = nw_geo::spawn_trace_watch(
        shared.geo.clone(),
        Box::new(TraceHttp(nw_lookup::UreqHttp::new())),
        Arc::new(move || st.stop.is_set()),
        Arc::new(move |_cc: &str| wk.refresh_now.set()),
    );
    start(Arc::new(RealFx::new(cfg)), bus, shared, h1, h2)
}

#[cfg(test)]
mod tests;
