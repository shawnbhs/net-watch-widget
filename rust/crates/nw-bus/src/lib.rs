//! nw-bus: the in-process replacement for the Python sidecar's stdin/stdout
//! NDJSON pipe (F2-sidecar.md §3, §4). CONTROLLER-OWNED, import-only.
//!
//! * Engine -> UI: [`Msg`] = one sidecar message as a `serde_json::Value`
//!   object with a `t` field, byte-for-byte the shape `sidecar.py:emit` wrote.
//!   The UI feeds it to `nw_uilogic::sidecar::reduce` unchanged, so every
//!   reducer test from wave 3 still pins the contract.
//! * UI -> Engine: [`Cmd`] = one stdin command object `{"cmd": "...", ...}`
//!   (sidecar.py:2392-2480). Electron's main-process validation
//!   (`nw_shelllogic::cmd::dispatch`) runs in the UI before `send`.
//!
//! Both directions are unbounded crossbeam channels: the engine never blocks
//! on a slow UI and vice versa (sidecar emit never blocked either).

use crossbeam_channel::{Receiver, Sender, TryRecvError, unbounded};
use serde_json::{Map, Value};

/// One engine -> UI message (`{"t": kind, ...fields}`).
pub type Msg = Value;
/// One UI -> engine command (`{"cmd": name, ...fields}`).
pub type Cmd = Value;

/// `emit(kind, **fields)` (sidecar.py:107-118): adds `t`, never fails.
/// A non-object `fields` is replaced by `{}` (Python kwargs are always a dict).
pub fn msg(kind: &str, fields: Value) -> Msg {
    let mut m = match fields {
        Value::Object(m) => m,
        _ => Map::new(),
    };
    m.insert("t".into(), Value::String(kind.into()));
    Value::Object(m)
}

/// `{"t":"error","where":w,"err":e}` (sidecar.py, every failure path).
pub fn error(where_: &str, err: &str) -> Msg {
    msg("error", serde_json::json!({ "where": where_, "err": err }))
}

/// `{"cmd": name, ...fields}`.
pub fn cmd(name: &str, fields: Value) -> Cmd {
    let mut m = match fields {
        Value::Object(m) => m,
        _ => Map::new(),
    };
    m.insert("cmd".into(), Value::String(name.into()));
    Value::Object(m)
}

/// Engine side of the bus. Cloneable: every worker thread holds one.
#[derive(Clone)]
pub struct EngineSide {
    out: Sender<Msg>,
    cmds: Receiver<Cmd>,
    wake: Option<std::sync::Arc<dyn Fn() + Send + Sync>>,
}

impl EngineSide {
    /// `emit`: send one message; wakes the UI if a waker is set. A closed UI
    /// is not an error (sidecar.py:115-117 set `_STOP` instead).
    pub fn emit(&self, kind: &str, fields: Value) {
        self.send(msg(kind, fields));
    }
    pub fn send(&self, m: Msg) {
        if self.out.send(m).is_ok()
            && let Some(w) = &self.wake
        {
            w();
        }
    }
    pub fn error(&self, where_: &str, err: &str) {
        self.send(error(where_, err));
    }
    /// The command stream (stdin_loop's source).
    pub fn commands(&self) -> &Receiver<Cmd> {
        &self.cmds
    }
    /// True once the UI side was dropped (stdout closed in Python terms).
    pub fn ui_gone(&self) -> bool {
        matches!(self.cmds.try_recv(), Err(TryRecvError::Disconnected)) && self.cmds.is_empty()
    }
}

/// UI side of the bus.
pub struct UiSide {
    inbox: Receiver<Msg>,
    cmds: Sender<Cmd>,
}

impl UiSide {
    /// Drain every pending message (the React rAF batch, useSidecar.js:44-76).
    pub fn drain(&self) -> Vec<Msg> {
        self.inbox.try_iter().collect()
    }
    /// Blocking receive with timeout (for tests / headless runs).
    pub fn recv_timeout(&self, d: std::time::Duration) -> Option<Msg> {
        self.inbox.recv_timeout(d).ok()
    }
    /// `window.nw.send(cmd)`. Returns false when the engine is gone.
    pub fn send(&self, c: Cmd) -> bool {
        self.cmds.send(c).is_ok()
    }
    pub fn sender(&self) -> Sender<Cmd> {
        self.cmds.clone()
    }
}

/// Build a connected pair. `wake` runs on the engine thread after every
/// message (the UI uses it to schedule a GPUI refresh); keep it cheap.
pub fn pair(wake: Option<std::sync::Arc<dyn Fn() + Send + Sync>>) -> (EngineSide, UiSide) {
    let (out_tx, out_rx) = unbounded();
    let (cmd_tx, cmd_rx) = unbounded();
    (
        EngineSide {
            out: out_tx,
            cmds: cmd_rx,
            wake,
        },
        UiSide {
            inbox: out_rx,
            cmds: cmd_tx,
        },
    )
}

// ---------------------------------------------------------------- shared engine state

/// A Python `threading.Event`: set / clear / wait-with-timeout.
#[derive(Default)]
pub struct Wake {
    flag: parking_lot::Mutex<bool>,
    cv: parking_lot::Condvar,
}

impl Wake {
    pub fn set(&self) {
        *self.flag.lock() = true;
        self.cv.notify_all();
    }
    pub fn clear(&self) {
        *self.flag.lock() = false;
    }
    pub fn is_set(&self) -> bool {
        *self.flag.lock()
    }
    /// Wait up to `secs` (<= 0 = no wait). Returns whether it is set. Does
    /// NOT clear, exactly like `Event.wait`.
    pub fn wait(&self, secs: f64) -> bool {
        let mut g = self.flag.lock();
        if !*g && secs > 0.0 && secs.is_finite() {
            self.cv
                .wait_for(&mut g, std::time::Duration::from_secs_f64(secs));
        }
        *g
    }
}

/// sidecar.py `_state` (:123-134): what the net loop knows, read by the AI
/// side and the login gate (`_state.get("ip")`, `_state.get("code")`, `p1`,
/// `loss1`).
#[derive(Clone, Debug, PartialEq)]
pub struct NetSnap {
    pub ip: Option<String>,
    pub ip2: Option<String>,
    pub checks_ip: Option<String>,
    pub code: String,
    pub net_up: bool,
    pub net_busy: bool,
    pub tz: String,
    pub p1: String,
    pub loss1: u32,
}

impl Default for NetSnap {
    fn default() -> Self {
        Self {
            ip: None,
            ip2: None,
            checks_ip: None,
            code: "?".into(),
            net_up: true,
            net_busy: false,
            tz: String::new(),
            p1: "?".into(),
            loss1: 0,
        }
    }
}

/// Process-wide engine state shared by nw-engine-net and nw-engine-ai
/// (replaces the sidecar module globals and core's geo/egress globals).
pub struct Shared {
    pub net: parking_lot::Mutex<NetSnap>,
    /// core.py geo gate + egress evidence + AI latch (one per process).
    pub geo: std::sync::Arc<nw_geo::GeoGate>,
    /// `_refresh_now` (sidecar.py:136).
    pub refresh_now: Wake,
    /// `_ai_now` (sidecar.py:495).
    pub ai_now: Wake,
    /// `_STOP` (sidecar.py:80).
    pub stop: Wake,
    /// `_FG["widget"]` (sidecar.py:2517): the widget HWND to ignore.
    pub fg_widget: std::sync::atomic::AtomicIsize,
}

impl Shared {
    pub fn new(geo: std::sync::Arc<nw_geo::GeoGate>) -> std::sync::Arc<Self> {
        std::sync::Arc::new(Self {
            net: parking_lot::Mutex::new(NetSnap::default()),
            geo,
            refresh_now: Wake::default(),
            ai_now: Wake::default(),
            stop: Wake::default(),
            fg_widget: std::sync::atomic::AtomicIsize::new(0),
        })
    }
    pub fn snap(&self) -> NetSnap {
        self.net.lock().clone()
    }
}

/// What every engine returns to the app's command router (sidecar.py
/// `handle`, :2392-2486, is ported by the app over these).
pub trait CmdHandler: Send + Sync {
    /// Handle `cmd` if its verb is yours; return false to pass it on.
    fn handle(&self, cmd: &Value) -> bool;
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::time::Duration;

    #[test]
    fn msg_adds_t_and_keeps_fields() {
        let m = msg("net", json!({"ip": "1.2.3.4"}));
        assert_eq!(m, json!({"ip": "1.2.3.4", "t": "net"}));
        assert_eq!(msg("ready", Value::Null), json!({"t": "ready"}));
        assert_eq!(
            error("stdin", "boom"),
            json!({"where": "stdin", "err": "boom", "t": "error"})
        );
        assert_eq!(
            cmd("copy", json!({"text": "x"})),
            json!({"text": "x", "cmd": "copy"})
        );
    }

    #[test]
    fn roundtrip_and_wake() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let n = std::sync::Arc::new(AtomicUsize::new(0));
        let n2 = n.clone();
        let (e, u) = pair(Some(std::sync::Arc::new(move || {
            n2.fetch_add(1, Ordering::SeqCst);
        })));
        e.emit("hello", json!({"pid": 1, "refresh": 3}));
        e.error("net", "x");
        assert_eq!(u.drain().len(), 2);
        assert_eq!(n.load(Ordering::SeqCst), 2);
        assert!(u.send(cmd("refresh", Value::Null)));
        assert_eq!(
            e.commands().recv_timeout(Duration::from_secs(1)).ok(),
            Some(json!({"cmd": "refresh"}))
        );
        assert!(!e.ui_gone());
        drop(u);
        assert!(e.ui_gone());
        e.emit("net", json!({})); // closed UI: no panic
    }

    #[test]
    fn wake_is_an_event() {
        let w = Wake::default();
        assert!(!w.wait(0.01));
        w.set();
        assert!(w.wait(5.0));
        assert!(w.is_set(), "wait does not clear");
        w.clear();
        assert!(!w.is_set());
        assert_eq!(NetSnap::default().code, "?");
    }
}
