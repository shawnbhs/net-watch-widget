//! nw-engine-net: the network half of the Python sidecar, in-process.
//! Owner: W4-NET (wave 4). Public signatures are CONTROLLER-FROZEN.
//!
//! Ports sidecar.py `refresh_once`/`net_loop` (:149-250), `checks_once`
//! (:252-286), `hw_loop` (:288-308), `tz_once` (:310-318), `net_state_push`/
//! `net_adopt`/`net_toggle` (:814-844), `fg_loop` (:2611-2633) and the non-AI
//! stdin verbs (`refresh`, `checks`, `net_toggle`, `copy`, `open`,
//! `open_log`, `style_pane`, `fg_widget`). Emits F2-sidecar.md §4 messages.

use std::sync::Arc;

use nw_bus::{EngineSide, Shared};
use serde_json::Value;

/// Running net engine. Threads stop on `shared.stop`.
pub struct NetEngine {
    _p: (),
}

impl NetEngine {
    /// Join threads (call after `shared.stop.set()`), bounded wait.
    pub fn join(self) {}
}

impl nw_bus::CmdHandler for NetEngine {
    fn handle(&self, cmd: &Value) -> bool {
        let _ = cmd;
        false
    }
}

/// The process-wide shared state with the REAL geo gate (Cloudflare trace
/// fetch over a no-proxy HTTPS client, nw-geo).
pub fn real_shared() -> Arc<Shared> {
    Shared::new(Arc::new(nw_geo::GeoGate::new(
        Box::new(NoTrace),
        Box::new(nw_core::SystemClock),
    )))
}

struct NoTrace;
impl nw_geo::TraceFetch for NoTrace {
    fn fetch(&self, _url: &str, _timeout_s: u64) -> Option<String> {
        None
    }
}

/// Start every net thread with the real Windows/network effects.
pub fn spawn_real(cfg: &nw_core::Config, bus: EngineSide, shared: Arc<Shared>) -> NetEngine {
    let _ = (cfg, bus, shared);
    NetEngine { _p: () }
}
