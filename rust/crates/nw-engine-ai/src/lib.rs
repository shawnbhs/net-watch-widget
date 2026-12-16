//! nw-engine-ai: the AI half of the Python sidecar + core.py AI orchestration.
//! Owner: W4-AI (wave 4). Public signatures are CONTROLLER-FROZEN.
//!
//! Ports sidecar.py :320-2390 (AI cache, ai_loop/ai_tick, holds, accounts
//! verbs, refresh, rename/remove, migrate, cred scan/import, windsurf cache,
//! isolated login orchestration via nw-login) and core.py §13-16 (vault poll,
//! keepalive, CLI adopt/write-back, subscription cache, legacy pair,
//! snapshot). AI verbs: ai_refresh, ai_login, ai_accounts_list, ai_providers,
//! ai_account_add/login/remove/rename/refresh, ai_login_cancel, ai_cred_scan,
//! ai_cred_import, ai_windsurf_cached.

use std::sync::Arc;

use nw_bus::{EngineSide, Shared};
use serde_json::Value;

pub struct AiEngine {
    _p: (),
}

impl AiEngine {
    pub fn join(self) {}
}

impl nw_bus::CmdHandler for AiEngine {
    fn handle(&self, cmd: &Value) -> bool {
        let _ = cmd;
        false
    }
}

/// Emit the cached reading (`ai_cache_emit`, sidecar.py:437-456) synchronously,
/// then start ai_loop, ai_migrate and the keepalive threads.
pub fn spawn_real(cfg: &nw_core::Config, bus: EngineSide, shared: Arc<Shared>) -> AiEngine {
    let _ = (cfg, bus, shared);
    AiEngine { _p: () }
}
