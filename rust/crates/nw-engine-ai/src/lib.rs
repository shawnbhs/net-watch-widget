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
//!
//! Layout: [`fx`] = effect seams + real impls, [`core`] = core.py §13-16,
//! [`side`] = sidecar AI half. Every effect is injected so the tests are
//! offline; [`spawn_real`] wires the wave-3 crates.

pub mod core;
pub mod fx;
pub mod side;

#[cfg(test)]
mod tests;
#[cfg(test)]
mod tests_w6;

use std::sync::{Arc, OnceLock};
use std::thread::JoinHandle;

use nw_bus::{EngineSide, Shared};
use parking_lot::{Condvar, Mutex};
use serde_json::Value;

use crate::core::{Core, CoreDeps};
use crate::fx::{
    DpapiStore, Fx, FxClock, LoginPort, ProvIdentity, RealDiscovery, RealFx, SharedStore,
    TransportHttp,
};
use crate::side::{Ai, LoginBridge, field_str};

/// The running AI engine (one per process).
pub struct AiEngine {
    ai: Arc<Ai>,
    threads: Mutex<Vec<JoinHandle<()>>>,
    /// Count of running verb threads; `settle`/`join` wait on the condvar.
    running: Arc<(Mutex<usize>, Condvar)>,
}

impl AiEngine {
    /// Build an engine over an already-wired [`Ai`] (tests, alternate hosts).
    /// Starts nothing.
    pub fn from_parts(ai: Arc<Ai>) -> Self {
        Self {
            ai,
            threads: Mutex::new(Vec::new()),
            running: Arc::new((Mutex::new(0), Condvar::new())),
        }
    }

    /// The wired sidecar state (for hosts and tests).
    pub fn ai(&self) -> &Arc<Ai> {
        &self.ai
    }

    fn spawn(&self, name: &str, f: impl FnOnce(Arc<Ai>) + Send + 'static) {
        let ai = self.ai.clone();
        let running = self.running.clone();
        *running.0.lock() += 1;
        let guard = running.clone();
        match std::thread::Builder::new()
            .name(name.into())
            .spawn(move || {
                f(ai);
                *guard.0.lock() -= 1;
                guard.1.notify_all();
            }) {
            Ok(h) => {
                let mut t = self.threads.lock();
                t.retain(|h| !h.is_finished());
                t.push(h);
            }
            Err(_) => *running.0.lock() -= 1,
        }
    }

    /// Wait until every spawned verb thread finished (tests), bounded.
    pub fn settle(&self, secs: f64) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs_f64(secs);
        self.wait_idle(deadline);
    }

    /// Join threads (call after `shared.stop.set()`), bounded: the loops
    /// exit on `stop`; a sign-in still waiting on a human is detached.
    pub fn join(self) {
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(3);
        let idle = self.wait_idle(deadline);
        let hs: Vec<_> = self.threads.lock().drain(..).collect();
        for h in hs {
            // A thread past the deadline (sign-in waiting on a human) is detached.
            if idle || h.is_finished() {
                let _ = h.join();
            }
        }
    }

    /// Block until no verb thread runs or `deadline` passes (no polling).
    fn wait_idle(&self, deadline: std::time::Instant) -> bool {
        let (n, cv) = &*self.running;
        let mut n = n.lock();
        while *n > 0 {
            if cv.wait_until(&mut n, deadline).timed_out() {
                return false;
            }
        }
        true
    }
}

/// `cmd.get("id")` as the account id string ("" for null/missing).
fn id_of(cmd: &Value) -> String {
    match cmd.get("id") {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Null) | None => String::new(),
        Some(v) => v.to_string(),
    }
}

/// `x if isinstance(x, str) else None`.
fn str_or_none(cmd: &Value, k: &str) -> Option<String> {
    cmd.get(k).and_then(Value::as_str).map(String::from)
}

impl nw_bus::CmdHandler for AiEngine {
    /// sidecar.py:2392-2486, the AI verbs, with the same thread-vs-inline
    /// split. `refresh` wakes the AI loop and returns false so the net
    /// engine still gets it (sidecar.py:2404-2406 sets both events).
    fn handle(&self, cmd: &Value) -> bool {
        let Some(name) = cmd.get("cmd").and_then(Value::as_str) else {
            return false;
        };
        let ai = &self.ai;
        match name {
            "refresh" => {
                ai.shared.ai_now.set();
                return false;
            }
            "ai_refresh" => ai.shared.ai_now.set(),
            "ai_login" => {
                let which = field_str(cmd, "which", "claude");
                self.spawn("ai-login", move |ai| ai.isolated_login(&which, "", None));
            }
            "ai_accounts_list" => side::accounts_emit(&ai.core, &ai.bus, "", "", vec![]),
            "ai_providers" => ai.providers_emit(),
            "ai_account_add" => {
                let provider = field_str(cmd, "provider", "");
                let label = field_str(cmd, "label", "").trim().to_string();
                self.spawn("ai-login", move |ai| {
                    ai.isolated_login(&provider, &label, None)
                });
            }
            "ai_account_login" => {
                let id = id_of(cmd);
                self.spawn("ai-login", move |ai| {
                    ai.isolated_login("", "", Some(id.as_str()).filter(|s| !s.is_empty()))
                });
            }
            "ai_login_cancel" => ai.login_cancel(),
            "ai_account_remove" => ai.account_remove(&id_of(cmd)),
            "ai_account_rename" => {
                let label = field_str(cmd, "label", "").trim().to_string();
                ai.account_rename(&id_of(cmd), &label);
            }
            "ai_account_refresh" => {
                let id = id_of(cmd);
                self.spawn("ai-refresh", move |ai| ai.account_refresh(&id));
            }
            "ai_cred_scan" => self.spawn("ai-scan", |ai| ai.cred_scan()),
            "ai_cred_import" => {
                let p = str_or_none(cmd, "provider").unwrap_or_default();
                let path = str_or_none(cmd, "path");
                let label = str_or_none(cmd, "label");
                self.spawn("ai-import", move |ai| {
                    ai.cred_import(&p, path.as_deref(), label.as_deref())
                });
            }
            "ai_windsurf_cached" => self.spawn("ai-windsurf", |ai| ai.windsurf_cached()),
            _ => return false,
        }
        true
    }
}

/// Lazily built isolated-login stack: building it enumerates WSL homes
/// (can wake a stopped distro), so it happens on first use, off startup.
struct LazyLogin {
    cfg: nw_core::Config,
    core: Arc<Core>,
    bus: EngineSide,
    shared: Arc<Shared>,
    cell: OnceLock<Arc<dyn LoginPort>>,
}

struct VaultFp(Arc<Core>);
impl nw_login::sandbox::CredFingerprint for VaultFp {
    fn fingerprint(&self, provider: &str, cred: &Value) -> Option<String> {
        self.0
            .vault
            .as_ref()?
            .cred_fingerprint(provider, cred, None)
    }
}

struct ProvStatus;
impl nw_login::sandbox::ProviderStatus for ProvStatus {
    fn status(&self, provider: &str) -> Option<String> {
        nw_providers::provider(provider).map(|p| p.status.to_string())
    }
}

impl LazyLogin {
    fn get(&self) -> &Arc<dyn LoginPort> {
        self.cell.get_or_init(|| {
            use nw_login::orchestrator::LoginOrchestrator;
            use nw_login::sandbox::{RealTicker, SandboxManager};
            let homes = nw_vault::wsl_homes();
            let mut dirs: Vec<std::path::PathBuf> = Vec::new();
            for p in ["claude", "codex"] {
                for c in nw_vault::cli_cred_paths(&self.cfg, p, &homes) {
                    if let Some(d) = std::path::Path::new(&c).parent() {
                        dirs.push(d.to_path_buf());
                    }
                }
            }
            let ticker = Arc::new(RealTicker::default());
            let sm = SandboxManager::new(
                nw_login::spec::PathContext::from_system(dirs),
                nw_login::spec::LoginSettings::load_default(),
                std::env::vars().collect(),
                Arc::new(nw_login::proc::RealLauncher),
                Arc::new(nw_login::proc::RealWslPath),
                Some(Arc::new(VaultFp(self.core.clone()))),
                Some(Arc::new(ProvStatus)),
                ticker.clone(),
            );
            let host = Arc::new(LoginBridge {
                core: self.core.clone(),
                bus: self.bus.clone(),
                shared: self.shared.clone(),
            });
            let orch = Arc::new(LoginOrchestrator::new(Arc::new(Arc::new(sm)), host, ticker));
            Arc::new(orch)
        })
    }
}

impl LoginPort for LazyLogin {
    fn isolated_login(&self, provider: &str, label: &str, account_id: Option<&str>) {
        self.get().isolated_login(provider, label, account_id);
    }
    fn cancel(&self) {
        self.get().cancel();
    }
    fn supported(&self, pid: &str) -> bool {
        self.get().supported(pid)
    }
}

/// core.py:2702-2705 + sidecar.py:322 paths from `cfg`.
fn real_paths(cfg: &nw_core::Config) -> (Vec<String>, Vec<String>, String) {
    let home = cfg.home();
    let j = |a: &str, b: &str| home.join(a).join(b).to_string_lossy().into_owned();
    let claude = core::cred_paths(cfg, "CLAUDE_CRED_PATHS", &j(".claude", ".credentials.json"));
    let codex = core::cred_paths(cfg, "CODEX_CRED_PATHS", &j(".codex", "auth.json"));
    let cache_default = home
        .join(".ipbar_ai_cache.json")
        .to_string_lossy()
        .into_owned();
    let cache = cfg.expand(&cfg.str("AI_CACHE_FILE", &cache_default));
    (claude, codex, cache)
}

/// nw-credsources candidate aging for the vault's CLI import.
fn aging(cfg: nw_core::Config) -> nw_vault::AgingFn {
    Box::new(move |provider: &str| {
        let clock = nw_core::SystemClock;
        let acc = nw_credsources::CliPaths {
            cfg: &cfg,
            wsl_homes: None,
        };
        let mut c = nw_credsources::Ctx::new(&cfg, &clock, &acc);
        c.cred_expiry = Some(nw_providers::cred_expiry);
        nw_credsources::cli_cred_candidates(&c, provider)
            .into_iter()
            .map(|cand| {
                (
                    cand.path,
                    nw_vault::CandVerdict {
                        state: Some(cand.state.to_string()),
                        reason: cand.reason,
                    },
                )
            })
            .collect()
    })
}

/// Emit the cached reading (`ai_cache_emit`, sidecar.py:437-456) synchronously,
/// then start ai_loop, ai_migrate and the keepalive threads.
pub fn spawn_real(cfg: &nw_core::Config, bus: EngineSide, shared: Arc<Shared>) -> AiEngine {
    let fx: Arc<dyn Fx> = Arc::new(RealFx);
    let store: Arc<dyn nw_vault::SecretStore> =
        Arc::new(DpapiStore(nw_secrets::Secrets::from_config(cfg)));
    let vault = nw_vault::Vault::open(
        cfg,
        Box::new(SharedStore(store.clone())),
        Box::new(ProvIdentity),
    );
    let policy =
        Arc::new(nw_policy::Policy::new(cfg.clone()).with_clock(Arc::new(FxClock(fx.clone()))));
    let (claude_paths, codex_paths, cache_path) = real_paths(cfg);
    let core = Arc::new(Core::new(CoreDeps {
        fx,
        http: Arc::new(TransportHttp {
            geo: shared.geo.clone(),
        }),
        geo: shared.geo.clone(),
        policy,
        vault: Some(Arc::new(vault)),
        store: Some(store),
        cli: Arc::new(nw_vault::FsCliSource::new(cfg.clone()).with_aging(aging(cfg.clone()))),
        claude_paths,
        codex_paths,
    }));
    let login: Arc<dyn LoginPort> = Arc::new(LazyLogin {
        cfg: cfg.clone(),
        core: core.clone(),
        bus: bus.clone(),
        shared: shared.clone(),
        cell: OnceLock::new(),
    });
    let ai = Arc::new(Ai {
        core,
        bus,
        shared,
        cache_path,
        discovery: Some(Arc::new(RealDiscovery { cfg: cfg.clone() })),
        login: Some(login),
    });
    start(ai)
}

/// sidecar.py:2637-2639 (AI part): cached reading first, synchronously,
/// then the `ai_loop`, `ai_migrate` and keepalive threads.
pub fn start(ai: Arc<Ai>) -> AiEngine {
    ai.cache_emit();
    let eng = AiEngine::from_parts(ai);
    eng.spawn("ai-loop", |ai| ai.run_loop());
    eng.spawn("ai-migrate", |ai| ai.migrate());
    eng.spawn("ai-keepalive", |ai| {
        // core.py:3268 `ai_keepalive_once` every AI_KEEPALIVE (1800 s).
        while !ai.shared.stop.wait(core::AI_KEEPALIVE) {
            let s = ai.shared.snap();
            ai.core
                .keepalive_once(s.ip.as_deref(), Some(s.code.as_str()));
        }
    });
    eng
}
