//! nw-engine-ai tests: FAKE data only, temp dirs only, no network, no
//! processes. Every harness scans every emitted message for the fake
//! secret marker `SECRET` on drop (F3 §10: no secret on the bus).

use std::collections::{HashMap, VecDeque};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

use base64::Engine;
use nw_bus::{CmdHandler, Shared, UiSide};
use nw_geo::{GeoGate, TraceFetch};
use nw_login::orchestrator::{LoginApi, LoginOrchestrator};
use nw_login::sandbox::{Cred, Ticker, WaitOutcome};
use nw_policy::Policy;
use nw_providers::{AiHttp, HttpReply};
use nw_vault::{CandVerdict, CliSource, PlainStore, ReadStatus, SecretStore, StoreError, Vault};
use parking_lot::Mutex;
use serde_json::{Value, json};

use crate::AiEngine;
use crate::core::{AI_REFRESH_LEAD, Core, CoreDeps, billing_identity, has_reading, until};
use crate::fx::{Discovery, Fx, FxClock, LoginPort, ProvIdentity, SharedStore};
use crate::side::{Ai, LoginBridge, capture_identity};

pub(crate) const T0: f64 = 2_000_000_000.0; // 2033-05-18T03:33:20Z

// ------------------------------------------------------------ fakes

pub(crate) struct FakeFx {
    now: Mutex<f64>,
    sleeps: Mutex<Vec<f64>>,
    writes: AtomicUsize,
    fail_writes: AtomicBool,
}
impl Fx for FakeFx {
    fn now(&self) -> f64 {
        *self.now.lock()
    }
    fn sleep(&self, secs: f64) {
        self.sleeps.lock().push(secs);
    }
    fn local_hms(&self) -> (u32, u32, u32) {
        (13, 30, 5)
    }
    fn write_json_atomic(&self, path: &str, doc: &Value) -> bool {
        self.writes.fetch_add(1, Ordering::SeqCst);
        if self.fail_writes.load(Ordering::SeqCst) {
            return false;
        }
        nw_core::atomic_write(Path::new(path), doc.to_string().as_bytes()).is_ok()
    }
}

pub(crate) type CallHook = Arc<dyn Fn(&str) + Send + Sync>;

/// (method, url, headers) of one request.
type Call = (String, String, Vec<(String, String)>);

#[derive(Default)]
pub(crate) struct FakeHttp {
    routes: Mutex<Vec<(String, VecDeque<HttpReply>)>>,
    calls: Mutex<Vec<Call>>,
    /// Test hook run after each recorded call (wave 6: flip egress mid-round).
    pub(crate) on_call: Mutex<Option<CallHook>>,
}
impl FakeHttp {
    pub(crate) fn route(&self, prefix: &str, replies: Vec<HttpReply>) {
        self.routes.lock().push((prefix.into(), replies.into()));
    }
    pub(crate) fn count(&self, prefix: &str) -> usize {
        self.calls
            .lock()
            .iter()
            .filter(|c| c.1.starts_with(prefix))
            .count()
    }
    fn auth_of(&self, prefix: &str) -> Vec<String> {
        self.calls
            .lock()
            .iter()
            .filter(|c| c.1.starts_with(prefix))
            .filter_map(|c| {
                c.2.iter()
                    .find(|h| h.0 == "Authorization")
                    .map(|h| h.1.clone())
            })
            .collect()
    }
}
impl AiHttp for FakeHttp {
    fn request(
        &self,
        method: &str,
        url: &str,
        headers: &[(String, String)],
        _body: Option<&[u8]>,
        _t: f64,
    ) -> HttpReply {
        self.calls
            .lock()
            .push((method.into(), url.into(), headers.to_vec()));
        let hook = self.on_call.lock().clone();
        if let Some(h) = hook {
            h(url);
        }
        let mut routes = self.routes.lock();
        for (p, q) in routes.iter_mut() {
            if url.starts_with(p.as_str()) {
                if q.len() > 1 {
                    return q.pop_front().unwrap_or_default();
                }
                if let Some(r) = q.front() {
                    return r.clone();
                }
            }
        }
        HttpReply::offline("no route")
    }
}

pub(crate) struct FakeTrace {
    queue: Mutex<VecDeque<Option<String>>>,
    pub(crate) default: Mutex<Option<String>>,
}
impl TraceFetch for FakeTrace {
    fn fetch(&self, _url: &str, _t: u64) -> Option<String> {
        let loc = self
            .queue
            .lock()
            .pop_front()
            .unwrap_or_else(|| self.default.lock().clone());
        loc.map(|l| format!("fl=1\nloc={l}\n"))
    }
}
pub(crate) struct TraceRef(pub(crate) Arc<FakeTrace>);
impl TraceFetch for TraceRef {
    fn fetch(&self, url: &str, t: u64) -> Option<String> {
        self.0.fetch(url, t)
    }
}

#[derive(Default)]
pub(crate) struct FakeStore {
    unreadable: AtomicBool,
    fail_write: AtomicBool,
    refuse_write: AtomicBool,
}
impl SecretStore for FakeStore {
    fn read(&self, path: &Path) -> (Option<Vec<u8>>, ReadStatus) {
        if self.unreadable.load(Ordering::SeqCst) {
            return (None, ReadStatus::Unreadable);
        }
        PlainStore.read(path)
    }
    fn write(&self, path: &Path, data: &[u8], allow: bool) -> Result<(), StoreError> {
        if self.refuse_write.load(Ordering::SeqCst) {
            return Err(StoreError::Unreadable);
        }
        if self.fail_write.load(Ordering::SeqCst) {
            return Err(StoreError::Io(std::io::Error::other("fake lock")));
        }
        PlainStore.write(path, data, allow)
    }
}

#[derive(Default)]
struct FakeCli {
    files: HashMap<String, Value>,
}
impl CliSource for FakeCli {
    fn cred_paths(&self, provider: &str) -> Vec<String> {
        self.files
            .keys()
            .filter(|k| k.contains(provider))
            .cloned()
            .collect()
    }
    fn read_json(&self, path: &str) -> Option<Value> {
        self.files.get(path).cloned()
    }
    fn verdicts(&self, _p: &str) -> Vec<(String, CandVerdict)> {
        Vec::new()
    }
}

#[derive(Default)]
pub(crate) struct FakeLogin {
    calls: Mutex<Vec<String>>,
}
impl LoginPort for FakeLogin {
    fn isolated_login(&self, provider: &str, label: &str, account_id: Option<&str>) {
        self.calls
            .lock()
            .push(format!("login {provider}|{label}|{account_id:?}"));
    }
    fn cancel(&self) {
        self.calls.lock().push("cancel".into());
    }
    fn supported(&self, pid: &str) -> bool {
        pid == "claude"
    }
}

struct FakeDiscovery;
impl Discovery for FakeDiscovery {
    fn scan(&self) -> Result<Value, String> {
        Ok(
            json!({"generated_at": "2033-05-18T03:33:20+00:00", "providers": [
                {"provider": "codex", "found": true, "reason": null, "source": "C:/fake/.codex/auth.json",
                 "source_kind": "cli", "locations": [{"path": "C:/fake/.codex/auth.json", "kind": "cli",
                 "exists": true, "confidence": "high", "value": "SECRET-must-not-cross", "mtime_iso": "x"}]},
                {"provider": "claude", "found": false, "reason": "not_found: none", "source": null,
                 "source_kind": null, "locations": []}
            ]}),
        )
    }
    fn provider_slugs(&self) -> Vec<String> {
        vec!["claude".into(), "codex".into()]
    }
    fn cred_locations(&self, _p: &str) -> Vec<Value> {
        vec![json!({"path": "C:/fake/.codex/auth.json", "exists": true})]
    }
    fn read_cred(&self, provider: &str) -> Result<Value, String> {
        match provider {
            "codex" => Ok(codex_cred("acct-9", T0 + 9000.0, "SECRET-R9")),
            _ => Err("not_found: no candidate path".into()),
        }
    }
    fn windsurf_cached_plan(&self) -> Value {
        json!({"ok": true, "plan": {"name": "Pro"}, "path": "C:/fake/state.vscdb",
               "key": "windsurf.settings.cachedPlanInfo", "_source_mtime": 1999999000.0,
               "written_at_iso": "2033-05-18T03:16:40+00:00", "_age_seconds": 1000.0,
               "_stale": false, "reason": null})
    }
}

// ------------------------------------------------------------ cred builders

fn jwt(exp: f64, tag: &str) -> String {
    let p = base64::engine::general_purpose::URL_SAFE_NO_PAD
        .encode(json!({"exp": exp as i64}).to_string());
    format!("hdr.{p}.SECRET-SIG-{tag}")
}

pub(crate) fn claude_cred(exp: f64, refresh: &str) -> Value {
    json!({"claudeAiOauth": {"accessToken": "SECRET-A-claude", "refreshToken": refresh,
        "expiresAt": (exp * 1000.0) as i64, "scopes": ["user:profile"], "subscriptionType": "max"}})
}

pub(crate) fn codex_cred(acct: &str, exp: f64, refresh: &str) -> Value {
    json!({"tokens": {"access_token": jwt(exp, acct), "refresh_token": refresh,
        "account_id": acct}})
}

pub(crate) fn claude_usage(session: i64, week: i64) -> HttpReply {
    HttpReply::json(
        200,
        json!({"five_hour": {"utilization": session, "resets_at": "2033-05-18T05:33:20Z"},
               "seven_day": {"utilization": week, "resets_at": "2033-05-20T03:33:20Z"}}),
    )
}

// ------------------------------------------------------------ harness

pub(crate) struct H {
    pub(crate) dir: tempfile::TempDir,
    pub(crate) fx: Arc<FakeFx>,
    pub(crate) http: Arc<FakeHttp>,
    pub(crate) trace: Arc<FakeTrace>,
    pub(crate) store: Arc<FakeStore>,
    pub(crate) core: Arc<Core>,
    pub(crate) ai: Arc<Ai>,
    pub(crate) login: Arc<FakeLogin>,
    pub(crate) ui: UiSide,
    pub(crate) seen: Mutex<Vec<Value>>,
}

impl Drop for H {
    fn drop(&mut self) {
        if std::thread::panicking() {
            return;
        }
        let _ = self.msgs();
        for m in self.seen.lock().iter() {
            let s = m.to_string();
            assert!(!s.contains("SECRET"), "secret on the bus: {s}");
        }
    }
}

struct Opts {
    vault: bool,
    cli: FakeCli,
    claude_paths: Vec<String>,
    codex_paths: Vec<String>,
    discovery: bool,
}

impl Default for Opts {
    fn default() -> Self {
        Self {
            vault: true,
            cli: FakeCli::default(),
            claude_paths: Vec::new(),
            codex_paths: Vec::new(),
            discovery: true,
        }
    }
}

impl H {
    pub(crate) fn new() -> Self {
        Self::with(Opts::default())
    }
    fn with(o: Opts) -> Self {
        let dir = tempfile::tempdir().expect("tempdir");
        let fx = Arc::new(FakeFx {
            now: Mutex::new(T0),
            sleeps: Mutex::new(Vec::new()),
            writes: AtomicUsize::new(0),
            fail_writes: AtomicBool::new(false),
        });
        let fxd: Arc<dyn Fx> = fx.clone();
        let http = Arc::new(FakeHttp::default());
        let trace = Arc::new(FakeTrace {
            queue: Mutex::new(VecDeque::new()),
            default: Mutex::new(Some("DE".into())),
        });
        let geo = Arc::new(GeoGate::new(
            Box::new(TraceRef(trace.clone())),
            Box::new(FxClock(fxd.clone())),
        ));
        let shared = Shared::new(geo.clone());
        {
            let mut n = shared.net.lock();
            n.ip = Some("8.8.8.8".into());
            n.code = "DE".into();
        }
        let cfg = nw_core::Config::from_maps(
            HashMap::new(),
            HashMap::from([("USERPROFILE".into(), dir.path().display().to_string())]),
        );
        let policy = Arc::new(
            Policy::new(cfg)
                .with_path(dir.path().join("rl.json"))
                .with_clock(Arc::new(FxClock(fxd.clone())))
                .with_rng(Box::new(|| 0.5)),
        );
        let store = Arc::new(FakeStore::default());
        let sdyn: Arc<dyn SecretStore> = store.clone();
        let vault = o.vault.then(|| {
            Arc::new(Vault::new(
                dir.path().join("accounts.json"),
                Box::new(SharedStore(sdyn.clone())),
                Box::new(ProvIdentity),
            ))
        });
        let core = Arc::new(Core::new(CoreDeps {
            fx: fxd,
            http: http.clone(),
            geo,
            policy,
            vault,
            store: Some(sdyn),
            cli: Arc::new(o.cli),
            claude_paths: o.claude_paths,
            codex_paths: o.codex_paths,
        }));
        let (bus, ui) = nw_bus::pair(None);
        let login = Arc::new(FakeLogin::default());
        let ai = Arc::new(Ai {
            core: core.clone(),
            bus,
            shared,
            cache_path: dir.path().join("cache.json").display().to_string(),
            discovery: o
                .discovery
                .then(|| Arc::new(FakeDiscovery) as Arc<dyn Discovery>),
            login: Some(login.clone()),
        });
        Self {
            dir,
            fx,
            http,
            trace,
            store,
            core,
            ai,
            login,
            ui,
            seen: Mutex::new(Vec::new()),
        }
    }
    pub(crate) fn msgs(&self) -> Vec<Value> {
        let m = self.ui.drain();
        self.seen.lock().extend(m.iter().cloned());
        m
    }
    pub(crate) fn set_now(&self, t: f64) {
        *self.fx.now.lock() = t;
    }
    pub(crate) fn add(&self, pid: &str, label: &str, cred: Value, path: Option<&str>) -> String {
        let v = self.core.vault.as_ref().expect("vault");
        let a = v
            .add_account(pid, label, cred, "manual", path)
            .expect("add");
        a.id().unwrap_or("").to_string()
    }
    fn path(&self, name: &str) -> String {
        self.dir.path().join(name).display().to_string()
    }
    fn write(&self, name: &str, v: &Value) -> String {
        let p = self.path(name);
        std::fs::write(&p, v.to_string()).expect("write");
        p
    }
    fn read(&self, path: &str) -> Value {
        serde_json::from_slice(&std::fs::read(path).expect("read")).expect("json")
    }
    fn set_ip(&self, ip: &str, code: &str) {
        let mut n = self.ai.shared.net.lock();
        n.ip = Some(ip.into());
        n.code = code.into();
    }
    pub(crate) fn key(&self, pid: &str, id: &str) -> String {
        nw_policy::key(pid, Some(id))
    }
}

fn strip_t(mut v: Value) -> Value {
    if let Some(m) = v.as_object_mut() {
        m.remove("t");
    }
    v
}

fn kinds(ms: &[Value]) -> Vec<String> {
    ms.iter()
        .map(|m| m["t"].as_str().unwrap_or("").to_string())
        .collect()
}

// ============================================================ cache

#[test]
fn cache_emit_replays_stale_with_age() {
    let h = H::new();
    std::fs::write(
        &h.ai.cache_path,
        json!({"at": T0 - 125.5, "ai": {"claude": {"err": ""}, "retry": 0}}).to_string(),
    )
    .unwrap();
    h.ai.cache_emit();
    assert_eq!(
        h.msgs(),
        vec![json!({"stale": true, "age": 125, "claude": {"err": ""}, "retry": 0, "t": "ai"})]
    );
}

#[test]
fn cache_emit_silent_without_payload_and_on_garbage() {
    let h = H::new();
    h.ai.cache_emit();
    std::fs::write(&h.ai.cache_path, "{not json").unwrap();
    h.ai.cache_emit();
    std::fs::write(&h.ai.cache_path, json!({"at": 1, "ai": {}}).to_string()).unwrap();
    h.ai.cache_emit();
    assert!(h.msgs().is_empty());
}

#[test]
fn cache_migrate_seeds_both_holds_once_and_drops_field() {
    let h = H::new();
    std::fs::write(
        &h.ai.cache_path,
        json!({"at": 1, "retry_until": T0 + 600.0}).to_string(),
    )
    .unwrap();
    let (first, last) = h.ai.cache_due();
    assert_eq!(last, 1.0);
    assert!(first >= 599.0, "hold carried into the first wait: {first}");
    for p in ["claude", "codex"] {
        assert!(h.core.policy.provider_hold_left(p, Some(T0)) > 599.0);
    }
    assert!(h.read(&h.ai.cache_path).get("retry_until").is_none());
}

#[test]
fn cache_due_without_policy_uses_tried_stamp() {
    let h = H::new();
    std::fs::write(&h.ai.cache_path, json!({"tried": T0 - 20.0}).to_string()).unwrap();
    assert_eq!(h.ai.cache_due(), (40.0, T0 - 20.0));
}

#[test]
fn cache_relabel_rewrites_only_matching_rows() {
    let h = H::new();
    std::fs::write(
        &h.ai.cache_path,
        json!({"at": 1, "ai": {"accounts": [{"id": "a", "label": "old"}, {"id": "b", "label": "x"}]}})
            .to_string(),
    )
    .unwrap();
    h.ai.cache_relabel("a", "work");
    let doc = h.read(&h.ai.cache_path);
    assert_eq!(
        doc["ai"]["accounts"],
        json!([{"id": "a", "label": "work"}, {"id": "b", "label": "x"}])
    );
}

// ============================================================ ai_tick

#[test]
fn tick_latch_turns_ai_off_for_an_hour() {
    let h = H::new();
    h.core.geo.trip_latch("Anthropic geo-block");
    assert_eq!(h.ai.tick(0.0, false), (Some(3600.0), 0.0));
    assert_eq!(
        h.msgs(),
        vec![json!({"off": true, "reason": "Anthropic geo-block", "t": "ai"})]
    );
    assert_eq!(h.http.calls.lock().len(), 0);
}

#[test]
fn tick_iran_egress_is_vpn_required_90s() {
    let h = H::new();
    h.set_ip("8.8.8.8", "IR");
    assert_eq!(h.ai.tick(0.0, false).0, Some(90.0));
    assert_eq!(
        h.msgs(),
        vec![json!({"off": true, "reason": "VPN required", "t": "ai"})]
    );
}

#[test]
fn tick_failed_trace_is_vpn_required_with_reason_120s() {
    let h = H::new();
    *h.trace.default.lock() = None;
    assert_eq!(h.ai.tick(0.0, false).0, Some(120.0));
    assert_eq!(
        h.msgs(),
        vec![json!({"off": true, "reason": "VPN required (geo check failed)", "t": "ai"})]
    );
}

#[test]
fn tick_manual_floor_answers_with_seconds_left() {
    let h = H::new();
    let (_, lm) = h.ai.tick(0.0, true);
    assert_eq!(lm, T0);
    h.msgs();
    h.set_now(T0 + 4.2);
    assert_eq!(h.ai.tick(lm, true), (None, T0));
    assert_eq!(
        h.msgs(),
        vec![json!({"status": "wait", "seconds": 26, "t": "ai"})]
    );
}

#[test]
fn tick_unreadable_vault_never_falls_back_to_cli_files() {
    let h = H::new();
    h.store.unreadable.store(true, Ordering::SeqCst);
    assert_eq!(h.ai.tick(0.0, false).0, Some(60.0));
    assert_eq!(
        h.msgs(),
        vec![
            json!({"where": "ai_accounts", "err": "vault unreadable", "t": "error"}),
            json!({"status": "wait", "seconds": 60, "reason": "error", "t": "ai"}),
        ]
    );
    assert_eq!(h.http.calls.lock().len(), 0);
}

#[test]
fn tick_vault_accounts_reading_payload_and_cache() {
    let h = H::new();
    let id = h.add(
        "claude",
        "work",
        claude_cred(T0 + 7200.0, "SECRET-R1"),
        None,
    );
    h.http
        .route(nw_providers::CLAUDE_USAGE, vec![claude_usage(12, 40)]);
    assert_eq!(h.ai.tick(0.0, false), (None, 0.0));
    let ms = h.msgs();
    assert_eq!(kinds(&ms), ["ai", "ai"]);
    assert_eq!(ms[0], json!({"status": "polling", "off": false, "t": "ai"}));
    let r = &ms[1];
    assert_eq!(r["stale"], json!(false));
    assert_eq!(r["age"], json!(0));
    assert_eq!(r["polled_at"], json!("01:30 pm"));
    assert_eq!(r["retry"], json!(0));
    // core.py:4830 legacy keys; the row usage is already relative, so
    // `_until` blanks the card resets (source quirk, ported as is).
    assert_eq!(
        r["claude"],
        json!({"err": "", "setup": false, "plan": "MAX", "model_name": "", "session_pct": 12,
               "session_reset": "", "week_pct": 40, "week_reset": "", "model_pct": null,
               "model_reset": ""})
    );
    assert_eq!(
        r["codex"],
        json!({"err": "please run 'codex' and log in", "setup": true, "plan": "",
               "limit_reached": false, "sess_pct": null, "sess_reset_ts": "", "week_pct": null,
               "week_reset_ts": ""})
    );
    let row = &r["accounts"][0];
    assert_eq!(row["id"], json!(id));
    assert_eq!(row["label"], json!("work"));
    assert_eq!(row["status"], json!("ok"));
    assert_eq!(row["error"], Value::Null);
    assert_eq!(row["needs_login"], json!(false));
    assert_eq!(row["expires_at"], json!((T0 + 7200.0) as i64));
    assert_eq!(row["usage"]["session_reset"], json!("2h 0m"));
    assert_eq!(row["usage"]["week_reset"], json!("2d 0h"));
    assert!(row.get("held").is_none());
    let cache = h.read(&h.ai.cache_path);
    assert_eq!(cache["ai"]["claude"]["session_pct"], json!(12));
    assert_eq!(cache["tried"], json!(T0));
    assert_eq!(
        h.http.auth_of(nw_providers::CLAUDE_USAGE),
        ["Bearer SECRET-A-claude"]
    );
}

#[test]
fn tick_legacy_path_and_error_pair_not_cached() {
    let h = H::new();
    assert_eq!(h.ai.tick(0.0, false).0, None);
    let ms = h.msgs();
    assert_eq!(ms.len(), 2);
    assert_eq!(ms[1]["accounts"], json!([]));
    assert_eq!(ms[1]["claude"]["setup"], json!(true));
    let cache = h.read(&h.ai.cache_path);
    assert!(
        cache.get("ai").is_none(),
        "a pair of errors is never cached"
    );
    assert_eq!(cache["tried"], json!(T0));
}

#[test]
fn tick_nothing_due_is_silent_unless_manual() {
    let h = H::new();
    h.add("claude", "c", claude_cred(T0 + 7200.0, "SECRET-R1"), None);
    h.http
        .route(nw_providers::CLAUDE_USAGE, vec![claude_usage(1, 2)]);
    h.ai.tick(0.0, false);
    h.msgs();
    h.set_now(T0 + 10.0);
    assert_eq!(h.ai.tick(0.0, false), (None, 0.0));
    assert!(
        h.msgs().is_empty(),
        "no geo check, no polling when nothing is due"
    );
    h.ai.tick(0.0, true);
    assert_eq!(
        h.msgs(),
        // claude's manual floor is 120 s (aipolicy FLOOR_CLAUDE), not MANUAL_MIN.
        vec![json!({"status": "wait", "seconds": 110, "off": false, "t": "ai"})]
    );
    assert_eq!(h.http.count(nw_providers::CLAUDE_USAGE), 1);
}

#[test]
fn tick_second_forced_geo_check_discards_readings() {
    let h = H::new();
    h.add("claude", "c", claude_cred(T0 + 7200.0, "SECRET-R1"), None);
    h.http
        .route(nw_providers::CLAUDE_USAGE, vec![claude_usage(1, 2)]);
    // One good verdict = the named trace plus the by-address one.
    h.trace
        .queue
        .lock()
        .extend([Some("DE".into()), Some("DE".into())]);
    *h.trace.default.lock() = None;
    assert_eq!(h.ai.tick(0.0, false).0, Some(90.0));
    let ms = h.msgs();
    assert_eq!(
        ms.last(),
        Some(&json!({"off": true, "reason": "VPN required", "t": "ai"}))
    );
    assert!(ms.iter().all(|m| m.get("accounts").is_none()));
    assert!(h.read(&h.ai.cache_path).get("ai").is_none());
}

#[test]
fn tick_all_held_reports_rate_limited_wait() {
    let h = H::new();
    let id = h.add("claude", "c", claude_cred(T0 + 7200.0, "SECRET-R1"), None);
    h.http.route(
        nw_providers::CLAUDE_USAGE,
        vec![HttpReply::text(429, "{}").with_header("retry-after", "120")],
    );
    h.ai.tick(0.0, false);
    let ms = h.msgs();
    let last = ms.last().cloned().unwrap_or_default();
    assert_eq!(strip_t(last.clone())["reason"], json!("rate limited"));
    assert_eq!(last["status"], json!("wait"));
    assert!(last["seconds"].as_i64().unwrap_or(0) >= 120);
    let reading = &ms[ms.len() - 2];
    assert_eq!(reading["accounts"][0]["id"], json!(id));
    assert!(reading["accounts"][0]["held"].as_i64().unwrap_or(0) >= 120);
    assert!(reading["retry"].as_i64().unwrap_or(0) >= 120);
}

#[test]
fn loop_stops_on_stop_event() {
    let h = H::new();
    h.ai.shared.stop.set();
    h.ai.run_loop();
    // stop set before the first wait: no tick at all.
    assert!(h.msgs().is_empty());
}

// ============================================================ freshness (ai_interval_freshness_regression.py)

fn fresh() -> (H, String, Value) {
    let h = H::new();
    let key = "claude:fixture".to_string();
    let good = json!({"id": "fixture", "provider": "claude", "status": "ok",
        "usage": {"session": {"pct": 0}}, "error": null, "needs_login": false});
    h.core.set_last_row(&key, good.clone());
    h.core.set_last_good(&key, good.clone());
    (h, key, good)
}

fn waiting(err: Option<&str>) -> Value {
    json!({"id": "fixture", "provider": "claude", "status": "wait", "usage": null,
           "error": err.unwrap_or("waiting for next poll")})
}

#[test]
fn freshness_normal_interval_preserves_fresh_reading() {
    let (h, key, good) = fresh();
    for _ in 0..3 {
        let row = h.core.held(&key, 119.2, &waiting(None));
        assert_eq!(row["usage"], good["usage"]);
        assert!(row.get("stale").is_none());
        assert_eq!(row["error"], Value::Null);
        let settled = h.ai.settle_rows(vec![row]);
        assert!(settled[0].get("held").is_none());
        assert!(
            h.core
                .last_row(&key)
                .and_then(|r| r.get("held").cloned())
                .is_none()
        );
    }
}

#[test]
fn freshness_real_hold_uses_current_reason_and_last_good_usage() {
    let (h, key, good) = fresh();
    for err in [
        "rate limited",
        "blocked",
        "retrying after error",
        "LOGIN_EXPIRED:claude",
    ] {
        let mut p = waiting(Some(err));
        p["status"] = json!("error");
        p["needs_login"] = json!(err.starts_with("LOGIN_EXPIRED"));
        let row = h.core.held(&key, 119.2, &p);
        assert_eq!(row["error"], json!(err));
        assert_eq!(row["usage"], good["usage"]);
        assert_eq!(row["stale"], json!(true));
        assert_eq!(row["held"], json!(120));
        assert_eq!(row["needs_login"], json!(err.starts_with("LOGIN_EXPIRED")));
        assert_eq!(h.ai.settle_rows(vec![row])[0]["stale"], json!(true));
        assert_eq!(
            h.core.last_row(&key).map(|r| r["error"].clone()),
            Some(Value::Null)
        );
    }
}

#[test]
fn freshness_interval_preserves_prior_failure_without_active_hold() {
    let (h, key, good) = fresh();
    let failed = h.core.shown(
        &key,
        &json!({"error": "offline", "usage": null, "status": "error"}),
        0.0,
    );
    h.core.set_last_row(&key, failed);
    let row = h.core.held(&key, 119.2, &waiting(None));
    let s = &h.ai.settle_rows(vec![row])[0];
    assert_eq!(s["stale"], json!(true));
    assert_eq!(s["error"], json!("offline"));
    assert_eq!(s["usage"], good["usage"]);
    assert!(s.get("held").is_none());
}

#[test]
fn freshness_existing_stale_without_error_survives_interval() {
    let (h, key, mut good) = fresh();
    good["stale"] = json!(true);
    h.core.set_last_row(&key, good);
    assert_eq!(
        h.core.held(&key, 119.2, &waiting(None))["stale"],
        json!(true)
    );
}

#[test]
fn freshness_never_read_does_not_invent_usage_or_stale() {
    let h = H::new();
    for err in [None, Some("rate limited")] {
        let row = h.core.held("claude:never", 119.2, &waiting(err));
        assert_eq!(row["usage"], Value::Null);
        assert!(row.get("stale").is_none());
    }
}

#[test]
fn freshness_legacy_rows_keep_zero_reading_and_hold_reason() {
    let h = H::new();
    let key = "claude:legacy";
    h.core.set_last_row(key, json!({"session_pct": 0}));
    h.core.set_last_good(key, json!({"session_pct": 0}));
    assert!(
        h.core
            .held(key, 60.0, &json!({"err": "waiting for next poll"}))
            .get("stale")
            .is_none()
    );
    let row = h.core.held(
        key,
        60.0,
        &json!({"err": "rate limited", "rate_limited": true}),
    );
    assert_eq!(row["session_pct"], json!(0));
    assert_eq!(row["err"], json!("rate limited"));
    assert_eq!(row["rate_limited"], json!(true));
    assert_eq!(row["stale"], json!(true));
}

#[test]
fn freshness_success_after_failure_clears_stale() {
    let (h, key, good) = fresh();
    let row = h.core.shown(&key, &good, 0.0);
    assert!(row.get("stale").is_none() && row.get("held").is_none());
    assert!(has_reading(&row));
}

// ============================================================ hold labels (core_hold_label_regression.py)

fn legacy_claude(h: &H) -> Value {
    h.core.poll_legacy(false).0
}

#[test]
fn hold_label_legacy_error_rate_block_dead() {
    let h = H::new();
    let k = nw_policy::key("claude", None);
    let p = &h.core.policy;
    p.record_error(&k, "claude", Some(T0));
    let r = legacy_claude(&h);
    assert_eq!(r["err"], json!("retrying after error"));
    assert!(r.get("rate_limited").is_none());

    let h = H::new();
    h.core
        .policy
        .record_rate_limited(&k, "claude", None, Some(T0));
    let r = legacy_claude(&h);
    assert_eq!(
        (r["err"].clone(), r["rate_limited"].clone()),
        (json!("rate limited"), json!(true))
    );

    let h = H::new();
    h.core.policy.record_blocked(&k, "claude", Some(T0));
    assert_eq!(legacy_claude(&h)["err"], json!("blocked"));

    let h = H::new();
    h.core.policy.record_login_dead(&k, "claude", Some(T0));
    assert_eq!(legacy_claude(&h)["err"], json!("LOGIN_EXPIRED:claude"));
    assert_eq!(h.http.calls.lock().len(), 0, "held keys send nothing");
}

#[test]
fn hold_label_vault_rows() {
    let check = |rec: &dyn Fn(&H, &str), want: &str, needs_login: bool| {
        let h = H::new();
        let id = h.add("claude", "c", claude_cred(T0 - 60.0, "SECRET-R1"), None);
        rec(&h, &h.key("claude", &id));
        let (rows, requested) = h.core.poll_accounts_due(false, AI_REFRESH_LEAD);
        assert!(!requested);
        assert_eq!(rows[0]["error"], json!(want));
        assert_eq!(rows[0]["needs_login"], json!(needs_login));
        assert_eq!(rows[0]["label"], json!("c"));
        assert!(rows[0]["held"].as_i64().unwrap_or(0) >= 1);
    };
    check(
        &|h, k| {
            h.core.policy.record_error(k, "claude", Some(T0));
        },
        "retrying after error",
        false,
    );
    check(
        &|h, k| {
            h.core
                .policy
                .record_rate_limited(k, "claude", None, Some(T0));
        },
        "rate limited",
        false,
    );
    check(
        &|h, k| {
            h.core.policy.record_blocked(k, "claude", Some(T0));
        },
        "blocked",
        false,
    );
    check(
        &|h, k| {
            h.core.policy.record_login_dead(k, "claude", Some(T0));
        },
        "LOGIN_EXPIRED:claude",
        true,
    );
}

#[test]
fn hold_label_vault_provider_wide_block_from_other_key() {
    let h = H::new();
    let a = h.add("claude", "a", claude_cred(T0 + 7200.0, "SECRET-R1"), None);
    let b = h.add("claude", "b", claude_cred(T0 + 7200.0, "SECRET-R2"), None);
    h.core
        .policy
        .record_blocked(&h.key("claude", &b), "claude", Some(T0));
    let (rows, _) = h.core.poll_accounts_due(false, AI_REFRESH_LEAD);
    let ra = rows
        .iter()
        .find(|r| r["id"] == json!(a))
        .cloned()
        .unwrap_or_default();
    assert_eq!(ra["error"], json!("blocked"));
    assert_eq!(h.http.count(nw_providers::CLAUDE_USAGE), 0);
}

// ============================================================ CLI adopt (ai_cli_adopt_regression.py)

#[test]
fn adopt_newer_cli_login_and_keep_when_older() {
    let h = H::new();
    let cli = h.write(
        "auth.json",
        &codex_cred("acct-1", T0 + 9000.0, "SECRET-R-cli"),
    );
    let id = h.add(
        "codex",
        "c",
        codex_cred("acct-1", T0 + 100.0, "SECRET-R-old"),
        Some(&cli),
    );
    let acct = h.core.get_account(&id).unwrap_or_default();
    let out = h.core.adopt_cli_cred(acct.clone());
    assert_eq!(
        out["cred"]["tokens"]["refresh_token"],
        json!("SECRET-R-cli")
    );
    let stored = h.core.get_account(&id).unwrap_or_default();
    assert_eq!(
        stored["cred"]["tokens"]["refresh_token"],
        json!("SECRET-R-cli")
    );

    let h2 = H::new();
    let cli2 = h2.write(
        "auth.json",
        &codex_cred("acct-1", T0 + 50.0, "SECRET-R-cli"),
    );
    let id2 = h2.add(
        "codex",
        "c",
        codex_cred("acct-1", T0 + 100.0, "SECRET-R-old"),
        Some(&cli2),
    );
    let a2 = h2.core.get_account(&id2).unwrap_or_default();
    assert_eq!(h2.core.adopt_cli_cred(a2.clone()), a2);
}

#[test]
fn adopt_ignores_logged_out_file_and_other_account() {
    let h = H::new();
    let dead = json!({"tokens": {"access_token": jwt(T0 - 60.0, "x"), "account_id": "acct-1"}});
    let cli = h.write("auth.json", &dead);
    let id = h.add(
        "codex",
        "c",
        codex_cred("acct-1", T0 + 100.0, "SECRET-R-old"),
        Some(&cli),
    );
    let a = h.core.get_account(&id).unwrap_or_default();
    assert_eq!(h.core.adopt_cli_cred(a.clone()), a);

    let h = H::new();
    let cli = h.write(
        "auth.json",
        &codex_cred("acct-2", T0 + 9000.0, "SECRET-R-2"),
    );
    let id = h.add(
        "codex",
        "c",
        codex_cred("acct-1", T0 + 100.0, "SECRET-R-old"),
        Some(&cli),
    );
    let a = h.core.get_account(&id).unwrap_or_default();
    assert_eq!(
        h.core.adopt_cli_cred(a.clone()),
        a,
        "other account by stamp refused"
    );
}

#[test]
fn adopt_refuses_file_stamped_on_other_row() {
    let h = H::new();
    let cli = h.write(
        "auth.json",
        &codex_cred("acct-2", T0 + 9000.0, "SECRET-R-2"),
    );
    h.add(
        "codex",
        "two",
        codex_cred("acct-2", T0 + 10.0, "SECRET-R-x"),
        Some(&cli),
    );
    // An unstamped row (no fps) pointing at the same file.
    let v = h.core.vault.as_ref().expect("vault");
    let mut doc = v.load();
    let mut m = serde_json::Map::new();
    m.insert("id".into(), json!("legacy1"));
    m.insert("provider".into(), json!("codex"));
    m.insert("label".into(), json!("old"));
    m.insert(
        "cred".into(),
        json!({"tokens": {"access_token": jwt(T0 + 10.0, "q"), "refresh_token": "SECRET-q"}}),
    );
    m.insert("cred_path".into(), json!(cli));
    doc.accounts.push(nw_vault::Account::from_map(m));
    assert_eq!(v.save(&doc), Ok(true));
    let a = h.core.get_account("legacy1").unwrap_or_default();
    assert_eq!(h.core.adopt_cli_cred(a.clone()), a);
}

#[test]
fn write_back_replaces_login_only_and_skips_moved_on_file() {
    let h = H::new();
    let mut file = claude_cred(T0 + 10.0, "SECRET-R-old");
    file["mcpOAuth"] = json!({"x": 1});
    let p = h.write("cred.json", &file);
    let acct = json!({"id": "a1", "provider": "claude", "cred_path": p});
    let old = claude_cred(T0 + 10.0, "SECRET-R-old");
    let new = claude_cred(T0 + 9000.0, "SECRET-R-new");
    assert!(h.core.cli_write_back(&acct, &old, &new));
    let got = h.read(&p);
    assert_eq!(got["claudeAiOauth"]["refreshToken"], json!("SECRET-R-new"));
    assert_eq!(got["mcpOAuth"], json!({"x": 1}));
    // the file has moved on: never touched.
    assert!(
        !h.core
            .cli_write_back(&acct, &old, &claude_cred(T0, "SECRET-R-3"))
    );
    assert_eq!(
        h.read(&p)["claudeAiOauth"]["refreshToken"],
        json!("SECRET-R-new")
    );
}

#[test]
fn poll_reads_usage_with_adopted_login() {
    let h = H::new();
    let mut cli = claude_cred(T0 + 9000.0, "SECRET-R-cli");
    cli["claudeAiOauth"]["accessToken"] = json!("SECRET-A-cli");
    let p = h.write("cred.json", &cli);
    let id = h.add(
        "claude",
        "c",
        claude_cred(T0 + 4000.0, "SECRET-R-old"),
        Some(&p),
    );
    h.http
        .route(nw_providers::CLAUDE_USAGE, vec![claude_usage(5, 6)]);
    let a = h.core.get_account(&id).unwrap_or_default();
    let row = h.core.account_poll(&a, AI_REFRESH_LEAD);
    assert_eq!(row["status"], json!("ok"));
    assert_eq!(
        h.http.auth_of(nw_providers::CLAUDE_USAGE),
        ["Bearer SECRET-A-cli"]
    );
}

#[test]
fn dead_hold_lifted_from_cli_file() {
    let h = H::new();
    let p = h.write(
        "auth.json",
        &codex_cred("acct-1", T0 + 9000.0, "SECRET-R-cli"),
    );
    let id = h.add(
        "codex",
        "c",
        codex_cred("acct-1", T0 - 60.0, "SECRET-R-old"),
        Some(&p),
    );
    let k = h.key("codex", &id);
    h.core.policy.record_login_dead(&k, "codex", Some(T0));
    assert!(h.core.policy.login_dead(&k));
    h.core.lift_relogged();
    assert!(!h.core.policy.login_dead(&k));
}

// ============================================================ rotated save latch (rotated_save_latch_regression.py)

#[test]
fn poll_retries_pending_save_instead_of_refreshing() {
    let h = H::new();
    let id = h.add("claude", "c", claude_cred(T0 - 60.0, "SECRET-R-old"), None);
    h.http.route(
        nw_providers::CLAUDE_TOKEN,
        vec![HttpReply::json(
            200,
            json!({"access_token": "SECRET-A-rot",
            "refresh_token": "SECRET-R-rot", "expires_in": 7200}),
        )],
    );
    h.http
        .route(nw_providers::CLAUDE_USAGE, vec![claude_usage(1, 1)]);
    h.store.fail_write.store(true, Ordering::SeqCst);
    let a = h.core.get_account(&id).unwrap_or_default();
    let first = h.core.account_poll(&a, AI_REFRESH_LEAD);
    assert_eq!(first["status"], json!("error"));
    assert_eq!(first["error"], json!("credential not saved"));
    assert_eq!(*h.fx.sleeps.lock(), [0.25]);
    h.store.fail_write.store(false, Ordering::SeqCst);
    let second = h.core.account_poll(&a, AI_REFRESH_LEAD);
    assert_eq!(second["status"], json!("ok"));
    assert_eq!(h.http.count(nw_providers::CLAUDE_TOKEN), 1);
    assert_eq!(
        h.http.auth_of(nw_providers::CLAUDE_USAGE),
        ["Bearer SECRET-A-rot"]
    );
    let stored = h.core.get_account(&id).unwrap_or_default();
    assert_eq!(
        stored["cred"]["claudeAiOauth"]["refreshToken"],
        json!("SECRET-R-rot")
    );
}

#[test]
fn refusal_latches_its_reason_without_second_try() {
    let h = H::new();
    let id = h.add("claude", "c", claude_cred(T0 + 7200.0, "SECRET-R1"), None);
    h.store.refuse_write.store(true, Ordering::SeqCst);
    assert!(!h.core.vault_store_cred(&id, &claude_cred(T0, "SECRET-R2")));
    assert!(h.fx.sleeps.lock().is_empty(), "a refusal is not retried");
    assert_eq!(
        h.core.unsaved_reason(&id).as_deref(),
        Some(
            "vault locked: this machine could not read the accounts already stored, so nothing was overwritten"
        )
    );
}

#[test]
fn keepalive_never_refreshes_past_pending() {
    let h = H::new();
    let id = h.add("claude", "c", claude_cred(T0 - 60.0, "SECRET-R-old"), None);
    h.store.fail_write.store(true, Ordering::SeqCst);
    h.core
        .vault_store_cred(&id, &claude_cred(T0 + 7200.0, "SECRET-R-rot"));
    assert!(h.core.vault_keepalive(AI_REFRESH_LEAD));
    h.store.fail_write.store(false, Ordering::SeqCst);
    assert!(h.core.vault_keepalive(AI_REFRESH_LEAD));
    assert_eq!(h.http.count(nw_providers::CLAUDE_TOKEN), 0);
    let stored = h.core.get_account(&id).unwrap_or_default();
    assert_eq!(
        stored["cred"]["claudeAiOauth"]["refreshToken"],
        json!("SECRET-R-rot")
    );
    assert_eq!(h.core.unsaved_reason(&id), None);
}

#[test]
fn codex_legacy_write_retried_not_refreshed() {
    let dir = tempfile::tempdir().expect("tmp");
    let p = dir.path().join("auth.json").display().to_string();
    std::fs::write(
        &p,
        codex_cred("acct-1", T0 - 60.0, "SECRET-R-old").to_string(),
    )
    .unwrap();
    let h = H::with(Opts {
        codex_paths: vec![p.clone()],
        ..Opts::default()
    });
    h.http.route(
        nw_providers::CODEX_TOKEN,
        vec![HttpReply::json(
            200,
            json!({"access_token": jwt(T0 + 7200.0, "new"),
            "refresh_token": "SECRET-R-new"}),
        )],
    );
    h.fx.fail_writes.store(true, Ordering::SeqCst);
    let r1 = h.core.codex_token(AI_REFRESH_LEAD);
    let r2 = h.core.codex_token(AI_REFRESH_LEAD);
    h.fx.fail_writes.store(false, Ordering::SeqCst);
    let r3 = h.core.codex_token(AI_REFRESH_LEAD);
    let r4 = h.core.codex_token(AI_REFRESH_LEAD);
    assert_eq!(r1.0, None);
    assert_eq!(r1.2.as_deref(), Some("refreshed credential not saved"));
    for r in [&r2, &r3, &r4] {
        assert!(r.0.as_deref().unwrap_or("").ends_with("SECRET-SIG-new"));
        assert_eq!(r.1, "acct-1");
    }
    assert_eq!(h.http.count(nw_providers::CODEX_TOKEN), 1);
    assert_eq!(h.fx.writes.load(Ordering::SeqCst), 3);
    let file: Value = serde_json::from_slice(&std::fs::read(&p).unwrap()).unwrap();
    assert!(file.get("last_refresh").is_some());
}

#[test]
fn claude_legacy_write_retried_not_refreshed() {
    let dir = tempfile::tempdir().expect("tmp");
    let p = dir.path().join("cred.json").display().to_string();
    std::fs::write(&p, claude_cred(T0 - 60.0, "SECRET-R-old").to_string()).unwrap();
    let h = H::with(Opts {
        claude_paths: vec![p.clone()],
        ..Opts::default()
    });
    h.http.route(
        nw_providers::CLAUDE_TOKEN,
        vec![HttpReply::json(
            200,
            json!({"access_token": "SECRET-A-new",
            "refresh_token": "SECRET-R-new", "expires_in": 7200}),
        )],
    );
    h.fx.fail_writes.store(true, Ordering::SeqCst);
    let r1 = h.core.claude_token(AI_REFRESH_LEAD);
    let r2 = h.core.claude_token(AI_REFRESH_LEAD);
    h.fx.fail_writes.store(false, Ordering::SeqCst);
    let r3 = h.core.claude_token(AI_REFRESH_LEAD);
    let r4 = h.core.claude_token(AI_REFRESH_LEAD);
    for r in [r1, r2, r3, r4] {
        assert_eq!(r.0.as_deref(), Some("SECRET-A-new"));
    }
    assert_eq!(h.http.count(nw_providers::CLAUDE_TOKEN), 1);
    assert_eq!(h.fx.writes.load(Ordering::SeqCst), 3);
}

#[test]
fn legacy_claude_transport_failure_is_not_expired_login() {
    let dir = tempfile::tempdir().expect("tmp");
    let p = dir.path().join("cred.json").display().to_string();
    std::fs::write(&p, claude_cred(T0 - 60.0, "SECRET-R-old").to_string()).unwrap();
    let h = H::with(Opts {
        claude_paths: vec![p],
        ..Opts::default()
    });
    assert_eq!(
        h.core.claude_token(AI_REFRESH_LEAD),
        (None, Some("offline (no route)".into()))
    );
    h.http.route(
        nw_providers::CLAUDE_TOKEN,
        vec![HttpReply::text(400, "{\"error\":\"invalid_grant\"}")],
    );
    assert_eq!(
        h.core.claude_token(AI_REFRESH_LEAD).1.as_deref(),
        Some("LOGIN_EXPIRED:claude")
    );
}

#[test]
fn legacy_missing_file_is_not_configured_and_usage_429_is_rate_limited() {
    let h = H::new();
    assert_eq!(
        h.core.fetch_claude_usage(),
        json!({"err": "please run 'claude' and log in"})
    );
    let dir = tempfile::tempdir().expect("tmp");
    let p = dir.path().join("cred.json").display().to_string();
    std::fs::write(&p, claude_cred(T0 + 7200.0, "SECRET-R").to_string()).unwrap();
    let h = H::with(Opts {
        claude_paths: vec![p],
        ..Opts::default()
    });
    h.http.route(
        nw_providers::CLAUDE_USAGE,
        vec![HttpReply::text(429, "{}").with_header("Retry-After", "90")],
    );
    assert_eq!(
        h.core.fetch_claude_usage(),
        json!({"err": "rate limited", "retry": 3600, "rate_limited": true, "retry_after": 90.0})
    );
}

// ============================================================ preflight (provider_poll_preflight_regression.py)

#[test]
fn preflight_unknown_expiry_attempts_usage() {
    let h = H::new();
    let id = h.add(
        "codex",
        "c",
        json!({"tokens": {"access_token": "SECRET-opaque",
        "refresh_token": "SECRET-R", "account_id": "acct-1"}}),
        None,
    );
    h.http.route(
        nw_providers::CODEX_TOKEN,
        vec![HttpReply::text(500, "oops")],
    );
    h.http.route(
        nw_providers::CODEX_USAGE,
        vec![HttpReply::json(200, json!({"plan_type": "plus"}))],
    );
    let a = h.core.get_account(&id).unwrap_or_default();
    let row = h.core.account_poll(&a, AI_REFRESH_LEAD);
    assert_eq!(row["status"], json!("ok"));
    assert_eq!(h.http.count(nw_providers::CODEX_USAGE), 1);
}

#[test]
fn preflight_known_expired_stops_before_usage() {
    let h = H::new();
    let id = h.add("claude", "c", claude_cred(T0 - 60.0, "SECRET-R"), None);
    h.http.route(
        nw_providers::CLAUDE_TOKEN,
        vec![HttpReply::text(500, "oops")],
    );
    let a = h.core.get_account(&id).unwrap_or_default();
    let row = h.core.account_poll(&a, AI_REFRESH_LEAD);
    assert_eq!(row["status"], json!("error"));
    assert_eq!(h.http.count(nw_providers::CLAUDE_USAGE), 0);
}

#[test]
fn preflight_usage_geo_block_trips_latch() {
    let h = H::new();
    let id = h.add("claude", "c", claude_cred(T0 + 7200.0, "SECRET-R"), None);
    h.http.route(
        nw_providers::CLAUDE_USAGE,
        vec![HttpReply::text(403, "{\"error\":\"unsupported_country\"}")],
    );
    let a = h.core.get_account(&id).unwrap_or_default();
    let row = h.core.account_poll(&a, AI_REFRESH_LEAD);
    assert_eq!(row["geo_blocked"], json!(true));
    assert_eq!(
        h.core.geo.latch(),
        (true, "Anthropic geo-block".to_string())
    );
}

#[test]
fn preflight_unsaved_latch_row_and_planned_provider() {
    let h = H::new();
    let id = h.add("claude", "c", claude_cred(T0 + 7200.0, "SECRET-R"), None);
    h.store.fail_write.store(true, Ordering::SeqCst);
    h.core
        .vault_store_cred(&id, &claude_cred(T0 + 9000.0, "SECRET-R2"));
    h.store.fail_write.store(false, Ordering::SeqCst);
    h.store.refuse_write.store(true, Ordering::SeqCst);
    let a = h.core.get_account(&id).unwrap_or_default();
    assert_eq!(
        h.core.account_poll(&a, AI_REFRESH_LEAD)["error"],
        json!(
            "vault locked: this machine could not read the accounts already stored, so nothing was overwritten"
        )
    );
    let row = h.core.account_poll(
        &json!({"id": "r", "provider": "replit", "label": "R", "cred": {}}),
        AI_REFRESH_LEAD,
    );
    assert_eq!(
        (row["status"].clone(), row["error"].clone()),
        (json!("planned"), json!("not supported yet"))
    );
    assert_eq!(h.http.calls.lock().len(), 0);
}

// ============================================================ billing (j1_core_regression.py)

#[test]
fn billing_identity_rules() {
    assert_eq!(
        billing_identity(
            "claude",
            &json!({"oauthAccount": {"emailAddress": "P@Example.test"}})
        ),
        Some("p@example.test".into())
    );
    assert_eq!(
        billing_identity(
            "google",
            &json!({"email": "a@example.test", "account": {"email": "b@example.test"}})
        ),
        None
    );
    assert_eq!(
        billing_identity("google", &json!({"email": "not-an-email"})),
        None
    );
    assert_eq!(
        billing_identity("google", &json!("renderer@example.test")),
        None
    );
}

#[test]
fn billing_poll_order_and_pacing() {
    let h = H::new();
    for (p, l) in [("railway", "r"), ("glm", "g"), ("codex", "c")] {
        h.add(p, l, json!({}), None);
    }
    let (rows, requested) = h.core.poll_accounts_due(false, AI_REFRESH_LEAD);
    assert!(requested);
    let order: Vec<_> = rows.iter().map(|r| r["label"].clone()).collect();
    assert_eq!(order, [json!("r"), json!("g"), json!("c")]);
    assert_eq!(*h.fx.sleeps.lock(), [2.0, 2.0]);
    assert_eq!(rows[0]["status"], json!("planned"));
}

#[test]
fn subscription_cache_six_hours_and_flags_stripped() {
    let h = H::new();
    let acct = json!({"id": "x", "provider": "codex"});
    let cred = codex_cred("acct-1", T0 + 9000.0, "SECRET-R");
    let first = h.core.account_subscription(&acct, &cred);
    assert_eq!(first["offline"], json!(true));
    assert_eq!(first["checked_at"], Value::Null);
    h.set_now(T0 + 3600.0);
    let second = h.core.account_subscription(&acct, &cred);
    assert!(
        second.get("offline").is_none(),
        "cached failure drops its flags"
    );
    assert_eq!(h.http.count(nw_providers::CODEX_SUBSCRIPTIONS), 1);
    h.set_now(T0 + 6.0 * 3600.0 + 1.0);
    h.core.account_subscription(&acct, &cred);
    assert_eq!(h.http.count(nw_providers::CODEX_SUBSCRIPTIONS), 2);
}

// ============================================================ display helpers

#[test]
fn until_formats() {
    let n = T0;
    assert_eq!(
        until(Some(&json!(n + 3.0 * 86400.0 + 4.0 * 3600.0 + 5.0)), n),
        "3d 4h"
    );
    assert_eq!(
        until(Some(&json!(n + 4.0 * 3600.0 + 12.0 * 60.0)), n),
        "4h 12m"
    );
    assert_eq!(until(Some(&json!(n + 42.0 * 60.0 + 30.0)), n), "42m");
    assert_eq!(until(Some(&json!(n - 1.0)), n), "now");
    assert_eq!(until(Some(&json!("2033-05-18T05:33:20Z")), n), "2h 0m");
    assert_eq!(
        until(Some(&json!("2033-05-18T05:33:20")), n),
        "2h 0m",
        "naive = UTC"
    );
    assert_eq!(until(Some(&json!("garbage")), n), "");
    assert_eq!(until(None, n), "");
    assert_eq!(until(Some(&Value::Null), n), "");
}

#[test]
fn legacy_pair_shapes() {
    let rows = vec![
        json!({"provider": "codex", "status": "error", "error": "http 500", "stale": true,
               "usage": {"session_pct": 3, "week_pct": 4}, "held": 7}),
        json!({"provider": "claude", "status": "ok", "usage": {"session_pct": 1, "model_name": "Opus"}}),
    ];
    let (c, x) = Core::legacy_pair(&rows);
    assert_eq!(
        c,
        json!({"err": null, "session_pct": 1, "model_name": "Opus", "plan": "MAX"})
    );
    assert_eq!(
        x,
        json!({"err": "http 500", "sess_pct": 3, "week_pct": 4, "held": 7, "stale": true})
    );
    let (c, x) = Core::legacy_pair(&[]);
    assert_eq!(c, json!({"err": "please run 'claude' and log in"}));
    assert_eq!(x, json!({"err": "please run 'codex' and log in"}));
}

#[test]
fn snapshot_rows_carry_no_secret_and_mark_dead_logins() {
    let h = H::new();
    h.add("claude", "ok", claude_cred(T0 + 7200.0, "SECRET-R"), None);
    h.add(
        "claude",
        "dead",
        json!({"claudeAiOauth": {"accessToken": "SECRET-A",
        "expiresAt": ((T0 - 60.0) * 1000.0) as i64}}),
        None,
    );
    h.add("replit", "plan", json!({}), None);
    let rows = h.core.accounts_snapshot();
    let st: Vec<_> = rows
        .iter()
        .map(|r| (r["status"].clone(), r["error"].clone()))
        .collect();
    assert_eq!(
        st,
        [
            (json!("ok"), Value::Null),
            (json!("error"), json!("LOGIN_EXPIRED:claude")),
            (json!("planned"), json!("not supported yet")),
        ]
    );
    assert_eq!(rows[1]["needs_login"], json!(true));
    assert!(!Value::Array(rows).to_string().contains("SECRET"));
    let dbg = format!("{:?}", h.core.vault.as_ref().map(|v| v.list_accounts()));
    assert!(!dbg.contains("SECRET"), "vault Debug leaks: {dbg}");
}

// ============================================================ account verbs

#[test]
fn rename_contract() {
    let h = H::new();
    let id = h.add("claude", "old", claude_cred(T0 + 7200.0, "SECRET-R"), None);
    std::fs::write(
        &h.ai.cache_path,
        json!({"ai": {"accounts": [{"id": id, "label": "old"}]}}).to_string(),
    )
    .unwrap();
    h.ai.account_rename(&id, "");
    h.ai.account_rename("nope", "x");
    h.ai.account_rename(&id, "work");
    let ms = h.msgs();
    let summary: Vec<_> = ms
        .iter()
        .map(|m| (m["err"].clone(), m["note"].clone()))
        .collect();
    assert_eq!(
        summary,
        [
            (json!("a label is required"), json!("")),
            (json!("no such account"), json!("")),
            (json!(""), json!("renamed")),
        ]
    );
    assert_eq!(ms[2]["accounts"][0]["label"], json!("work"));
    assert_eq!(
        h.read(&h.ai.cache_path)["ai"]["accounts"][0]["label"],
        json!("work")
    );
}

#[test]
fn remove_contract_and_refusal_names_reason() {
    let h = H::new();
    let id = h.add("claude", "c", claude_cred(T0 + 7200.0, "SECRET-R"), None);
    h.store.refuse_write.store(true, Ordering::SeqCst);
    h.ai.account_remove(&id);
    h.store.refuse_write.store(false, Ordering::SeqCst);
    h.ai.account_remove("nope");
    assert!(!h.ai.shared.ai_now.is_set());
    h.ai.account_remove(&id);
    let ms = h.msgs();
    assert_eq!(
        ms[0]["err"],
        json!(
            "vault locked: this machine could not read the accounts already stored, so nothing was overwritten"
        )
    );
    assert_eq!(ms[0]["accounts"].as_array().map(Vec::len), Some(1));
    assert_eq!(ms[1]["err"], json!("no such account"));
    assert_eq!(
        strip_t(ms[2].clone()),
        json!({"accounts": [], "err": "", "note": "removed"})
    );
    assert!(h.ai.shared.ai_now.is_set());
}

#[test]
fn verbs_without_vault_say_unavailable() {
    let h = H::with(Opts {
        vault: false,
        ..Opts::default()
    });
    h.ai.account_remove("a");
    h.ai.account_rename("a", "b");
    h.ai.account_refresh("a");
    let notes: Vec<_> = h.msgs().iter().map(|m| strip_t(m.clone())).collect();
    for (m, w) in notes.iter().zip(["remove", "rename", "refresh"]) {
        assert_eq!(
            *m,
            json!({"accounts": [], "err": "account vault unavailable", "note": w})
        );
    }
}

#[test]
fn refresh_single_account_paths() {
    let h = H::new();
    let id = h.add("claude", "c", claude_cred(T0 + 7200.0, "SECRET-R"), None);
    let rid = h.add("replit", "r", json!({}), None);
    h.http
        .route(nw_providers::CLAUDE_USAGE, vec![claude_usage(9, 9)]);
    h.ai.account_refresh(&rid);
    h.ai.account_refresh(&id);
    h.ai.account_refresh(&id); // inside the manual floor
    let ms = h.msgs();
    assert_eq!(ms[0]["err"], json!("not supported yet"));
    assert_eq!(ms[1]["note"], json!("single"));
    assert_eq!(ms[1]["err"], json!(""));
    assert_eq!(ms[1]["accounts"].as_array().map(Vec::len), Some(1));
    assert_eq!(ms[1]["accounts"][0]["status"], json!("ok"));
    assert_eq!(ms[2]["status"], json!("wait"));
    assert_eq!(ms[2]["reason"], json!(""));
    assert!(
        ms[2]["err"]
            .as_str()
            .unwrap_or("")
            .starts_with("polled recently, ")
    );
    assert_eq!(h.http.count(nw_providers::CLAUDE_USAGE), 1);
    assert_eq!(
        h.core.policy.snapshot().keys.len(),
        1,
        "planned provider got no schedule"
    );
}

#[test]
fn refresh_is_geo_gated_and_latched() {
    let h = H::new();
    let id = h.add("claude", "c", claude_cred(T0 + 7200.0, "SECRET-R"), None);
    h.set_ip("8.8.8.8", "IR");
    h.ai.account_refresh(&id);
    h.core.geo.trip_latch("");
    h.ai.account_refresh(&id);
    let ms = h.msgs();
    assert_eq!(ms[0]["err"], json!("VPN required"));
    assert_eq!(ms[1]["err"], json!("blocked"));
    assert_eq!(h.http.calls.lock().len(), 0);
}

#[test]
fn refresh_refusal_wording() {
    // account_save_failure_regression.py RefusalWording
    let case = |rec: &dyn Fn(&H, &str)| -> Value {
        let h = H::new();
        let id = h.add(
            "codex",
            "c",
            codex_cred("acct-1", T0 + 9000.0, "SECRET-R"),
            None,
        );
        rec(&h, &h.key("codex", &id));
        h.ai.account_refresh(&id);
        strip_t(h.msgs().pop().unwrap_or_default())
    };
    let e = case(&|h, k| {
        h.core.policy.record_error(k, "codex", Some(T0));
    });
    assert!(!e["err"].as_str().unwrap_or("").contains("polled recently"));
    assert_eq!(e["reason"], json!("error backoff"));
    let e = case(&|h, k| {
        h.core
            .policy
            .record_rate_limited(k, "codex", None, Some(T0));
    });
    assert_eq!(e["reason"], json!("rate limited"));
    let e = case(&|h, k| {
        h.core.policy.record_login_dead(k, "codex", Some(T0 - 10.0));
        h.core.policy.record_login_dead(k, "codex", Some(T0));
    });
    // a valid credential lifts the dead-login hold before the check.
    assert_ne!(e["reason"], json!("login expired"));
    let h = H::new();
    let id = h.add(
        "codex",
        "c",
        codex_cred("acct-1", T0 - 600.0, "SECRET-R"),
        None,
    );
    h.core
        .policy
        .record_login_dead(&h.key("codex", &id), "codex", Some(T0));
    h.ai.account_refresh(&id);
    let m = strip_t(h.msgs().pop().unwrap_or_default());
    assert_eq!(m["err"], json!("ChatGPT login expired - sign in again"));
    assert_eq!(m["reason"], json!("login expired"));
}

#[test]
fn providers_emit_marks_login_capable_live_only() {
    let h = H::new();
    h.ai.providers_emit();
    let m = h.msgs().pop().unwrap_or_default();
    assert_eq!(m["err"], json!(""));
    let p = m["providers"].as_array().cloned().unwrap_or_default();
    assert_eq!(p.len(), 12);
    assert_eq!(p[0]["id"], json!("claude"));
    assert_eq!(p[0]["login"], json!(true));
    assert_eq!(p[1]["login"], json!(false));
    let replit = p
        .iter()
        .find(|x| x["id"] == json!("replit"))
        .cloned()
        .unwrap_or_default();
    assert_eq!(replit["login"], json!(false));
    assert_eq!(
        replit
            .as_object()
            .map(|o| o.keys().cloned().collect::<Vec<_>>()),
        Some(
            vec!["id", "name", "status", "auth", "hint", "login"]
                .into_iter()
                .map(String::from)
                .collect()
        )
    );
}

#[test]
fn migrate_imports_once_and_reports_count() {
    let mut cli = FakeCli::default();
    cli.files.insert(
        "C:/fake/.codex/auth.json".into(),
        codex_cred("acct-7", T0 + 9000.0, "SECRET-R7"),
    );
    let h = H::with(Opts {
        cli,
        ..Opts::default()
    });
    h.ai.migrate();
    h.ai.migrate();
    let ms = h.msgs();
    assert_eq!(ms.len(), 1, "second run is 'already imported', silent");
    assert_eq!(ms[0]["note"], json!("imported 1"));
    assert_eq!(ms[0]["accounts"][0]["provider"], json!("codex"));
    let none = H::with(Opts {
        vault: false,
        ..Opts::default()
    });
    assert_eq!(none.core.migrate_once(), (0, "vault unavailable".into()));
}

#[test]
fn keepalive_is_geo_gated_then_refreshes_expiring() {
    let h = H::new();
    let id = h.add("claude", "c", claude_cred(T0 + 600.0, "SECRET-R"), None);
    h.http.route(
        nw_providers::CLAUDE_TOKEN,
        vec![HttpReply::json(
            200,
            json!({"access_token": "SECRET-A2",
            "refresh_token": "SECRET-R2", "expires_in": 28800}),
        )],
    );
    h.core.keepalive_once(Some("8.8.8.8"), Some("IR"));
    assert_eq!(h.http.count(nw_providers::CLAUDE_TOKEN), 0);
    h.core.geo.trip_latch("x");
    h.core.keepalive_once(Some("8.8.8.8"), Some("DE"));
    assert_eq!(h.http.count(nw_providers::CLAUDE_TOKEN), 0);
    let h2 = H::new();
    let id2 = h2.add("claude", "c", claude_cred(T0 + 600.0, "SECRET-R"), None);
    h2.http.route(
        nw_providers::CLAUDE_TOKEN,
        vec![HttpReply::json(
            200,
            json!({"access_token": "SECRET-A2",
            "refresh_token": "SECRET-R2", "expires_in": 28800}),
        )],
    );
    h2.core.keepalive_once(Some("8.8.8.8"), Some("DE"));
    assert_eq!(h2.http.count(nw_providers::CLAUDE_TOKEN), 1);
    let s = h2.core.get_account(&id2).unwrap_or_default();
    assert_eq!(
        s["cred"]["claudeAiOauth"]["refreshToken"],
        json!("SECRET-R2")
    );
    let _ = id;
}

// ============================================================ discovery

#[test]
fn cred_scan_whitelists_locations_and_matches_vault() {
    let h = H::new();
    let id = h.add(
        "codex",
        "c",
        codex_cred("acct-9", T0 + 10.0, "SECRET-old"),
        None,
    );
    h.ai.cred_scan();
    let m = strip_t(h.msgs().pop().unwrap_or_default());
    assert_eq!(m["found"], json!(["codex"]));
    assert_eq!(m["missing"], json!(["claude"]));
    assert_eq!(m["note"], json!("scan"));
    assert_eq!(m["generated_at"], json!("2033-05-18T03:33:20+00:00"));
    let codex = &m["providers"][1];
    assert_eq!(codex["provider"], json!("codex"));
    assert_eq!(codex["in_vault"], json!(true));
    assert_eq!(codex["account_id"], json!(id));
    assert_eq!(codex["matched_by"], json!("fingerprint"));
    assert_eq!(
        codex["locations"],
        json!([{"path": "C:/fake/.codex/auth.json", "kind": "cli", "exists": true, "confidence": "high"}])
    );
    assert_eq!(
        m["providers"][0],
        json!({"provider": "claude", "found": false, "reason": "not_found: none", "source": null,
               "source_kind": null, "locations": [], "in_vault": false, "account_id": null,
               "matched_by": null})
    );
}

#[test]
fn cred_import_guards_and_success() {
    let h = H::new();
    h.ai.cred_import(" ", None, None);
    h.ai.cred_import("nope", None, None);
    h.ai.cred_import("codex", Some("C:/elsewhere/x.json"), None);
    h.ai.cred_import("claude", None, None);
    h.ai.cred_import("codex", None, Some(" work "));
    h.ai.cred_import("codex", None, None);
    let ms: Vec<_> = h.msgs().into_iter().map(strip_t).collect();
    let errs: Vec<_> = ms.iter().map(|m| m["err"].clone()).collect();
    assert_eq!(
        errs,
        [
            json!("a provider is required"),
            json!("unknown provider: nope"),
            json!("unknown location for codex"),
            json!("not_found: no candidate path"),
            json!(""),
            json!("that account is already in the vault"),
        ]
    );
    assert!(
        ms.iter()
            .all(|m| m["note"] == json!("import") || m["note"] == json!("imported"))
    );
    let acct = &ms[4]["account"];
    assert_eq!(acct["label"], json!("work"));
    assert_eq!(acct["source"], json!("import"));
    assert_eq!(acct["cred_path"], json!("C:/fake/.codex/auth.json"));
    assert_eq!(
        acct.as_object().map(|o| o.len()),
        Some(6),
        "id provider label added_at source cred_path only"
    );
    assert_eq!(ms[5]["account_id"], acct["id"]);
    assert!(h.ai.shared.ai_now.is_set());
}

#[test]
fn discovery_missing_answers_each_command() {
    let h = H::with(Opts {
        discovery: false,
        ..Opts::default()
    });
    h.ai.cred_scan();
    h.ai.windsurf_cached();
    let ms: Vec<_> = h.msgs().into_iter().map(strip_t).collect();
    let e = "credential discovery unavailable (aicredsources not importable)";
    assert_eq!(
        ms,
        [
            json!({"providers": [], "found": [], "missing": [], "err": e, "note": "scan"}),
            json!({"ok": false, "err": e}),
        ]
    );
}

#[test]
fn windsurf_cached_picks_either_field_spelling() {
    let h = H::new();
    h.ai.windsurf_cached();
    assert_eq!(
        strip_t(h.msgs().pop().unwrap_or_default()),
        json!({"ok": true, "plan": {"name": "Pro"}, "path": "C:/fake/state.vscdb",
               "key": "windsurf.settings.cachedPlanInfo", "written_at": 1999999000.0,
               "written_at_iso": "2033-05-18T03:16:40+00:00", "age_seconds": 1000.0,
               "stale": false, "cached": true, "err": ""})
    );
}

// ============================================================ dispatch

#[test]
fn handle_thread_vs_inline_and_unknown() {
    let h = H::new();
    let eng = AiEngine::from_parts(h.ai.clone());
    assert!(
        !eng.handle(&json!({"cmd": "copy", "text": "x"})),
        "not an AI verb"
    );
    assert!(!eng.handle(&json!({"cmd": 5})));
    assert!(
        !eng.handle(&json!({"cmd": "refresh"})),
        "net engine must see refresh too"
    );
    assert!(h.ai.shared.ai_now.is_set());
    h.ai.shared.ai_now.clear();
    assert!(eng.handle(&json!({"cmd": "ai_refresh"})));
    assert!(h.ai.shared.ai_now.is_set());
    assert!(eng.handle(&json!({"cmd": "ai_accounts_list"})));
    assert_eq!(
        strip_t(h.msgs().pop().unwrap_or_default()),
        json!({"accounts": [], "err": "", "note": ""})
    );
    assert!(eng.handle(&json!({"cmd": "ai_login"})));
    assert!(eng.handle(&json!({"cmd": "ai_account_add", "provider": "codex", "label": " w "})));
    assert!(eng.handle(&json!({"cmd": "ai_account_login", "id": "abc"})));
    assert!(eng.handle(&json!({"cmd": "ai_login_cancel"})));
    assert!(eng.handle(&json!({"cmd": "ai_cred_import", "provider": 7, "path": 3})));
    eng.settle(5.0);
    let mut calls = h.login.calls.lock().clone();
    calls.sort();
    assert_eq!(
        calls,
        [
            "cancel",
            "login claude||None",
            "login codex|w|None",
            "login ||Some(\"abc\")",
        ]
    );
    let ms = h.msgs();
    assert_eq!(
        ms.last().map(|m| m["err"].clone()),
        Some(json!("a provider is required"))
    );
    eng.join();
}

// ============================================================ login wiring (k1_login_open_regression.py)

struct FakeApi {
    created: AtomicUsize,
    cred: Value,
}
impl LoginApi for FakeApi {
    type Handle = ();
    fn supported(&self, _pid: &str) -> Result<bool, String> {
        Ok(true)
    }
    fn create(&self, _pid: &str) -> Result<(), String> {
        self.created.fetch_add(1, Ordering::SeqCst);
        Ok(())
    }
    fn launch(&self, _pid: &str, _h: &()) -> Result<(), String> {
        Ok(())
    }
    fn wait(&self, _h: &(), _t: f64, _abort: &dyn Fn() -> bool) -> WaitOutcome {
        WaitOutcome::Ok(Cred(self.cred.clone()))
    }
    fn kill(&self, _h: &()) {}
    fn teardown(&self, _h: &()) -> Result<(), String> {
        Ok(())
    }
    fn duplicate(&self, _pid: &str, _cred: &Value, _accounts: &[Value]) -> (bool, String) {
        (false, String::new())
    }
    fn dir(&self, _h: &()) -> String {
        "C:/sandbox".into()
    }
    fn cred_path(&self, _h: &()) -> Option<PathBuf> {
        None
    }
}

struct FakeTicker(Arc<FakeFx>);
impl Ticker for FakeTicker {
    fn now(&self) -> f64 {
        self.0.now()
    }
    fn sleep(&self, _secs: f64) {}
}

fn orchestrator(h: &H) -> (Arc<LoginOrchestrator<FakeApi>>, Arc<FakeApi>) {
    let api = Arc::new(FakeApi {
        created: AtomicUsize::new(0),
        cred: claude_cred(T0 + 7200.0, "SECRET-R-login"),
    });
    let host = Arc::new(LoginBridge {
        core: h.core.clone(),
        bus: h.ai.bus.clone(),
        shared: h.ai.shared.clone(),
    });
    let o = Arc::new(LoginOrchestrator::new(
        api.clone(),
        host,
        Arc::new(FakeTicker(h.fx.clone())),
    ));
    (o, api)
}

#[test]
fn login_gate_denies_before_sandbox_or_account_read() {
    let h = H::new();
    let (o, api) = orchestrator(&h);
    h.set_ip("8.8.8.8", "IR");
    o.isolated_login("claude", "", None);
    h.set_ip("8.8.8.8", "DE");
    *h.trace.default.lock() = Some("US".into());
    o.isolated_login("claude", "", None);
    let ms: Vec<_> = h.msgs().into_iter().map(strip_t).collect();
    assert_eq!(
        ms[0],
        json!({"accounts": [], "err": "VPN required", "note": ""})
    );
    assert_eq!(ms[1]["err"], json!("VPN required (geo mismatch DE/US)"));
    assert_eq!(api.created.load(Ordering::SeqCst), 0);
}

#[test]
fn login_adds_account_with_default_label_and_no_secret_on_bus() {
    let h = H::new();
    let (o, api) = orchestrator(&h);
    o.isolated_login("claude", "", None);
    let ms: Vec<_> = h.msgs().into_iter().map(strip_t).collect();
    let stages: Vec<_> = ms
        .iter()
        .map(|m| m.get("stage").cloned().unwrap_or(Value::Null))
        .collect();
    assert_eq!(stages, [json!("sandbox"), json!("console"), Value::Null]);
    assert_eq!(
        ms[0],
        json!({"accounts": [], "err": "", "note": "isolated sign-in prepared", "status": "login",
               "stage": "sandbox", "provider": "claude", "isolated": true})
    );
    assert_eq!(ms[2]["note"], json!("account added"));
    assert_eq!(ms[2]["accounts"][0]["label"], json!("Claude Code 1"));
    assert_eq!(api.created.load(Ordering::SeqCst), 1);
    assert!(h.ai.shared.ai_now.is_set());
    // a second identical sign-in is refused as a duplicate (durable fp).
    o.isolated_login("claude", "", None);
    let last = strip_t(h.msgs().pop().unwrap_or_default());
    assert_eq!(last["status"], json!("refused"));
    assert_eq!(last["stage"], json!("duplicate"));
}

#[test]
fn capture_identity_staples_only_account_uuid() {
    let dir = tempfile::tempdir().expect("tmp");
    let cdir = dir.path().join(".claude");
    std::fs::create_dir_all(&cdir).unwrap();
    std::fs::write(
        dir.path().join(".claude.json"),
        json!({"oauthAccount": {"accountUuid": "uuid-1", "emailAddress": "me@example.test"}})
            .to_string(),
    )
    .unwrap();
    let cred = claude_cred(T0 + 10.0, "SECRET-R");
    let out = capture_identity(
        "claude",
        cred.clone(),
        Some(&cdir.join(".credentials.json")),
    );
    assert_eq!(out["oauthAccount"], json!({"accountUuid": "uuid-1"}));
    assert!(
        !out.to_string().contains("example.test"),
        "never stores the email"
    );
    assert_eq!(capture_identity("codex", cred.clone(), None), cred);
}

// ============================================================ wave 6: egress cut-off

pub(crate) fn open_egress(h: &H) {
    h.ai.shared.geo.set_egress("8.8.8.8", "DE");
    let _ = h.ai.shared.geo.verdict(Some("8.8.8.8"), Some("DE"), true);
}

#[test]
fn revoked_egress_sends_no_vendor_request() {
    let h = H::new();
    h.ai.shared.geo.revoke_egress();
    let r = h
        .core
        .http
        .request("GET", "https://api.anthropic.com/x", &[], None, 5.0);
    assert_eq!((r.status, r.raw.as_str()), (0, "geo_blocked"));
    assert_eq!(h.http.count(""), 0, "nothing reached the transport");
}

#[test]
fn iranian_egress_sends_no_vendor_request() {
    let h = H::new();
    h.ai.shared.geo.set_egress("2.57.3.1", "IR");
    assert!(h.core.egress_closed());
    let r = h
        .core
        .http
        .request("GET", "https://api.openai.com/x", &[], None, 5.0);
    assert_eq!(r.raw, "geo_blocked");
    assert_eq!(h.http.count(""), 0);
}

#[test]
fn open_egress_passes_requests_through() {
    let h = H::new();
    open_egress(&h);
    assert!(h.core.egress_open() && !h.core.egress_closed());
    h.http.route("https://x", vec![HttpReply::text(200, "ok")]);
    assert_eq!(
        h.core
            .http
            .request("GET", "https://x/a", &[], None, 5.0)
            .status,
        200
    );
}

#[test]
fn keepalive_and_poll_stop_when_egress_revoked() {
    let h = H::new();
    open_egress(&h);
    h.ai.shared.geo.revoke_egress();
    h.core.keepalive_once(Some("8.8.8.8"), Some("DE"));
    let (_, _, requested) = h.core.poll_legacy(false);
    assert!(!requested);
    assert_eq!(h.http.count(""), 0);
}

#[test]
fn wake_on_verdict_back_to_ok_is_not_manual() {
    let h = H::new();
    h.ai.shared.geo.revoke_egress();
    let g = h.ai.shared.geo.clone();
    let t = std::thread::spawn(move || {
        std::thread::sleep(std::time::Duration::from_millis(100));
        g.set_egress("8.8.8.8", "DE");
        let _ = g.verdict(Some("8.8.8.8"), Some("DE"), true);
    });
    let start = std::time::Instant::now();
    let manual = h.ai.wait_ai(30.0);
    t.join().expect("join");
    assert!(!manual, "wake must not bypass policy intervals");
    assert!(start.elapsed().as_secs() < 5);
    assert!(!h.ai.shared.ai_now.is_set());
}

#[test]
fn closed_egress_keeps_every_account_row_stale_and_sends_nothing() {
    let h = H::new();
    let a = h.add("claude", "a", claude_cred(T0 + 7200.0, "SECRET-R1"), None);
    let b = h.add("claude", "b", claude_cred(T0 + 7200.0, "SECRET-R2"), None);
    h.ai.shared.geo.set_egress("2.57.3.1", "IR");
    let (rows, requested) = h.core.poll_accounts_due(false, AI_REFRESH_LEAD);
    assert!(!requested);
    assert_eq!(rows.len(), 2, "no account dropped while egress is closed");
    for id in [&a, &b] {
        let r = rows.iter().find(|r| r["id"] == json!(id)).expect("row");
        assert_eq!(r["stale"], json!(true));
        assert_eq!(r["error"], json!("VPN required"));
    }
    assert_eq!(h.http.count(""), 0);
}
