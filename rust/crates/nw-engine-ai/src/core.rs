//! core.py §13-16: the AI orchestration that sits between the sidecar and
//! the provider/vault/policy crates. Every unit cites its core.py lines.
//!
//! Values: vault rows and poll results are `serde_json::Value` objects, the
//! same dicts Python passes around. Account *rows* built here never carry a
//! credential (`acct_row`); the raw account objects (with `cred`) never leave
//! this module except through the vault/login seams.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::sync::Arc;

use nw_geo::GeoGate;
use nw_policy::{HoldKind, Outcome, Policy, RetryAfter};
use nw_providers::{AiHttp, Dict};
use nw_vault::{CliSource, ReadStatus, SecretStore, Vault};
use parking_lot::Mutex;
use serde_json::{Map, Value, json};

use crate::fx::Fx;

/// core.py:4402
pub const AI_WAITING: &str = "waiting for next poll";
/// core.py:2709-2710
pub const NOT_CONFIGURED_CLAUDE: &str = nw_policy::NOT_CONFIGURED_CLAUDE;
pub const NOT_CONFIGURED_CODEX: &str = nw_policy::NOT_CONFIGURED_CODEX;
/// core.py:3856
pub const AI_UNSAVED_DEFAULT: &str = "credential not saved";
/// core.py:2678
pub const AI_REFRESH_LEAD: f64 = 3600.0;
/// core.py:2679
pub const AI_KEEPALIVE: f64 = 1800.0;
/// core.py:2684
pub const AI_CRED_MAX_STALE: f64 = 16.0 * 86400.0;
/// core.py:3395
pub const AI_ACCT_SPACING: f64 = 2.0;
/// core.py:3087
pub const TOKEN_429: &str = "refresh failed (429)";
/// core.py:2671
pub const AI_HTTP_TIMEOUT: f64 = 20.0;
/// core.py:4109-4110
const SUB_FLAGS: [&str; 6] = [
    "offline",
    "rate_limited",
    "retry_after",
    "blocked_html",
    "geo_blocked",
    "transport_denied",
];
/// core.py:4380-4381
const FETCH_FLAGS: [&str; 6] = [
    "rate_limited",
    "retry_after",
    "blocked_html",
    "geo_blocked",
    "offline",
    "transport_denied",
];
/// core.py:4245/4618/4669 — planned providers that still poll billing.
const SUB_ONLY: [&str; 2] = ["railway", "glm"];
/// core.py:3949 `_CLI_LOGIN_KEY`
fn cli_login_key(pid: &str) -> Option<&'static str> {
    match pid {
        "claude" => Some("claudeAiOauth"),
        "codex" => Some("tokens"),
        _ => None,
    }
}
/// core.py:4382 `_GEO_VENDOR`
fn geo_vendor(pid: &str) -> &str {
    match pid {
        "claude" => "Anthropic",
        "codex" => "OpenAI",
        p => p,
    }
}

// ------------------------------------------------------------ value helpers

/// Python truthiness of a JSON value (`None` = missing key).
pub(crate) fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

/// `d.get(k) or ""` for a string field.
pub(crate) fn sget<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or("")
}

fn num(v: Option<&Value>) -> Option<f64> {
    match v? {
        Value::Number(n) => n.as_f64(),
        _ => None,
    }
}

/// `max(1, int(left + 0.999))`.
pub(crate) fn ceil_secs(left: f64) -> i64 {
    ((left + 0.999).trunc() as i64).max(1)
}

/// core.py:4405-4411 `_ai_err_text`.
pub fn err_text(result: &Value) -> String {
    let raw = result
        .get("error")
        .filter(|v| truthy(Some(v)))
        .or_else(|| result.get("err"));
    match raw {
        Some(Value::String(s)) => s.clone(),
        Some(v) if truthy(Some(v)) => v.to_string(),
        _ => String::new(),
    }
}

/// core.py:4414-4421 `_ai_has_reading`.
pub fn has_reading(result: &Value) -> bool {
    let Some(m) = result.as_object() else {
        return false;
    };
    if !err_text(result).is_empty() {
        return false;
    }
    if m.contains_key("usage") {
        return truthy(m.get("usage"));
    }
    m.iter()
        .any(|(k, v)| k.ends_with("_pct") && matches!(v, Value::Number(_)))
}

/// core.py:4915-4938 `_until`: epoch seconds or ISO 8601 -> `3d 4h` /
/// `4h 12m` / `42m` / `now`; unparsable -> "". A naive ISO time is UTC.
pub fn until(ts: Option<&Value>, now: f64) -> String {
    let t = match ts {
        None | Some(Value::Null) => return String::new(),
        Some(Value::Number(n)) => n.as_f64(),
        Some(Value::Bool(b)) => Some(if *b { 1.0 } else { 0.0 }),
        Some(Value::String(s)) => iso_epoch(s),
        Some(_) => None,
    };
    let Some(t) = t.filter(|t| t.is_finite()) else {
        return String::new();
    };
    let s = t - now;
    if s <= 0.0 {
        return "now".into();
    }
    let s = s as i64;
    let (d, r) = (s / 86400, s % 86400);
    let (h, r) = (r / 3600, r % 3600);
    let m = r / 60;
    if d > 0 {
        format!("{d}d {h}h")
    } else if h > 0 {
        format!("{h}h {m}m")
    } else {
        format!("{m}m")
    }
}

/// ISO 8601 -> epoch, naive treated as UTC (core.py:4923-4925).
fn iso_epoch(s: &str) -> Option<f64> {
    let s = s.trim().replace('Z', "+00:00");
    let s = if s.len() == 10 {
        format!("{s}T00:00:00+00:00")
    } else {
        let time = s.get(10..).unwrap_or("");
        if time.contains('+') || time.contains('-') {
            s
        } else {
            format!("{s}+00:00")
        }
    };
    nw_providers::parse_ts(Some(&Value::String(s)))
}

/// core.py:4080-4105 `_usage_relative`.
pub fn usage_relative(usage: &Value, now: f64) -> Value {
    let Some(m) = usage.as_object() else {
        return usage.clone();
    };
    let mut out = m.clone();
    for (k, v) in m {
        if !(k.ends_with("_reset") || k.ends_with("_reset_ts")) {
            continue;
        }
        if v.is_null() || v.as_str() == Some("") {
            continue;
        }
        let rel = until(Some(v), now);
        if !rel.is_empty() {
            out.insert(k.clone(), Value::String(rel));
        }
    }
    Value::Object(out)
}

/// core.py:4149-4161 `_billing_identity`: one unique email bound inside the
/// stored credential, else none. Never from a renderer-supplied string.
pub fn billing_identity(pid: &str, cred: &Value) -> Option<String> {
    let c = cred.as_object()?;
    let mut boxes = vec![c];
    for k in [pid, "oauthAccount", "claudeAiOauth", "account"] {
        if let Some(Value::Object(b)) = c.get(k) {
            boxes.push(b);
        }
    }
    let mut emails: HashSet<String> = HashSet::new();
    for b in boxes {
        for k in ["email", "emailAddress"] {
            if let Some(Value::String(e)) = b.get(k)
                && e.contains('@')
                && !e.is_empty()
                && e.chars().count() <= 254
            {
                emails.insert(e.trim().to_lowercase());
            }
        }
    }
    if emails.len() == 1 {
        emails.into_iter().next()
    } else {
        None
    }
}

/// core.py:3467-3479 `_cred_fingerprint`: sha256 of compact sorted JSON,
/// first 16 hex. Compared, never shown.
pub fn cred_digest(cred: &Value) -> String {
    use sha2::Digest;
    let mut s = String::new();
    canon(cred, &mut s);
    hex::encode(sha2::Sha256::digest(s.as_bytes()))
        .chars()
        .take(16)
        .collect()
}

fn canon(v: &Value, out: &mut String) {
    match v {
        Value::Object(m) => {
            let sorted: BTreeMap<&String, &Value> = m.iter().collect();
            out.push('{');
            for (i, (k, v)) in sorted.into_iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                out.push_str(&Value::String(k.clone()).to_string());
                out.push(':');
                canon(v, out);
            }
            out.push('}');
        }
        Value::Array(a) => {
            out.push('[');
            for (i, v) in a.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                canon(v, out);
            }
            out.push(']');
        }
        other => out.push_str(&other.to_string()),
    }
}

fn normcase(p: &str) -> String {
    nw_vault::normcase(p)
}

/// core.py:105-115 `cred_paths`: configured locations first, then the
/// standard one; duplicates dropped by normcase.
pub fn cred_paths(cfg: &nw_core::Config, key: &str, default: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    let configured = cfg
        .str(key, "")
        .split(';')
        .map(|p| cfg.expand(p.trim()))
        .filter(|p| !p.is_empty())
        .collect::<Vec<_>>();
    for p in configured.into_iter().chain([default.to_string()]) {
        if seen.insert(normcase(&p)) {
            out.push(p);
        }
    }
    out
}

// ------------------------------------------------------------ state

#[derive(Default)]
struct SubEntry {
    attempted_at: f64,
    result: Map<String, Value>,
}

#[derive(Default)]
struct State {
    /// core.py:3849 `AI_UNSAVED` aid -> reason.
    unsaved: HashMap<String, String>,
    /// core.py:3853 `AI_PENDING` aid -> rotated cred (SECRET).
    pending: HashMap<String, Value>,
    /// core.py:3027 `_LEGACY_PENDING` provider -> (path, doc) (SECRET).
    legacy_pending: HashMap<String, (String, Value)>,
    /// core.py:4108 `_AI_SUBSCRIPTIONS`.
    subs: HashMap<(String, String), SubEntry>,
    /// core.py:4386 `_AI_LAST_ROWS`.
    last_rows: HashMap<String, Value>,
    /// core.py:4390 `_AI_LAST_GOOD`.
    last_good: HashMap<String, Value>,
    /// core.py:4394 `_AI_ACTIVE_KEYS`.
    active_keys: Option<Vec<String>>,
    /// core.py:4398 `_AI_DEAD_FP`.
    dead_fp: HashMap<String, String>,
}

/// Last-line guard on EVERY vendor request (poll, usage, billing, token
/// refresh, keepalive): while the egress is Iranian or revoked nothing is
/// handed to the transport at all.
struct GatedHttp {
    inner: Arc<dyn AiHttp>,
    geo: Arc<GeoGate>,
}

impl AiHttp for GatedHttp {
    fn request(
        &self,
        method: &str,
        url: &str,
        headers: &[(String, String)],
        body: Option<&[u8]>,
        timeout_s: f64,
    ) -> nw_providers::HttpReply {
        if egress_closed(&self.geo) {
            return nw_providers::HttpReply::offline("geo_blocked");
        }
        self.inner.request(method, url, headers, body, timeout_s)
    }
}

/// Iranian current IP, or an egress that was observed/revoked and is not OK.
/// (No observation yet is left to the transport, which denies it.)
fn egress_closed(geo: &GeoGate) -> bool {
    let e = geo.egress_verdict();
    e.iran || (e.generation.is_some() && !e.ok)
}

/// The effects and process-wide state core.py kept in module globals.
pub struct Core {
    pub fx: Arc<dyn Fx>,
    pub http: Arc<dyn AiHttp>,
    pub geo: Arc<GeoGate>,
    /// The ONE process policy (aipolicy module state).
    pub policy: Arc<Policy>,
    /// `None` = `ai_vault_ready()` false.
    pub vault: Option<Arc<Vault>>,
    /// The vault's byte store, for read-status probing.
    pub store: Option<Arc<dyn SecretStore>>,
    pub cli: Arc<dyn CliSource + Send + Sync>,
    /// core.py:2702-2705
    pub claude_paths: Vec<String>,
    pub codex_paths: Vec<String>,
    /// `AI_ACCT_SPACING` (tests set 0 or keep 2.0 and read the fake sleeps).
    pub spacing: f64,
    st: Mutex<State>,
}

/// Everything [`Core::new`] needs.
pub struct CoreDeps {
    pub fx: Arc<dyn Fx>,
    pub http: Arc<dyn AiHttp>,
    pub geo: Arc<GeoGate>,
    pub policy: Arc<Policy>,
    pub vault: Option<Arc<Vault>>,
    pub store: Option<Arc<dyn SecretStore>>,
    pub cli: Arc<dyn CliSource + Send + Sync>,
    pub claude_paths: Vec<String>,
    pub codex_paths: Vec<String>,
}

impl Core {
    pub fn new(d: CoreDeps) -> Self {
        Self {
            fx: d.fx,
            http: Arc::new(GatedHttp {
                inner: d.http,
                geo: d.geo.clone(),
            }),
            geo: d.geo,
            policy: d.policy,
            vault: d.vault,
            store: d.store,
            cli: d.cli,
            claude_paths: d.claude_paths,
            codex_paths: d.codex_paths,
            spacing: AI_ACCT_SPACING,
            st: Mutex::new(State::default()),
        }
    }

    fn now(&self) -> f64 {
        self.fx.now()
    }

    /// True while no vendor request may be sent (Iranian / revoked egress).
    pub fn egress_closed(&self) -> bool {
        egress_closed(&self.geo)
    }

    /// Strictly OK: observed, verdict ok, not Iranian, latch clear.
    pub fn egress_open(&self) -> bool {
        let e = self.geo.egress_verdict();
        e.generation.is_some() && e.ok && !e.iran && !e.blocked
    }

    fn trip(&self, reason: &str) {
        self.geo.trip_latch(reason);
    }

    // ---------------------------------------------------------- registry

    /// core.py:3398 `ai_vault_ready`.
    pub fn vault_ready(&self) -> bool {
        self.vault.is_some()
    }

    /// The vault exists but its bytes cannot be read (sidecar.py:550-563
    /// "unreadable"). Python only reached this on an exception; the Rust
    /// vault never raises, so the store's read status is asked instead
    /// (hardening: an unreadable vault never falls back to the CLI files).
    pub fn vault_unreadable(&self) -> bool {
        match (&self.vault, &self.store) {
            (Some(v), Some(s)) => matches!(
                s.read(v.path()).1,
                ReadStatus::Unreadable | ReadStatus::Error
            ),
            _ => false,
        }
    }

    /// Raw vault rows as dicts (secrets included; in-process only).
    pub fn accounts(&self) -> Vec<Value> {
        self.vault
            .as_ref()
            .map(|v| {
                v.list_accounts()
                    .into_iter()
                    .map(|a| Value::Object(a.into_map()))
                    .collect()
            })
            .unwrap_or_default()
    }

    pub fn get_account(&self, id: &str) -> Option<Value> {
        self.vault
            .as_ref()?
            .get_account(id)
            .map(|a| Value::Object(a.into_map()))
    }

    /// core.py:3403-3410 `ai_providers_list`.
    pub fn providers_list(&self) -> Vec<Value> {
        nw_providers::PROVIDERS
            .iter()
            .map(|p| {
                json!({"id": p.id, "name": p.name, "status": p.status, "auth": p.auth,
                       "hint": p.hint})
            })
            .collect()
    }

    /// core.py:3413-3432 `ai_provider_login_error`.
    pub fn provider_login_error(&self, pid: &str) -> Option<String> {
        match nw_providers::provider(pid) {
            None => Some(format!(
                "unknown provider: {}",
                if pid.is_empty() { "?" } else { pid }
            )),
            Some(p) if p.status != "live" => Some(nw_providers::NOT_SUPPORTED.into()),
            Some(_) => None,
        }
    }

    /// core.py:3435-3449 `_provider_is_live`.
    pub fn provider_is_live(&self, pid: &str) -> bool {
        nw_providers::is_live(pid)
    }

    /// core.py:3452-3464 `_cli_cred_paths`.
    fn cli_cred_paths(&self, pid: &str) -> &[String] {
        match pid {
            "claude" => &self.claude_paths,
            "codex" => &self.codex_paths,
            _ => &[],
        }
    }

    /// core.py:4894-4911 `_default_label`.
    pub fn default_label(&self, pid: &str) -> String {
        let n = 1 + self
            .accounts()
            .iter()
            .filter(|a| sget(a, "provider") == pid)
            .count();
        let name = nw_providers::provider(pid).map_or(pid, |p| p.name);
        format!("{name} {n}")
    }

    // ---------------------------------------------------------- display rows

    /// core.py:4164-4189 `_acct_row`. Free of anything secret.
    pub fn acct_row(
        &self,
        acct: &Value,
        cred: &Value,
        status: &str,
        usage: Option<&Value>,
        error: Option<&str>,
        needs_login: bool,
    ) -> Value {
        let pid = sget(acct, "provider");
        let id = acct.get("id").cloned().unwrap_or(Value::Null);
        let exp = nw_providers::cred_expiry(pid, cred).filter(|e| *e != 0.0);
        let label = acct
            .get("label")
            .filter(|v| truthy(Some(v)))
            .cloned()
            .unwrap_or_else(|| Value::String(pid.into()));
        let usage = match usage {
            Some(u) if truthy(Some(u)) => usage_relative(u, self.now()),
            _ => Value::Null,
        };
        let sub = {
            let st = self.st.lock();
            st.subs
                .get(&(pid.to_string(), id.as_str().unwrap_or("").to_string()))
                .map(|e| e.result.clone())
                .unwrap_or_default()
        };
        json!({
            "id": id,
            "provider": pid,
            "label": label,
            "status": status,
            "usage": usage,
            "error": error.filter(|e| !e.is_empty()),
            "expires_at": exp.map(|e| e as i64),
            "needs_login": needs_login,
            "billing_identity": billing_identity(pid, cred),
            "subscription": Value::Object(sub),
        })
    }

    /// core.py:4192-4201 `_needs_login`.
    pub fn needs_login(&self, pid: &str, cred: &Value, error: &str) -> bool {
        nw_providers::is_unrecoverable_at(pid, cred, self.now())
            || error.starts_with("LOGIN_EXPIRED")
            || error.to_lowercase() == "login expired"
            || error == NOT_CONFIGURED_CLAUDE
            || error == NOT_CONFIGURED_CODEX
    }

    // ---------------------------------------------------------- latches

    /// core.py:3884-3936 `_vault_store_cred`: two tries 0.25 s apart; a
    /// refusal stops at once; the reason (and cred) is latched on failure.
    pub fn vault_store_cred(&self, aid: &str, cred: &Value) -> bool {
        let Some(v) = &self.vault else {
            return false;
        };
        if aid.is_empty() {
            return false;
        }
        let mut ok = false;
        let mut reason = AI_UNSAVED_DEFAULT.to_string();
        for attempt in 0..2 {
            if attempt > 0 {
                self.fx.sleep(0.25);
            }
            match v.update_cred(aid, cred.clone(), None) {
                Ok(b) => ok = b,
                Err(r) => {
                    ok = false;
                    reason = r.reason().to_string();
                    break;
                }
            }
            if ok {
                break;
            }
        }
        let mut st = self.st.lock();
        if ok {
            st.unsaved.remove(aid);
            st.pending.remove(aid);
        } else {
            st.unsaved.insert(aid.into(), reason);
            st.pending.insert(aid.into(), cred.clone());
        }
        ok
    }

    /// Test/diagnostic view of the unsaved latch (reason only).
    pub fn unsaved_reason(&self, aid: &str) -> Option<String> {
        self.st.lock().unsaved.get(aid).cloned()
    }

    // ---------------------------------------------------------- CLI sync

    /// core.py:3969-4007 `_cli_file_is_mine`.
    fn cli_file_is_mine(&self, acct: &Value, pid: &str, cli: &Value, path: &str) -> bool {
        let Some(v) = &self.vault else {
            return false;
        };
        let fp = v.cred_fingerprint(pid, cli, Some(path));
        let my_id = acct.get("id");
        let others: Vec<Value> = self
            .accounts()
            .into_iter()
            .filter(|a| a.get("id") != my_id && sget(a, "provider") == pid)
            .collect();
        let stamped = |a: &Value| -> Vec<String> {
            let mut out: Vec<String> = a
                .get("fps")
                .and_then(Value::as_array)
                .map(|f| {
                    f.iter()
                        .filter_map(Value::as_str)
                        .map(String::from)
                        .collect()
                })
                .unwrap_or_default();
            if let Some(Value::String(f)) = a.get("cred_fp") {
                out.push(f.clone());
            }
            out.retain(|f| v.is_durable_fingerprint(f));
            out
        };
        if let Some(fp) = fp.filter(|f| v.is_durable_fingerprint(f)) {
            let mine = stamped(acct);
            if !mine.is_empty() {
                return mine.contains(&fp);
            }
            if others.iter().any(|o| stamped(o).contains(&fp)) {
                return false;
            }
        }
        !others
            .iter()
            .any(|o| normcase(sget(o, "cred_path")) == normcase(path))
    }

    /// core.py:4010-4048 `_adopt_cli_cred`: take the CLI file's login when it
    /// is newer than the vault copy and provably this account's. Local only.
    pub fn adopt_cli_cred(&self, acct: Value) -> Value {
        let pid = sget(&acct, "provider").to_string();
        let path = sget(&acct, "cred_path").to_string();
        let Some(sub) = cli_login_key(&pid) else {
            return acct;
        };
        let Some(v) = self.vault.clone() else {
            return acct;
        };
        if path.is_empty() {
            return acct;
        }
        let Some(cli) = self.fx.read_json(&path) else {
            return acct;
        };
        if !matches!(cli.get(sub), Some(Value::Object(_))) {
            return acct;
        }
        let now = self.now();
        if nw_providers::is_unrecoverable_at(&pid, &cli, now) {
            return acct;
        }
        let null = Value::Null;
        let theirs = nw_providers::cred_expiry(&pid, &cli);
        let ours = nw_providers::cred_expiry(&pid, acct.get("cred").unwrap_or(&null));
        match (theirs, ours) {
            (None, _) => return acct,
            (Some(t), Some(o)) if t <= o => return acct,
            _ => {}
        }
        if !self.cli_file_is_mine(&acct, &pid, &cli, &path) {
            return acct;
        }
        let id = sget(&acct, "id").to_string();
        let cands = v.cred_fingerprint_candidates(&pid, &cli, Some(&path));
        if !matches!(v.update_cred(&id, cli.clone(), Some(&cands)), Ok(true)) {
            return acct;
        }
        {
            let mut st = self.st.lock();
            st.unsaved.remove(&id);
            st.pending.remove(&id);
        }
        let mut out = acct;
        if let Some(m) = out.as_object_mut() {
            m.insert("cred".into(), cli);
        }
        out
    }

    /// core.py:4051-4077 `_cli_write_back`: replace only the login subtree,
    /// only while the file still holds the exact refresh token just spent.
    pub fn cli_write_back(&self, acct: &Value, old: &Value, new: &Value) -> bool {
        let pid = sget(acct, "provider");
        let path = sget(acct, "cred_path");
        let Some(sub) = cli_login_key(pid) else {
            return false;
        };
        if path.is_empty() {
            return false;
        }
        let Some(new_sub) = new.get(sub).filter(|v| v.is_object()) else {
            return false;
        };
        let Some(spent) = cli_refresh_token(pid, old).filter(|s| truthy(Some(s))) else {
            return false;
        };
        let Some(mut cli) = self.fx.read_json(path).filter(Value::is_object) else {
            return false;
        };
        if cli_refresh_token(pid, &cli) != Some(spent) {
            return false;
        }
        if let Some(m) = cli.as_object_mut() {
            m.insert(sub.into(), new_sub.clone());
        }
        self.fx.write_json_atomic(path, &cli)
    }

    // ---------------------------------------------------------- subscription

    /// core.py:4114-4146 `_account_subscription`: 6 h cache per account,
    /// reserved before IO; failures keep last known dates flagged `stale`.
    pub fn account_subscription(&self, acct: &Value, cred: &Value) -> Value {
        let pid = sget(acct, "provider").to_string();
        let key = (pid.clone(), sget(acct, "id").to_string());
        let now = self.now();
        let previous = {
            let mut st = self.st.lock();
            if let Some(c) = st.subs.get(&key)
                && (0.0..6.0 * 3600.0).contains(&(now - c.attempted_at))
            {
                let mut r = c.result.clone();
                for f in SUB_FLAGS {
                    r.remove(f);
                }
                return Value::Object(r);
            }
            let previous = st.subs.get(&key).map(|c| c.result.clone());
            let seed = previous.clone().unwrap_or_else(|| {
                json!({"status": "unknown", "event": null, "at": null,
                       "source": "not checked", "checked_at": null})
                .as_object()
                .cloned()
                .unwrap_or_default()
            });
            st.subs.insert(
                key.clone(),
                SubEntry {
                    attempted_at: now,
                    result: seed,
                },
            );
            previous
        };
        let mut result: Dict = nw_providers::fetch_subscription_at(&pid, cred, &*self.http, now);
        let flags: Map<String, Value> = SUB_FLAGS
            .iter()
            .filter(|k| truthy(result.get(**k)))
            .map(|k| {
                (
                    (*k).to_string(),
                    result.get(*k).cloned().unwrap_or(Value::Null),
                )
            })
            .collect();
        let known = |m: &Map<String, Value>| {
            m.get("status").and_then(Value::as_str) == Some("known") || truthy(m.get("day"))
        };
        if known(&result) {
            result.insert("checked_at".into(), json!(now));
        } else if let Some(prev) = previous.filter(known) {
            let mut r = prev;
            for f in SUB_FLAGS {
                r.remove(f);
            }
            r.extend(flags);
            r.insert("stale".into(), Value::Bool(true));
            result = r;
        } else {
            result.insert(
                "checked_at".into(),
                if flags.is_empty() {
                    json!(now)
                } else {
                    Value::Null
                },
            );
        }
        self.st.lock().subs.insert(
            key,
            SubEntry {
                attempted_at: now,
                result: result.clone(),
            },
        );
        Value::Object(result)
    }

    // ---------------------------------------------------------- one account

    /// core.py:4204-4342 `ai_account_poll`. Never fails.
    pub fn account_poll(&self, acct: &Value, lead: f64) -> Value {
        let null = Value::Null;
        let pid = sget(acct, "provider").to_string();
        if !self.vault_ready() {
            let cred = acct.get("cred").unwrap_or(&null);
            return self.acct_row(acct, cred, "error", None, Some("vault unavailable"), false);
        }
        let mut acct = self.adopt_cli_cred(acct.clone());
        let mut cred = acct.get("cred").cloned().unwrap_or(Value::Null);
        let id = sget(&acct, "id").to_string();
        let pending = self.st.lock().pending.get(&id).cloned();
        if let Some(p) = pending
            && self.vault_store_cred(&id, &p)
        {
            self.cli_write_back(&acct, &cred, &p);
            if let Some(m) = acct.as_object_mut() {
                m.insert("cred".into(), p.clone());
            }
            cred = p;
        }
        let unsaved = self.st.lock().unsaved.get(&id).cloned();
        if let Some(why) = unsaved {
            return self.acct_row(&acct, &cred, "error", None, Some(&why), false);
        }
        if !self.provider_is_live(&pid) {
            let mut row = self.acct_row(
                &acct,
                &cred,
                "planned",
                None,
                Some(nw_providers::NOT_SUPPORTED),
                false,
            );
            if SUB_ONLY.contains(&pid.as_str()) {
                let sub = self.account_subscription(&acct, &cred);
                if let Some(m) = row.as_object_mut() {
                    m.insert("subscription".into(), sub.clone());
                    for f in SUB_FLAGS {
                        if truthy(sub.get(f)) {
                            m.insert(f.into(), sub[f].clone());
                        }
                    }
                }
                if truthy(sub.get("geo_blocked")) {
                    self.trip(&format!("{pid} geo-block"));
                }
            }
            return row;
        }
        let now = self.now();
        if nw_providers::is_unrecoverable_at(&pid, &cred, now) {
            let e = format!("LOGIN_EXPIRED:{pid}");
            return self.acct_row(&acct, &cred, "error", None, Some(&e), true);
        }
        let exp = nw_providers::cred_expiry(&pid, &cred);
        if exp.is_none_or(|e| e - lead <= now) {
            let (new, why) = nw_providers::refresh_cred_at(&pid, &cred, &*self.http, now);
            if let Some(new) = new.filter(|n| truthy(Some(n))) {
                if !self.vault_store_cred(&id, &new) {
                    let why = self
                        .st
                        .lock()
                        .unsaved
                        .get(&id)
                        .cloned()
                        .unwrap_or_else(|| AI_UNSAVED_DEFAULT.into());
                    return self.acct_row(&acct, &cred, "error", None, Some(&why), false);
                }
                self.cli_write_back(&acct, &cred, &new);
                cred = new;
            } else if why.as_deref() == Some("geo_blocked") {
                self.trip(&format!("{} geo-block", geo_vendor(&pid)));
                let mut row = self.acct_row(&acct, &cred, "error", None, why.as_deref(), false);
                if let Some(m) = row.as_object_mut() {
                    m.insert("geo_blocked".into(), Value::Bool(true));
                }
                return row;
            } else if let Some(err) = why.filter(|w| !w.is_empty()) {
                let still_valid = exp.is_some_and(|e| e > now);
                let unsafe_ = err == "offline"
                    || err == TOKEN_429
                    || err == "refresh failed (403)"
                    || err == "refresh failed (451)"
                    || err.to_lowercase().contains("blocked")
                    || self.needs_login(&pid, &cred, &err);
                if !still_valid && (exp.is_some() || unsafe_) {
                    let nl = self.needs_login(&pid, &cred, &err);
                    let mut row = self.acct_row(&acct, &cred, "error", None, Some(&err), nl);
                    if let Some(m) = row.as_object_mut() {
                        if err == TOKEN_429 {
                            m.insert("rate_limited".into(), Value::Bool(true));
                        } else if err == "offline" {
                            m.insert("offline".into(), Value::Bool(true));
                        }
                    }
                    return row;
                }
            }
        }
        let usage = nw_providers::fetch_usage_at(&pid, &cred, &*self.http, now);
        if let Some(ferr) = usage.get("error").filter(|v| truthy(Some(v))) {
            let ferr = match ferr {
                Value::String(s) => s.clone(),
                v => v.to_string(),
            };
            let nl = self.needs_login(&pid, &cred, &ferr);
            let mut row = self.acct_row(&acct, &cred, "error", None, Some(&ferr), nl);
            if let Some(m) = row.as_object_mut() {
                for f in FETCH_FLAGS {
                    if truthy(usage.get(f)) {
                        m.insert(f.into(), usage[f].clone());
                    }
                }
            }
            if truthy(usage.get("geo_blocked")) {
                self.trip(&format!("{} geo-block", geo_vendor(&pid)));
            }
            return row;
        }
        let usage = Value::Object(usage);
        let mut row = self.acct_row(&acct, &cred, "ok", Some(&usage), None, false);
        let sub = self.account_subscription(&acct, &cred);
        if truthy(sub.get("geo_blocked")) {
            self.trip(&format!("{pid} geo-block"));
        }
        if let Some(m) = row.as_object_mut() {
            m.insert("subscription".into(), sub);
        }
        row
    }

    // ---------------------------------------------------------- outcomes

    /// core.py:4424-4465 `_ai_record_outcome` (policy part in nw-policy).
    pub fn record_outcome(&self, key: &str, pid: &str, result: &Value) {
        if self.policy.record_outcome(key, pid, result) == Outcome::Success {
            let mut st = self.st.lock();
            st.dead_fp.remove(key);
            if has_reading(result) {
                st.last_good.insert(key.into(), result.clone());
            }
        }
    }

    /// core.py:4505-4511 `_ai_hold_placeholder`.
    fn hold_placeholder(&self, key: &str, pid: &str) -> Value {
        let kind = self.policy.hold_kind(key, pid);
        let mut out = json!({"err": kind.text()});
        if kind == HoldKind::RateLimited {
            out["rate_limited"] = Value::Bool(true);
        }
        out
    }

    /// core.py:4514-4517 `_ai_hold_secs`.
    pub fn hold_secs(&self, key: &str, pid: &str) -> f64 {
        self.policy.hold_secs(key, pid, Some(self.now()))
    }

    /// core.py:4520-4537 `_ai_shown`.
    pub fn shown(&self, key: &str, result: &Value, left: f64) -> Value {
        let mut out = result.clone();
        let good = self.st.lock().last_good.get(key).cloned();
        if let Some(m) = out.as_object_mut() {
            if let Some(Value::Object(g)) = good.as_ref()
                && !err_text(result).is_empty()
            {
                for (k, v) in g {
                    if m.get(k).is_none_or(Value::is_null) {
                        m.insert(k.clone(), v.clone());
                    }
                }
                m.insert("stale".into(), Value::Bool(true));
            }
            if left > 0.0 {
                m.insert("held".into(), json!(ceil_secs(left)));
            }
        }
        out
    }

    /// core.py:4540-4550 `_ai_held`.
    pub fn held(&self, key: &str, left: f64, placeholder: &Value) -> Value {
        let result = if err_text(placeholder) == AI_WAITING {
            self.st
                .lock()
                .last_rows
                .get(key)
                .filter(|r| truthy(Some(r)))
                .cloned()
                .unwrap_or_else(|| placeholder.clone())
        } else {
            placeholder.clone()
        };
        let mut row = self.shown(key, &result, 0.0);
        if let Some(m) = row.as_object_mut() {
            m.insert("held".into(), json!(ceil_secs(left)));
        }
        row
    }

    /// Seed `_AI_LAST_ROWS` / `_AI_LAST_GOOD` (tests, sidecar refresh).
    pub fn set_last_row(&self, key: &str, row: Value) {
        self.st.lock().last_rows.insert(key.into(), row);
    }
    pub fn set_last_good(&self, key: &str, row: Value) {
        self.st.lock().last_good.insert(key.into(), row);
    }
    pub fn last_row(&self, key: &str) -> Option<Value> {
        self.st.lock().last_rows.get(key).cloned()
    }

    /// core.py:4553-4581 `_ai_note_dead`.
    pub fn note_dead(&self, key: &str, cred: Option<&Value>) {
        if !self.policy.login_dead(key) {
            self.st.lock().dead_fp.remove(key);
            return;
        }
        let pid = key.split(':').next().unwrap_or("");
        let cred = cred.filter(|c| truthy(Some(c)));
        let exp = cred.and_then(|c| nw_providers::cred_expiry(pid, c));
        if exp.is_some_and(|e| e > self.now()) {
            self.policy.clear(key);
            self.st.lock().dead_fp.remove(key);
            return;
        }
        let fp = cred.map(cred_digest).unwrap_or_default();
        let lift = {
            let mut st = self.st.lock();
            let seen = st.dead_fp.entry(key.into()).or_insert_with(|| fp.clone());
            !fp.is_empty() && !seen.is_empty() && fp != *seen
        };
        if lift {
            self.policy.clear(key);
            self.st.lock().dead_fp.remove(key);
        }
    }

    /// core.py:4584-4604 `ai_lift_relogged`.
    pub fn lift_relogged(&self) {
        let dead: Vec<String> = self
            .policy
            .snapshot()
            .keys
            .into_iter()
            .filter(|(_, v)| v.kind == "login_dead")
            .map(|(k, _)| k)
            .collect();
        if dead.is_empty() || self.vault.is_none() {
            return;
        }
        for a in self.accounts() {
            let key = nw_policy::key(sget(&a, "provider"), Some(sget(&a, "id")));
            if dead.contains(&key) {
                let a = self.adopt_cli_cred(a);
                self.note_dead(&key, a.get("cred"));
            }
        }
    }

    // ---------------------------------------------------------- active keys

    /// core.py:4607-4611 `_ai_set_active`.
    fn set_active(&self, keys: Vec<String>) {
        let mut keys = keys;
        keys.sort();
        keys.dedup();
        self.policy.forget_except(keys.iter());
        self.st.lock().active_keys = Some(keys);
    }

    /// core.py:4614-4618 `_ai_vault_keys`.
    fn vault_keys(&self, accts: &[Value]) -> Vec<String> {
        accts
            .iter()
            .filter(|a| {
                let p = sget(a, "provider");
                self.provider_is_live(p) || SUB_ONLY.contains(&p)
            })
            .map(|a| nw_policy::key(sget(a, "provider"), a.get("id").and_then(Value::as_str)))
            .collect()
    }

    /// core.py:4621-4641 `ai_active_keys`; an unreadable vault answers with
    /// what the last tick polled (`None` before the first tick).
    pub fn active_keys(&self) -> Option<Vec<String>> {
        if self.vault_unreadable() {
            return self.st.lock().active_keys.clone();
        }
        let accts = self.accounts();
        if !accts.is_empty() {
            let mut k = self.vault_keys(&accts);
            k.sort();
            k.dedup();
            return Some(k);
        }
        Some(vec![
            nw_policy::key("claude", None),
            nw_policy::key("codex", None),
        ])
    }

    // ---------------------------------------------------------- polls

    /// core.py:4644-4711 `ai_poll_accounts_due` -> (rows, requested).
    pub fn poll_accounts_due(&self, manual: bool, lead: f64) -> (Vec<Value>, bool) {
        if !self.vault_ready() {
            return (Vec::new(), false);
        }
        let accts = self.accounts();
        self.set_active(self.vault_keys(&accts));
        let mut rows = Vec::new();
        let mut requested = 0u32;
        let null = Value::Null;
        for a in accts {
            let pid = sget(&a, "provider").to_string();
            if !self.provider_is_live(&pid) && !SUB_ONLY.contains(&pid.as_str()) {
                rows.push(self.account_poll(&a, lead));
                continue;
            }
            let key = nw_policy::key(&pid, a.get("id").and_then(Value::as_str));
            if self.egress_closed() {
                rows.push(self.closed_row(&a, &key));
                continue;
            }
            let a = self.adopt_cli_cred(a);
            self.note_dead(&key, a.get("cred"));
            let (claimed, left) = self.policy.claim(&key, &pid, Some(self.now()), manual);
            if !claimed {
                let cred = a.get("cred").unwrap_or(&null);
                let placeholder = if self.policy.login_dead(&key) {
                    let e = format!("LOGIN_EXPIRED:{pid}");
                    self.acct_row(&a, cred, "error", None, Some(&e), true)
                } else if self.hold_secs(&key, &pid) > 0.0 {
                    let t = self.policy.hold_kind(&key, &pid).text();
                    self.acct_row(&a, cred, "error", None, Some(t), false)
                } else {
                    self.acct_row(&a, cred, "wait", None, Some(AI_WAITING), false)
                };
                let mut row = self.held(&key, left, &placeholder);
                if let Some(m) = row.as_object_mut() {
                    m.insert("id".into(), a.get("id").cloned().unwrap_or(Value::Null));
                    m.insert("provider".into(), Value::String(pid.clone()));
                    let label = a
                        .get("label")
                        .filter(|v| truthy(Some(v)))
                        .cloned()
                        .unwrap_or_else(|| Value::String(pid.clone()));
                    m.insert("label".into(), label);
                }
                rows.push(row);
                continue;
            }
            if requested > 0 && self.spacing > 0.0 {
                self.fx.sleep(self.spacing);
            }
            if self.egress_closed() {
                rows.push(self.closed_row(&a, &key));
                continue;
            }
            requested += 1;
            let row = self.account_poll(&a, lead);
            self.record_outcome(&key, &pid, &row);
            let row = self.shown(&key, &row, self.hold_secs(&key, &pid));
            self.st.lock().last_rows.insert(key, row.clone());
            rows.push(row);
        }
        (rows, requested > 0)
    }

    /// Row for an account whose request the closed egress forbids: no
    /// network, but the last good usage stays on screen, flagged stale, so
    /// one blocked tick never drops accounts from the roster.
    fn closed_row(&self, a: &Value, key: &str) -> Value {
        let null = Value::Null;
        let cred = a.get("cred").unwrap_or(&null);
        let ph = self.acct_row(a, cred, "error", None, Some("VPN required"), false);
        let mut row = self.shown(key, &ph, 0.0);
        if let Some(m) = row.as_object_mut() {
            m.insert("stale".into(), Value::Bool(true));
        }
        row
    }

    /// core.py:4714-4750 `ai_poll_legacy` -> (claude, codex, requested).
    pub fn poll_legacy(&self, manual: bool) -> (Value, Value, bool) {
        let pids = ["claude", "codex"];
        self.set_active(pids.iter().map(|p| nw_policy::key(p, None)).collect());
        let mut out: HashMap<&str, Value> = HashMap::new();
        let mut requested = 0u32;
        for pid in pids {
            if self.egress_closed() {
                break;
            }
            let key = nw_policy::key(pid, None);
            let dead_known = self.st.lock().dead_fp.contains_key(&key);
            if dead_known || self.policy.hold_left(&key, Some(self.now())) > 0.0 {
                let cred = self.newest_cli_cred(pid).map(|(_, c)| c);
                self.note_dead(&key, cred.as_ref());
            }
            let (claimed, left) = self.policy.claim(&key, pid, Some(self.now()), manual);
            if !claimed {
                let placeholder = if self.policy.login_dead(&key) {
                    json!({"err": format!("LOGIN_EXPIRED:{pid}")})
                } else if self.hold_secs(&key, pid) > 0.0 {
                    self.hold_placeholder(&key, pid)
                } else {
                    json!({"err": AI_WAITING})
                };
                out.insert(pid, self.held(&key, left, &placeholder));
                continue;
            }
            if requested > 0 && self.spacing > 0.0 {
                self.fx.sleep(self.spacing);
            }
            if self.egress_closed() {
                break;
            }
            requested += 1;
            let result = if pid == "claude" {
                self.fetch_claude_usage()
            } else {
                self.fetch_gpt_usage()
            };
            let result = if truthy(Some(&result)) {
                result
            } else {
                json!({"err": "no result"})
            };
            self.record_outcome(&key, pid, &result);
            let result = self.shown(&key, &result, self.hold_secs(&key, pid));
            self.st.lock().last_rows.insert(key, result.clone());
            out.insert(pid, result);
        }
        (
            out.remove("claude").unwrap_or(Value::Null),
            out.remove("codex").unwrap_or(Value::Null),
            requested > 0,
        )
    }

    /// core.py:4753-4796 `ai_accounts_snapshot`: no network at all.
    pub fn accounts_snapshot(&self) -> Vec<Value> {
        if !self.vault_ready() {
            return Vec::new();
        }
        let now = self.now();
        let null = Value::Null;
        self.accounts()
            .iter()
            .map(|a| {
                let pid = sget(a, "provider");
                let cred = a.get("cred").unwrap_or(&null);
                if !self.provider_is_live(pid) {
                    return self.acct_row(
                        a,
                        cred,
                        "planned",
                        None,
                        Some(nw_providers::NOT_SUPPORTED),
                        false,
                    );
                }
                let dead = nw_providers::is_unrecoverable_at(pid, cred, now)
                    || nw_providers::cred_expiry(pid, cred)
                        .is_some_and(|e| e < now - nw_providers::CRED_MAX_STALE);
                if dead {
                    let e = format!("LOGIN_EXPIRED:{pid}");
                    return self.acct_row(a, cred, "error", None, Some(&e), true);
                }
                self.acct_row(a, cred, "ok", None, None, false)
            })
            .collect()
    }

    // ---------------------------------------------------------- legacy pair

    /// core.py:4830-4846 `_legacy_usage`.
    pub fn legacy_usage(pid: &str, usage: &Value) -> Value {
        const CODEX: [(&str, &str); 7] = [
            ("session_pct", "sess_pct"),
            ("session_reset", "sess_reset_ts"),
            ("week_pct", "week_pct"),
            ("week_reset", "week_reset_ts"),
            ("plan", "plan"),
            ("credits", "credits"),
            ("limit_reached", "limit_reached"),
        ];
        const CLAUDE: [(&str, &str); 7] = [
            ("session_pct", "session_pct"),
            ("session_reset", "session_reset"),
            ("week_pct", "week_pct"),
            ("week_reset", "week_reset"),
            ("model_pct", "model_pct"),
            ("model_reset", "model_reset"),
            ("model_name", "model_name"),
        ];
        let table: &[(&str, &str)] = match pid {
            "codex" => &CODEX,
            "claude" => &CLAUDE,
            _ => &[],
        };
        let mut out = Map::new();
        out.insert("err".into(), Value::Null);
        for (src, dst) in table {
            if let Some(v) = usage.get(*src) {
                out.insert((*dst).into(), v.clone());
            }
        }
        if pid == "claude" && !out.contains_key("plan") {
            out.insert("plan".into(), json!("MAX"));
        }
        Value::Object(out)
    }

    /// core.py:4849-4884 `ai_legacy_pair`.
    pub fn legacy_pair(rows: &[Value]) -> (Value, Value) {
        let mut res = Vec::new();
        for (pid, empty) in [
            ("claude", NOT_CONFIGURED_CLAUDE),
            ("codex", NOT_CONFIGURED_CODEX),
        ] {
            let mine: Vec<&Value> = rows.iter().filter(|r| sget(r, "provider") == pid).collect();
            let pick = mine
                .iter()
                .find(|r| sget(r, "status") == "ok")
                .or(mine.first())
                .copied();
            let Some(pick) = pick else {
                res.push(json!({"err": empty}));
                continue;
            };
            let mut o = if sget(pick, "status") == "ok" && truthy(pick.get("usage")) {
                Self::legacy_usage(pid, &pick["usage"])
            } else {
                let e = pick
                    .get("error")
                    .filter(|v| truthy(Some(v)))
                    .cloned()
                    .unwrap_or_else(|| json!("unknown error"));
                let mut o = json!({"err": e});
                if truthy(pick.get("stale"))
                    && truthy(pick.get("usage"))
                    && let (Some(m), Value::Object(lu)) =
                        (o.as_object_mut(), Self::legacy_usage(pid, &pick["usage"]))
                {
                    for (k, v) in lu {
                        if k != "err" {
                            m.insert(k, v);
                        }
                    }
                }
                o
            };
            if let Some(m) = o.as_object_mut() {
                for f in ["rate_limited", "retry_after", "held", "stale"] {
                    if let Some(v) = pick.get(f) {
                        m.insert(f.into(), v.clone());
                    }
                }
            }
            res.push(o);
        }
        let codex = res.pop().unwrap_or(Value::Null);
        let claude = res.pop().unwrap_or(Value::Null);
        (claude, codex)
    }

    // ---------------------------------------------------------- legacy creds

    /// core.py:3482-3510 `_newest_cli_cred`: `(1, exp)` beats `(0, mtime)`.
    pub fn newest_cli_cred(&self, pid: &str) -> Option<(String, Value)> {
        let mut best: Option<((u8, f64), String, Value)> = None;
        for p in self.cli_cred_paths(pid) {
            let Some(d) = self.fx.read_json(p).filter(|d| truthy(Some(d))) else {
                continue;
            };
            let key = match nw_providers::cred_expiry(pid, &d) {
                Some(e) => (1, e),
                None => (0, self.fx.mtime(p).unwrap_or(0.0)),
            };
            if best.as_ref().is_none_or(|b| key > b.0) {
                best = Some((key, p.clone(), d));
            }
        }
        best.map(|(_, p, d)| (p, d))
    }

    /// core.py:2930-2966 `_pick_cred` -> (path, doc) or why.
    fn pick_cred(
        &self,
        paths: &[String],
        keyfn: impl Fn(&Value) -> Option<f64>,
        expiry_ms: bool,
    ) -> Result<(String, Value), Option<String>> {
        let mut best: Option<(String, Value, f64)> = None;
        let mut stale = 0;
        let now = self.now();
        for p in paths {
            let Some(d) = self.fx.read_json(p).filter(|d| truthy(Some(d))) else {
                continue;
            };
            let Some(exp) = keyfn(&d) else {
                continue;
            };
            if expiry_ms && exp / 1000.0 < now - AI_CRED_MAX_STALE {
                stale += 1;
                continue;
            }
            if best.as_ref().is_none_or(|b| exp > b.2) {
                best = Some((p.clone(), d, exp));
            }
        }
        match best {
            Some((p, d, _)) => Ok((p, d)),
            None => Err((stale > 0).then(|| "credentials stale or unreadable".to_string())),
        }
    }

    fn http_json(
        &self,
        method: &str,
        url: &str,
        headers: &[(&str, String)],
        body: Option<&[u8]>,
    ) -> nw_providers::HttpReply {
        let h: Vec<(String, String)> = headers
            .iter()
            .map(|(k, v)| ((*k).to_string(), v.clone()))
            .collect();
        self.http.request(method, url, &h, body, AI_HTTP_TIMEOUT)
    }

    /// core.py:3031-3083 `_claude_token` -> (token, err). Never refreshes
    /// past an unsaved rotation; transport failure is not an expired login.
    pub fn claude_token(&self, lead: f64) -> (Option<String>, Option<String>) {
        let mut pending = self.st.lock().legacy_pending.get("claude").cloned();
        if let Some((p, d)) = &pending
            && self.fx.write_json_atomic(p, d)
        {
            self.st.lock().legacy_pending.remove("claude");
            pending = None;
        }
        let picked = match &pending {
            Some((p, d)) => Ok((p.clone(), d.clone())),
            None => self.pick_cred(
                &self.claude_paths,
                |d| match d.get("claudeAiOauth") {
                    None => Some(0.0),
                    Some(Value::Object(o)) => Some(num(o.get("expiresAt")).unwrap_or(0.0)),
                    Some(_) => None,
                },
                true,
            ),
        };
        let (path, mut doc) = match picked {
            Ok(x) => x,
            Err(why) => {
                return (
                    None,
                    Some(why.unwrap_or_else(|| NOT_CONFIGURED_CLAUDE.into())),
                );
            }
        };
        let now = self.now();
        let o = doc.get("claudeAiOauth").cloned().unwrap_or(json!({}));
        let scopes_ok = o
            .get("scopes")
            .and_then(Value::as_array)
            .is_some_and(|s| s.iter().any(|x| x.as_str() == Some("user:profile")));
        if !scopes_ok {
            return (None, Some("token lacks user:profile".into()));
        }
        let exp = num(o.get("expiresAt")).unwrap_or(0.0) / 1000.0;
        let access = || {
            o.get("accessToken")
                .and_then(Value::as_str)
                .map(String::from)
        };
        if exp - lead > now {
            return (access(), None);
        }
        if pending.is_some() {
            if exp > now {
                return (access(), None);
            }
            return (None, Some("refreshed credential not saved".into()));
        }
        let body = json!({"grant_type": "refresh_token",
                          "refresh_token": o.get("refreshToken").cloned().unwrap_or(Value::Null),
                          "client_id": nw_providers::CLAUDE_CLIENT})
        .to_string();
        let r = self.http_json(
            "POST",
            nw_providers::CLAUDE_TOKEN,
            &[
                ("Content-Type", "application/json".into()),
                ("Accept", "application/json".into()),
                ("User-Agent", nw_providers::CLAUDE_UA.into()),
            ],
            Some(body.as_bytes()),
        );
        let p = r.json.as_ref().and_then(Value::as_object);
        if r.status == 200
            && let Some(p) = p
            && let Some(at) = p.get("access_token").filter(|v| truthy(Some(v)))
        {
            let mut no = o.as_object().cloned().unwrap_or_default();
            no.insert("accessToken".into(), at.clone());
            if let Some(rt) = p.get("refresh_token").filter(|v| truthy(Some(v))) {
                no.insert("refreshToken".into(), rt.clone());
            }
            if let Some(ei) = num(p.get("expires_in")).filter(|e| *e != 0.0) {
                no.insert(
                    "expiresAt".into(),
                    json!((now * 1000.0 + ei * 1000.0) as i64),
                );
            }
            let tok = at.as_str().map(String::from);
            if let Some(m) = doc.as_object_mut() {
                m.insert("claudeAiOauth".into(), Value::Object(no));
            }
            if !self.fx.write_json_atomic(&path, &doc) {
                self.st
                    .lock()
                    .legacy_pending
                    .insert("claude".into(), (path, doc));
            }
            return (tok, None);
        }
        (None, Some(self.token_refusal(&r, "Anthropic", "claude")))
    }

    /// Shared tail of `_claude_token`/`_codex_token` (core.py:3075-3083).
    fn token_refusal(&self, r: &nw_providers::HttpReply, vendor: &str, pid: &str) -> String {
        if (r.status == 403 || r.status == 451) && nw_geo::geo_blocked_body(r.status, &r.raw) {
            self.trip(&format!("{vendor} geo-block"));
            return "geo_blocked".into();
        }
        if r.status == 0 {
            return format!("offline ({})", r.raw.chars().take(40).collect::<String>());
        }
        let low = r.raw.to_lowercase();
        if (r.status == 400 || r.status == 401)
            && ["expired", "invalid_grant", "revoked"]
                .iter()
                .any(|k| low.contains(k))
        {
            return format!("LOGIN_EXPIRED:{pid}");
        }
        format!("refresh failed ({})", r.status)
    }

    /// core.py:3152-3227 `_codex_token` -> (token, account id, err), the
    /// `_prov` branch (the provider module always exists in Rust).
    pub fn codex_token(&self, lead: f64) -> (Option<String>, String, Option<String>) {
        let mut pending = self.st.lock().legacy_pending.get("codex").cloned();
        if let Some((p, d)) = &pending
            && self.fx.write_json_atomic(p, d)
        {
            self.st.lock().legacy_pending.remove("codex");
            pending = None;
        }
        let picked = match &pending {
            Some((p, d)) => Ok((p.clone(), d.clone())),
            None => self.pick_cred(
                &self.codex_paths,
                |d| Some(nw_providers::cred_expiry("codex", d).unwrap_or(0.0)),
                false,
            ),
        };
        let fail = |why: Option<String>| {
            (
                None,
                String::new(),
                Some(why.unwrap_or_else(|| NOT_CONFIGURED_CODEX.into())),
            )
        };
        let (path, doc) = match picked {
            Ok(x) => x,
            Err(why) => return fail(why),
        };
        let Some(t) = doc.get("tokens").filter(|t| truthy(Some(t))).cloned() else {
            return fail(None);
        };
        let acct = t
            .get("account_id")
            .filter(|v| truthy(Some(v)))
            .and_then(Value::as_str)
            .unwrap_or("")
            .to_string();
        let now = self.now();
        let exp = nw_providers::jwt_exp(t.get("access_token")).unwrap_or(0.0);
        let access = || {
            t.get("access_token")
                .and_then(Value::as_str)
                .map(String::from)
        };
        if exp != 0.0 && exp - lead > now {
            return (access(), acct, None);
        }
        if pending.is_some() {
            if exp != 0.0 && exp > now {
                return (access(), acct, None);
            }
            return (
                None,
                String::new(),
                Some("refreshed credential not saved".into()),
            );
        }
        let (new, why) = nw_providers::refresh_cred_at("codex", &doc, &*self.http, now);
        if let Some(mut new) = new.filter(|n| truthy(Some(n))) {
            if let Some(m) = new.as_object_mut() {
                let ts = time::OffsetDateTime::from_unix_timestamp_nanos((now * 1e9) as i128)
                    .unwrap_or(time::OffsetDateTime::UNIX_EPOCH);
                m.insert("last_refresh".into(), json!(nw_vault::iso_utc(ts)));
            }
            if !self.fx.write_json_atomic(&path, &new) {
                self.st
                    .lock()
                    .legacy_pending
                    .insert("codex".into(), (path, new));
                return (
                    None,
                    String::new(),
                    Some("refreshed credential not saved".into()),
                );
            }
            let tok = new
                .get("tokens")
                .and_then(|t| t.get("access_token"))
                .and_then(Value::as_str)
                .map(String::from);
            return (tok, acct, None);
        }
        if why.as_deref() == Some("geo_blocked") {
            self.trip("OpenAI geo-block");
            return (None, String::new(), why);
        }
        if exp != 0.0 && exp > now {
            return (access(), acct, None);
        }
        let why = if why.as_deref() == Some("login expired") {
            Some("LOGIN_EXPIRED:codex".to_string())
        } else {
            why
        };
        (None, String::new(), why)
    }

    /// core.py:3090-3100 `_token_failure`.
    fn token_failure(err: Option<String>) -> Value {
        let mut out = json!({"err": err});
        let e = err.unwrap_or_default();
        if e == "geo_blocked" {
            out["geo_blocked"] = Value::Bool(true);
        }
        if e.starts_with("offline") {
            out["offline"] = Value::Bool(true);
        }
        if e == TOKEN_429 {
            out["rate_limited"] = Value::Bool(true);
        }
        out
    }

    /// core.py:2996-3002 `_is_html_challenge`.
    fn is_html_challenge(raw: &str) -> bool {
        let head: String = raw.chars().take(2048).collect::<String>().to_lowercase();
        head.trim_start().starts_with('<')
            || head.contains("<html")
            || head.contains("cloudflare")
            || head.contains("cf-chl")
            || head.contains("just a moment")
    }

    /// core.py:3005-3021 `_usage_failure`. Retry-After goes through the one
    /// parser the scheduler uses (nw-policy `parse_retry_after`).
    fn usage_failure(&self, r: &nw_providers::HttpReply) -> Option<Value> {
        match r.status {
            429 => {
                let ra = nw_providers::header(&r.headers, "retry-after").and_then(|v| {
                    nw_policy::parse_retry_after(Some(RetryAfter::Text(v)), self.now())
                });
                Some(
                    json!({"err": "rate limited", "retry": 3600, "rate_limited": true,
                            "retry_after": ra}),
                )
            }
            0 => {
                let mut o = json!({"err": "http 0", "offline": true});
                if r.raw == "geo_blocked" {
                    o["transport_denied"] = Value::Bool(true);
                }
                Some(o)
            }
            403 if Self::is_html_challenge(&r.raw) => {
                Some(json!({"err": "http 403", "blocked_html": true}))
            }
            _ => None,
        }
    }

    /// core.py:3103-3148 `fetch_claude_usage` (legacy single-credential).
    pub fn fetch_claude_usage(&self) -> Value {
        let (tok, err) = self.claude_token(AI_REFRESH_LEAD);
        let Some(tok) = tok.filter(|t| !t.is_empty()) else {
            return Self::token_failure(err);
        };
        let r = self.http_json(
            "GET",
            nw_providers::CLAUDE_USAGE,
            &[
                ("Authorization", format!("Bearer {tok}")),
                ("anthropic-beta", "oauth-2025-04-20".into()),
                ("User-Agent", nw_providers::CLAUDE_UA.into()),
                ("Accept", "application/json".into()),
            ],
            None,
        );
        if nw_geo::geo_blocked_body(r.status, &r.raw) {
            self.trip("Anthropic geo-block");
            return json!({"err": "geo blocked", "geo_blocked": true});
        }
        if let Some(f) = self.usage_failure(&r) {
            return f;
        }
        let Some(p) = r.json.as_ref().filter(|p| truthy(Some(p))) else {
            return json!({"err": format!("http {}", r.status)});
        };
        if r.status != 200 {
            return json!({"err": format!("http {}", r.status)});
        }
        let Some(p) = p.as_object() else {
            return json!({"err": "fetch error (AttributeError)"});
        };
        let empty = Map::new();
        let o = |k: &str| p.get(k).and_then(Value::as_object).unwrap_or(&empty);
        let g = |m: &Map<String, Value>, k: &str| m.get(k).cloned().unwrap_or(Value::Null);
        let (fh, sd) = (o("five_hour"), o("seven_day"));
        let mut out = json!({"err": null,
            "session_pct": g(fh, "utilization"), "session_reset": g(fh, "resets_at"),
            "week_pct": g(sd, "utilization"), "week_reset": g(sd, "resets_at")});
        let mut best: Option<(Value, Value, Value)> = None;
        for lim in p
            .get("limits")
            .and_then(Value::as_array)
            .map(Vec::as_slice)
            .unwrap_or(&[])
        {
            let Some(lim) = lim.as_object() else { continue };
            if lim.get("kind").and_then(Value::as_str) != Some("weekly_scoped") {
                continue;
            }
            let Some(pct) = lim.get("percent").filter(|v| !v.is_null()) else {
                continue;
            };
            let name = lim
                .get("scope")
                .and_then(|s| s.get("model"))
                .and_then(|m| m.get("display_name"))
                .filter(|v| truthy(Some(v)))
                .cloned()
                .unwrap_or(json!("model"));
            let gt = match (&best, pct.as_f64()) {
                (Some(b), Some(x)) => b.1.as_f64().is_some_and(|y| x > y),
                _ => false,
            };
            if best.is_none() || gt || truthy(lim.get("is_active")) {
                best = Some((name, pct.clone(), g(lim, "resets_at")));
            }
        }
        if let Some((n, pc, rs)) = best {
            out["model_name"] = n;
            out["model_pct"] = pc;
            out["model_reset"] = rs;
        }
        if out.get("model_pct").is_none_or(Value::is_null) {
            for (k, nm) in [("seven_day_opus", "Opus"), ("seven_day_sonnet", "Sonnet")] {
                if let Some(Value::Object(v)) = p.get(k)
                    && v.get("utilization").is_some_and(|u| !u.is_null())
                {
                    out["model_name"] = json!(nm);
                    out["model_pct"] = v["utilization"].clone();
                    out["model_reset"] = g(v, "resets_at");
                    break;
                }
            }
        }
        out["plan"] = json!("MAX");
        out
    }

    /// core.py:3230-3264 `fetch_gpt_usage` (legacy single-credential).
    pub fn fetch_gpt_usage(&self) -> Value {
        let (tok, acct, err) = self.codex_token(AI_REFRESH_LEAD);
        let Some(tok) = tok.filter(|t| !t.is_empty()) else {
            return Self::token_failure(err);
        };
        let mut h = vec![
            ("Authorization", format!("Bearer {tok}")),
            ("User-Agent", nw_providers::CODEX_UA.to_string()),
            ("Accept", "application/json".to_string()),
        ];
        if !acct.is_empty() {
            h.push(("chatgpt-account-id", acct));
        }
        let r = self.http_json("GET", nw_providers::CODEX_USAGE, &h, None);
        if nw_geo::geo_blocked_body(r.status, &r.raw) {
            self.trip("OpenAI geo-block");
            return json!({"err": "geo blocked", "geo_blocked": true});
        }
        if let Some(f) = self.usage_failure(&r) {
            return f;
        }
        let Some(p) = r.json.as_ref().filter(|p| truthy(Some(p))) else {
            return json!({"err": format!("http {}", r.status)});
        };
        if r.status != 200 {
            return json!({"err": format!("http {}", r.status)});
        }
        let Some(p) = p.as_object() else {
            return json!({"err": "fetch error (AttributeError)"});
        };
        let empty = Map::new();
        let rl = p
            .get("rate_limit")
            .and_then(Value::as_object)
            .unwrap_or(&empty);
        let cr = p
            .get("credits")
            .and_then(Value::as_object)
            .unwrap_or(&empty);
        let plan = p
            .get("plan_type")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .unwrap_or("plus")
            .to_uppercase();
        let mut out = json!({"err": null, "plan": plan});
        for key in ["primary_window", "secondary_window"] {
            let Some(w) = rl
                .get(key)
                .and_then(Value::as_object)
                .filter(|w| !w.is_empty())
            else {
                continue;
            };
            let secs = w
                .get("limit_window_seconds")
                .filter(|v| truthy(Some(v)))
                .cloned()
                .unwrap_or(json!(0));
            let s = secs.as_f64().unwrap_or(0.0);
            let slot = if s != 0.0 && s <= 86400.0 {
                "sess"
            } else {
                "week"
            };
            out[format!("{slot}_pct")] = w.get("used_percent").cloned().unwrap_or(Value::Null);
            out[format!("{slot}_reset_ts")] = w.get("reset_at").cloned().unwrap_or(Value::Null);
            out[format!("{slot}_window")] = secs;
        }
        out["limit_reached"] = rl.get("limit_reached").cloned().unwrap_or(Value::Null);
        out["credits"] = cr.get("balance").cloned().unwrap_or(Value::Null);
        out
    }

    // ---------------------------------------------------------- keepalive

    /// core.py:3268-3292 `ai_keepalive_once`: geo-gated (cached verdict on
    /// the current egress), latch respected, vault first, else legacy files.
    pub fn keepalive_once(&self, ip: Option<&str>, cc: Option<&str>) {
        let (ok, _, _) = self.geo.verdict(ip, cc, false);
        if !ok || self.geo.latch().0 || self.egress_closed() {
            return;
        }
        if self.vault_keepalive(AI_REFRESH_LEAD) {
            return;
        }
        let _ = self.claude_token(AI_REFRESH_LEAD);
        let _ = self.codex_token(AI_REFRESH_LEAD);
    }

    /// core.py:3295-3350 `_vault_keepalive`. False when there is no vault.
    pub fn vault_keepalive(&self, lead: f64) -> bool {
        if !self.vault_ready() {
            return false;
        }
        let accts = self.accounts();
        if accts.is_empty() {
            return false;
        }
        let now = self.now();
        for a in accts {
            if self.egress_closed() {
                break;
            }
            let pid = sget(&a, "provider").to_string();
            if !self.provider_is_live(&pid) {
                continue;
            }
            let a = self.adopt_cli_cred(a);
            let cred = a.get("cred").cloned().unwrap_or(Value::Null);
            let id = sget(&a, "id").to_string();
            let pending = self.st.lock().pending.get(&id).cloned();
            if let Some(p) = pending {
                if self.vault_store_cred(&id, &p) {
                    self.cli_write_back(&a, &cred, &p);
                }
                continue;
            }
            if nw_providers::is_unrecoverable_at(&pid, &cred, now) {
                continue;
            }
            if nw_providers::cred_expiry(&pid, &cred).is_some_and(|e| e - lead > now) {
                continue;
            }
            let (new, _why) = nw_providers::refresh_cred_at(&pid, &cred, &*self.http, now);
            let Some(new) = new.filter(|n| truthy(Some(n))) else {
                continue;
            };
            if !self.vault_store_cred(&id, &new) {
                continue;
            }
            self.cli_write_back(&a, &cred, &new);
        }
        true
    }

    // ---------------------------------------------------------- migration

    /// core.py:3763-3778 `_import_label`.
    fn import_label(pid: &str, n: usize) -> String {
        let name = nw_providers::provider(pid).map_or(pid, |p| p.name);
        if n == 0 {
            name.to_string()
        } else {
            format!("{name} {}", n + 1)
        }
    }

    /// core.py:3692-3760 `_import_sweep`: CLI paths the vault's own scan
    /// cannot reach; dedupe by the vault fingerprint; tombstones honoured.
    pub fn import_sweep(&self) -> usize {
        let Some(v) = &self.vault else {
            return 0;
        };
        let null = Value::Null;
        let mut known: HashSet<String> = v
            .list_accounts()
            .iter()
            .filter_map(|a| {
                v.cred_fingerprint(a.provider().unwrap_or(""), a.cred().unwrap_or(&null), None)
            })
            .collect();
        let mut added = 0;
        for pid in ["claude", "codex"] {
            for path in self.cli_cred_paths(pid) {
                let Some(cred) = self.fx.read_json(path).filter(|c| truthy(Some(c))) else {
                    continue;
                };
                let Some(fp) = v.cred_fingerprint(pid, &cred, None) else {
                    continue;
                };
                if known.contains(&fp) {
                    continue;
                }
                if v.is_tombstoned(pid, Some(&cred), Some(path)) {
                    continue;
                }
                known.insert(fp);
                if v.add_account(
                    pid,
                    &Self::import_label(pid, added),
                    cred,
                    "import",
                    Some(path),
                )
                .is_ok()
                {
                    added += 1;
                }
            }
        }
        added
    }

    /// core.py:3781-3832 `ai_migrate_once` -> (n, note).
    pub fn migrate_once(&self) -> (usize, String) {
        let Some(v) = self.vault.clone() else {
            return (0, "vault unavailable".into());
        };
        let mut sweep = || self.import_sweep();
        v.migrate_once(&*self.cli, &mut sweep)
    }
}

/// core.py:3952-3958 `_cli_refresh_token`.
fn cli_refresh_token<'a>(pid: &str, cred: &'a Value) -> Option<&'a Value> {
    let sub = cred.get(cli_login_key(pid)?)?;
    if !sub.is_object() {
        return None;
    }
    sub.get(if pid == "claude" {
        "refreshToken"
    } else {
        "refresh_token"
    })
}
