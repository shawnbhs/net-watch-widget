//! nw-billing: billing.js + main.js billing gate (main.js:1220-1240, 1504-1509).
//! Owner: W4-BILL (wave 4). Public signatures are CONTROLLER-FROZEN.

use nw_bus::EngineSide;
use serde_json::Value;

pub struct Billing {
    _p: (),
}

impl Billing {
    pub fn new(cfg: &nw_core::Config, bus: EngineSide) -> Self {
        let _ = (cfg, bus);
        Self { _p: () }
    }
    /// `noteBillingSource` (main.js:1220-1226): sees every engine message.
    pub fn observe(&self, msg: &Value) {
        let _ = msg;
    }
}

impl nw_bus::CmdHandler for Billing {
    /// `billing_open` / `billing_collect` / `billing_forget`.
    fn handle(&self, cmd: &Value) -> bool {
        let _ = cmd;
        false
    }
}
