//! nw-host: the headless engine host = sidecar `main()` + `handle()` +
//! Electron main's command gate, in-process.
//! Owner: W4-HOST (wave 4). Public signatures are CONTROLLER-FROZEN.
//!
//! * `start` emits `hello` (pid, refresh=3), starts nw-engine-ai (which emits
//!   the cached `ai` reading), nw-engine-net, nw-billing, then emits `ready`
//!   (sidecar.py:2635-2645).
//! * Every UI command goes through `nw_shelllogic::cmd::dispatch` (Electron
//!   main validation, F4 §3.3) then the sidecar `handle` rules (non-object ->
//!   error, unknown verb -> `error where=stdin err="unknown command: X"`,
//!   `quit` -> stop). Every engine message is mirrored to billing `observe`
//!   and errors are written to the day log (F4 §7).
//! * `HostOptions::fake = true`: no real engines; a fake engine emits the
//!   nw-ui-state fixture messages on a timer (for app smoke runs and
//!   screenshots) and answers commands with plausible fake replies.
//!
//! Threads: engines emit on an INNER bus; a forwarder thread passes each
//! message through billing `observe` + the day log, then to the UI bus. A
//! router thread reads UI commands and runs gate + handle.

mod fake;

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::JoinHandle;
use std::time::Duration;

use crossbeam_channel::RecvTimeoutError;
use nw_bus::{CmdHandler, EngineSide, Shared, UiSide};
use nw_shelllogic::cmd::{BILLING_VERBS, CmdDecision, ai_refuse_message, dispatch};
use nw_shelllogic::daylog::DayLog;
use serde_json::{Value, json};

pub use fake::TICK as FAKE_TICK;

pub struct HostOptions {
    pub cfg: nw_core::Config,
    pub fake: bool,
}

pub struct Host {
    pub ui: UiSide,
    quit: Arc<AtomicBool>,
    shared: Arc<Shared>,
    threads: Vec<JoinHandle<()>>,
    net: Option<Arc<nw_engine_net::NetEngine>>,
    ai: Option<Arc<nw_engine_ai::AiEngine>>,
    dns: Option<Arc<nw_engine_dns::DnsEngine>>,
}

/// Total time `shutdown` waits for threads before detaching them.
pub const SHUTDOWN_WAIT: Duration = Duration::from_secs(2);
const POLL: Duration = Duration::from_millis(100);

impl Host {
    /// Stop engines (sets `shared.stop`), join with a bounded wait.
    pub fn shutdown(self) {
        let Host {
            ui,
            shared,
            threads,
            net,
            ai,
            dns,
            ..
        } = self;
        shared.stop.set();
        drop(ui);
        let (tx, rx) = std::sync::mpsc::channel();
        // ponytail: threads still running after SHUTDOWN_WAIT are detached
        // (they die with the process); a per-engine cancel is the upgrade.
        let joiner = std::thread::spawn(move || {
            for t in threads {
                let _ = t.join();
            }
            // The router (joined above) held the other Arc clones.
            if let Some(n) = net.and_then(|a| Arc::try_unwrap(a).ok()) {
                n.join();
            }
            if let Some(a) = ai.and_then(|a| Arc::try_unwrap(a).ok()) {
                a.join();
            }
            if let Some(d) = dns.and_then(|a| Arc::try_unwrap(a).ok()) {
                d.join();
            }
            let _ = tx.send(());
        });
        if rx.recv_timeout(SHUTDOWN_WAIT).is_ok() {
            let _ = joiner.join();
        } else {
            log::warn!("host shutdown: threads still running after {SHUTDOWN_WAIT:?}, detached");
        }
    }
    /// True once a `quit` command was processed (the app then exits).
    /// Tell the engines the widget HWND (sidecar `fg_widget` verb). Not a bus
    /// command: Electron main never forwarded it from the renderer, so the
    /// app sets it directly (controller contract, wave 4 barrier).
    pub fn set_widget_hwnd(&self, hwnd: isize) {
        self.shared
            .fg_widget
            .store(hwnd, std::sync::atomic::Ordering::Relaxed);
    }

    /// Gate handle for outbound non-probe egress (updater). Open only when the
    /// egress is observed, verified OK and not Iranian (fail-closed).
    pub fn egress_gate(&self) -> impl Fn() -> bool + Send + 'static {
        let geo = self.shared.geo.clone();
        move || {
            let e = geo.egress_verdict();
            e.generation.is_some() && e.ok && !e.iran && !e.blocked
        }
    }

    pub fn quit_requested(&self) -> bool {
        self.quit.load(Ordering::Relaxed)
    }
}

pub fn start(opts: HostOptions) -> Host {
    boot(opts, None)
}

/// Same as `start` but with a waker run after every engine message (the app
/// uses it to schedule a GPUI refresh).
pub fn start_with_wake(opts: HostOptions, wake: Arc<dyn Fn() + Send + Sync>) -> Host {
    boot(opts, Some(wake))
}

fn boot(opts: HostOptions, wake: Option<Arc<dyn Fn() + Send + Sync>>) -> Host {
    let HostOptions { cfg, fake } = opts;
    let (out, ui) = nw_bus::pair(wake);
    let (inner, inner_ui) = nw_bus::pair(None);
    // real_shared only builds the geo gate; nothing touches the network
    // until an engine uses it.
    let shared = nw_engine_net::real_shared();
    let quit = Arc::new(AtomicBool::new(false));
    let mut threads = Vec::new();

    // sidecar.py:2635-2640. Messages queue on the inner bus until the
    // forwarder starts below, so nothing is lost and the order holds.
    inner.emit(
        "hello",
        json!({"pid": std::process::id(), "refresh": nw_core::REFRESH_SECS}),
    );
    let mut handlers: Vec<Arc<dyn CmdHandler>> = Vec::new();
    let (mut net, mut ai, mut dns) = (None, None, None);
    if fake {
        let (f, t) = fake::spawn(inner.clone(), shared.clone());
        threads.push(t);
        handlers.push(f);
    } else {
        // AI first: it emits the cached reading synchronously.
        let a = Arc::new(nw_engine_ai::spawn_real(
            &cfg,
            inner.clone(),
            shared.clone(),
        ));
        let n = Arc::new(nw_engine_net::spawn_real(
            &cfg,
            inner.clone(),
            shared.clone(),
        ));
        handlers.push(n.clone());
        handlers.push(a.clone());
        let d = Arc::new(nw_engine_dns::spawn_real(
            &cfg,
            inner.clone(),
            shared.clone(),
        ));
        handlers.push(d.clone());
        (net, ai, dns) = (Some(n), Some(a), Some(d));
    }
    // Billing replies come from Electron main, not the sidecar: UI bus.
    let billing = Arc::new(nw_billing::Billing::new(&cfg, out.clone()));
    handlers.push(billing.clone());
    inner.emit("ready", json!({}));

    let mut log = DayLog::open_default(&cfg);
    let (fwd_out, fwd_shared) = (out.clone(), shared.clone());
    threads.push(std::thread::spawn(move || {
        let observe = |m: &Value| billing.observe(m);
        loop {
            if let Some(m) = inner_ui.recv_timeout(POLL) {
                forward(m, &observe, &mut log, &fwd_out);
            }
            if fwd_shared.stop.is_set() {
                for m in inner_ui.drain() {
                    forward(m, &observe, &mut log, &fwd_out);
                }
                break;
            }
        }
    }));

    let ctx = Ctx {
        handlers,
        inner,
        out,
        shared: shared.clone(),
        quit: quit.clone(),
    };
    threads.push(std::thread::spawn(move || {
        loop {
            match ctx.out.commands().recv_timeout(POLL) {
                Ok(c) => route(&c, &ctx),
                Err(RecvTimeoutError::Timeout) => {}
                // stdin EOF (sidecar.py:2499): the UI is gone.
                Err(RecvTimeoutError::Disconnected) => ctx.shared.stop.set(),
            }
            if ctx.shared.stop.is_set() {
                break;
            }
        }
    }));

    Host {
        ui,
        quit,
        shared,
        threads,
        net,
        ai,
        dns,
    }
}

/// What the router needs. `inner` = sidecar-side emits (mirrored to billing
/// and the day log); `out` = Electron-main-side replies straight to the UI.
struct Ctx {
    handlers: Vec<Arc<dyn CmdHandler>>,
    inner: EngineSide,
    out: EngineSide,
    shared: Arc<Shared>,
    quit: Arc<AtomicBool>,
}

impl Ctx {
    fn stop(&self) {
        self.quit.store(true, Ordering::Relaxed);
        self.shared.stop.set();
    }
}

/// Electron main gate (main.js:1482-1536) for one UI command.
fn route(c: &Value, ctx: &Ctx) {
    match dispatch(c) {
        CmdDecision::Quit => ctx.stop(),
        // main.js opened it itself; here the net engine owns `open` (W4 table).
        CmdDecision::Open(href) => handle(&json!({"cmd": "open", "url": href}), ctx),
        CmdDecision::Billing { action, id } => {
            if let Some((verb, _)) = BILLING_VERBS.iter().find(|(_, a)| *a == action) {
                handle(&json!({"cmd": verb, "id": id}), ctx);
            }
        }
        CmdDecision::Sidecar(v) => handle(&v, ctx),
        CmdDecision::RefuseAi(verb) => ctx.out.send(ai_refuse_message(&verb)),
        CmdDecision::RefusedOpen => log::debug!("cmd refused open"),
        CmdDecision::RefuseSilent(verb) => log::debug!("cmd refused {verb}"),
        CmdDecision::DropUnknown(verb) => {
            log::debug!(
                "cmd dropped unknown verb {}",
                verb.as_deref().unwrap_or("null")
            )
        }
    }
}

/// sidecar.py:2392-2486 `handle`, with the verb table replaced by the
/// handlers in order (net, ai, billing).
fn handle(cmd: &Value, ctx: &Ctx) {
    let Some(o) = cmd.as_object() else {
        ctx.inner.error("stdin", "command must be a JSON object");
        return;
    };
    let name = match o.get("cmd") {
        None => "",
        Some(Value::String(s)) => s.as_str(),
        Some(_) => {
            ctx.inner.error("stdin", "cmd must be a string");
            return;
        }
    };
    if name == "quit" {
        ctx.stop();
        return;
    }
    // `refresh` wakes BOTH loops (sidecar.py sets refresh_now AND ai_now):
    // the AI engine returns false for it, the net engine true, so every
    // engine must see it (wave-4 barrier contract fix, nw-engine-ai report).
    if name == "refresh" {
        let mut hit = false;
        for h in ctx.handlers.iter() {
            hit |= h.handle(cmd);
        }
        if hit {
            return;
        }
    } else if ctx.handlers.iter().any(|h| h.handle(cmd)) {
        return;
    }
    let shown = if name.is_empty() { "(missing)" } else { name };
    ctx.inner
        .error("stdin", &format!("unknown command: {shown}"));
}

/// One engine message on its way to the UI: billing sees it
/// (`noteBillingSource`), an `error` is mirrored to the day log (the
/// console.error mirror, main.js:46-48), then it goes out unchanged.
fn forward(m: Value, observe: &dyn Fn(&Value), log: &mut DayLog, out: &EngineSide) {
    observe(&m);
    if m.get("t").and_then(Value::as_str) == Some("error") {
        log.write(&error_line(&m));
    }
    out.send(m);
}

/// `[sidecar] error <where>: <err>`, control characters flattened so one
/// message is one log line.
fn error_line(m: &Value) -> String {
    let s = |k: &str| match m.get(k) {
        Some(Value::String(s)) => s.clone(),
        Some(v) => v.to_string(),
        None => String::new(),
    };
    format!("[sidecar] error {}: {}", s("where"), s("err"))
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect()
}

#[cfg(test)]
mod tests;
