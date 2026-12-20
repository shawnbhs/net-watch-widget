//! Effect seams. Every side effect the AI engine has (clock, sleep, local
//! files, HTTP, vault bytes, credential discovery, isolated login) goes
//! through a trait here so the orchestration tests run offline and
//! deterministic. `real_*` items wire the wave-3 crates.

use std::path::Path;
use std::sync::Arc;

use nw_geo::GeoGate;
use nw_providers::{AiHttp, HttpReply};
use nw_vault::{ReadStatus, SecretStore, StoreError};
use serde_json::Value;

/// Clock, sleep and the few local-file operations core.py does itself
/// (`_read_json`, `_write_json_atomic`, `os.path.getmtime`).
pub trait Fx: Send + Sync {
    /// `time.time()`.
    fn now(&self) -> f64;
    /// `time.sleep` (spacing, store retry, save retry).
    fn sleep(&self, secs: f64);
    /// Local wall clock (h24, m, s) for `clock12()` (sidecar.py:83).
    fn local_hms(&self) -> (u32, u32, u32);
    /// core.py:2891 `_read_json`: any failure is `None`.
    fn read_json(&self, path: &str) -> Option<Value> {
        let b = std::fs::read(path).ok()?;
        serde_json::from_slice(&b).ok()
    }
    /// core.py:2899 `_write_json_atomic`: random tmp + fsync + replace, private (0600 on unix).
    fn write_json_atomic(&self, path: &str, doc: &Value) -> bool {
        match serde_json::to_vec(doc) {
            Ok(b) => nw_core::atomic_write_private(Path::new(path), &b).is_ok(),
            Err(_) => false,
        }
    }
    /// `os.path.getmtime`.
    fn mtime(&self, path: &str) -> Option<f64> {
        let m = std::fs::metadata(path).ok()?.modified().ok()?;
        m.duration_since(std::time::UNIX_EPOCH)
            .ok()
            .map(|d| d.as_secs_f64())
    }
}

/// The real clock and filesystem.
pub struct RealFx;

impl Fx for RealFx {
    fn now(&self) -> f64 {
        nw_core::now_epoch()
    }
    fn sleep(&self, secs: f64) {
        if secs.is_finite() && secs > 0.0 {
            std::thread::sleep(std::time::Duration::from_secs_f64(secs));
        }
    }
    fn local_hms(&self) -> (u32, u32, u32) {
        let t =
            time::OffsetDateTime::now_local().unwrap_or_else(|_| time::OffsetDateTime::now_utc());
        (t.hour().into(), t.minute().into(), t.second().into())
    }
}

/// `nw_core::Clock` view of an [`Fx`] (nw-policy takes a `Clock`).
pub struct FxClock(pub Arc<dyn Fx>);

impl nw_core::Clock for FxClock {
    fn now(&self) -> f64 {
        self.0.now()
    }
}

// ------------------------------------------------------------ transport

/// `aitransport.register_geo_provider(_ai_egress_verdict)` (core.py:2764):
/// evidence comes from the ONE process geo gate. A `None` generation (no
/// egress observed yet) is no evidence at all, so the request is denied.
pub struct GateEvidence(pub Arc<GeoGate>);

impl nw_transport::GeoEvidenceProvider for GateEvidence {
    fn evidence(&self) -> Option<nw_transport::Evidence> {
        let e = self.0.egress_verdict();
        Some(nw_transport::Evidence {
            r#gen: e.generation?,
            ok: e.ok,
            blocked: e.blocked,
            iran: e.iran,
            cc: e.cc,
            ip: e.ip.unwrap_or_default(),
            current_ip: e.current_ip.unwrap_or_default(),
            ts: e.ts,
        })
    }
}

/// `AiHttp` over `nw_transport::ai_request` (core.py:2977 `_http_json_headers`,
/// aiproviders `_request`): every AI request is geo-gated, fail closed.
pub struct TransportHttp {
    pub geo: Arc<GeoGate>,
}

impl AiHttp for TransportHttp {
    fn request(
        &self,
        method: &str,
        url: &str,
        headers: &[(String, String)],
        body: Option<&[u8]>,
        timeout_s: f64,
    ) -> HttpReply {
        let ev = GateEvidence(self.geo.clone());
        let r = nw_transport::ai_request(
            method,
            url,
            headers,
            body,
            timeout_s,
            &ev,
            &nw_core::SystemClock,
        );
        HttpReply {
            status: r.status,
            json: r.json,
            raw: r.raw,
            headers: r.headers,
        }
    }
}

// ------------------------------------------------------------ vault seams

/// nw-secrets (DPAPI envelope, aisecrets.py) as the vault's byte store.
pub struct DpapiStore(pub nw_secrets::Secrets);

impl SecretStore for DpapiStore {
    fn read(&self, path: &Path) -> (Option<Vec<u8>>, ReadStatus) {
        let r = self.0.read_secret_ex(path);
        let st = match r.status {
            nw_secrets::Status::Ok => ReadStatus::Ok,
            nw_secrets::Status::Absent => ReadStatus::Absent,
            nw_secrets::Status::Unreadable => ReadStatus::Unreadable,
            nw_secrets::Status::Error => ReadStatus::Error,
        };
        (r.data, st)
    }
    fn write(
        &self,
        path: &Path,
        data: &[u8],
        allow_unreadable_overwrite: bool,
    ) -> Result<(), StoreError> {
        match self.0.write_secret(path, data, allow_unreadable_overwrite) {
            Ok(_) => Ok(()),
            Err(nw_secrets::WriteError::Unreadable(_)) => Err(StoreError::Unreadable),
            Err(nw_secrets::WriteError::Verification(_)) => Err(StoreError::Verification),
            Err(nw_secrets::WriteError::Io(e)) => Err(StoreError::Io(e)),
        }
    }
}

/// A store shared between the vault (which owns a `Box`) and the engine
/// (which asks for the read status, see `Core::vault_unreadable`).
pub struct SharedStore(pub Arc<dyn SecretStore>);

impl SecretStore for SharedStore {
    fn read(&self, path: &Path) -> (Option<Vec<u8>>, ReadStatus) {
        self.0.read(path)
    }
    fn write(&self, path: &Path, data: &[u8], allow: bool) -> Result<(), StoreError> {
        self.0.write(path, data, allow)
    }
}

/// aiproviders durable identity for the vault (aiaccounts.py:750-776).
pub struct ProvIdentity;

impl nw_vault::Identity for ProvIdentity {
    fn candidates(&self, provider: &str, cred: &Value, cred_path: Option<&str>) -> Vec<String> {
        nw_providers::cred_fingerprint_candidates(provider, cred, cred_path.map(Path::new))
    }
    fn is_durable(&self, fp: &str) -> bool {
        nw_providers::is_durable_fingerprint(fp)
    }
}

// ------------------------------------------------------------ discovery

/// aicredsources as the sidecar uses it (sidecar.py:1161-1650). Local file
/// reads only; never geo-gated; never spawns.
pub trait Discovery: Send + Sync {
    /// `scan_all(include_creds=False)` serialised: `{generated_at,
    /// providers: [record...]}`. Carries no token material by construction.
    fn scan(&self) -> Result<Value, String>;
    fn provider_slugs(&self) -> Vec<String>;
    /// `cred_locations(provider)` records (`path`, `exists`, ...).
    fn cred_locations(&self, provider: &str) -> Vec<Value>;
    /// `read_cred(provider)` — `Ok` holds SECRETS: never log or emit it.
    fn read_cred(&self, provider: &str) -> Result<Value, String>;
    /// `windsurf_cached_plan()`.
    fn windsurf_cached_plan(&self) -> Value;
}

/// nw-credsources over the real machine.
pub struct RealDiscovery {
    pub cfg: nw_core::Config,
}

impl RealDiscovery {
    fn with<R>(&self, f: impl FnOnce(&nw_credsources::Ctx) -> R) -> R {
        let clock = nw_core::SystemClock;
        let acc = nw_credsources::CliPaths {
            cfg: &self.cfg,
            wsl_homes: None,
        };
        let mut c = nw_credsources::Ctx::new(&self.cfg, &clock, &acc);
        c.cred_expiry = Some(nw_providers::cred_expiry);
        c.max_stale = Some(nw_providers::CRED_MAX_STALE);
        f(&c)
    }
}

impl Discovery for RealDiscovery {
    fn scan(&self) -> Result<Value, String> {
        self.with(|c| {
            serde_json::to_value(nw_credsources::scan_all(c, false)).map_err(|e| e.to_string())
        })
    }
    fn provider_slugs(&self) -> Vec<String> {
        nw_credsources::provider_slugs()
            .into_iter()
            .map(String::from)
            .collect()
    }
    fn cred_locations(&self, provider: &str) -> Vec<Value> {
        self.with(|c| {
            nw_credsources::cred_locations(c, provider)
                .into_iter()
                .filter_map(|l| serde_json::to_value(l).ok())
                .collect()
        })
    }
    fn read_cred(&self, provider: &str) -> Result<Value, String> {
        self.with(|c| nw_credsources::read_cred(c, provider, false))
    }
    fn windsurf_cached_plan(&self) -> Value {
        self.with(nw_credsources::windsurf_cached_plan)
    }
}

// ------------------------------------------------------------ login

/// What the sidecar needs from the isolated-login module (sidecar.py
/// `isolated_login`, `ai_login_cancel`, `_login_capable`).
pub trait LoginPort: Send + Sync {
    /// Blocking; the caller runs it on its own thread.
    fn isolated_login(&self, provider: &str, label: &str, account_id: Option<&str>);
    fn cancel(&self);
    /// `_login_capable`: any doubt is false.
    fn supported(&self, pid: &str) -> bool;
}

impl<A: nw_login::orchestrator::LoginApi> LoginPort
    for Arc<nw_login::orchestrator::LoginOrchestrator<A>>
{
    fn isolated_login(&self, provider: &str, label: &str, account_id: Option<&str>) {
        nw_login::orchestrator::LoginOrchestrator::isolated_login(
            self, provider, label, account_id,
        );
    }
    fn cancel(&self) {
        nw_login::orchestrator::LoginOrchestrator::cancel(self);
    }
    fn supported(&self, pid: &str) -> bool {
        self.api.supported(pid).unwrap_or(false)
    }
}
