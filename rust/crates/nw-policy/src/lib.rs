//! nw-policy: per-provider polling policy for the AI plan-usage endpoints.
//!
//! Port of `aipolicy.py` (755 lines). Decides when each account key may be
//! asked and how long to stay quiet after a refusal. No network: callers
//! `claim()` before a request and report the outcome with a `record_*` call.
//!
//! Why these numbers (aipolicy.py:12-46): codex polls every 60 s (the Codex
//! TUI does the same); claude every 180 s with a 120 s floor
//! (anthropics/claude-code#30930: 429s at 30/60/120 s); every other provider
//! 300 s, floor 120 s. 429 backoff 300 s (claude, cap 1800) / 120 s (codex,
//! cap 900); a longer server Retry-After wins (clamped to 6 h); 0 or missing
//! never shortens. Holds never shrink and are persisted, so a restart cannot
//! escape one. A 429 or block on any key holds every key of that provider.
//!
//! Every public method takes the one internal lock and never panics; a policy
//! bug falls back to "not due" style answers (aipolicy.py:48-50).

mod pyparse;

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use nw_core::{Clock, Config, SystemClock};
use parking_lot::Mutex;
use serde::Serialize;
use serde_json::{Map, Value};

pub use pyparse::{RETRY_AFTER_MAX, RetryAfter, parse_retry_after, parsedate_ts, py_float};

// ---------------------------------------------------------------- constants (aipolicy.py:65-92)

pub const DEFAULT_INTERVAL_CLAUDE: f64 = 180.0;
pub const DEFAULT_INTERVAL_CODEX: f64 = 60.0;
pub const OTHER_INTERVAL: f64 = 300.0;
pub const FLOOR_CLAUDE: f64 = 120.0;
pub const FLOOR_CODEX: f64 = 60.0;
pub const OTHER_FLOOR: f64 = 120.0;
pub const CEIL: f64 = 3600.0;
pub const MANUAL_MIN: f64 = 30.0;
pub const JITTER: f64 = 0.10;
pub const RL_BASE_CLAUDE: f64 = 300.0;
pub const RL_BASE_CODEX: f64 = 120.0;
pub const OTHER_RL_BASE: f64 = 300.0;
pub const RL_CAP_CLAUDE: f64 = 1800.0;
pub const OTHER_RL_CAP: f64 = 900.0;
/// 403 + HTML/Cloudflare challenge.
pub const BLOCKED_HOLD: f64 = 3600.0;
/// Generic error backoff cap.
pub const ERROR_CAP: f64 = 900.0;
/// Vendor refused the grant; only a re-login fixes it.
pub const LOGIN_DEAD_HOLD: f64 = 3600.0;
/// A claim with no recorded outcome expires after this.
pub const INFLIGHT_TTL: f64 = 120.0;
pub const NEXT_WAKE_FLOOR: f64 = 5.0;
/// The `_v` marker that says "this file is ours".
pub const STATE_VERSION: i64 = 1;
pub const MAX_STATE_BYTES: u64 = 1 << 20;
/// 2**20 is far past every cap.
pub const MAX_EXPONENT: i64 = 20;
pub const ENV_CODEX: &str = "AI_POLL_SECONDS";
pub const ENV_CLAUDE: &str = "AI_POLL_SECONDS_CLAUDE";
pub const ENV_OTHER: &str = "AI_POLL_SECONDS_OTHER";
pub const ENV_RL_FILE: &str = "AI_RL_FILE";
pub const DEFAULT_FILE_NAME: &str = ".ipbar_ai_ratelimit.json";
/// Hold kinds that hold every key of the provider (aipolicy.py:92).
pub const PROVIDER_WIDE_KINDS: [&str; 2] = ["rate_limited", "blocked"];

/// core.py:2709-2711 / 3087 / 4402 — texts the outcome / placeholder logic uses.
pub const NOT_CONFIGURED_CLAUDE: &str = "please run 'claude' and log in";
pub const NOT_CONFIGURED_CODEX: &str = "please run 'codex' and log in";
pub const TOKEN_429: &str = "refresh failed (429)";
pub const AI_WAITING: &str = "waiting for next poll";

// ---------------------------------------------------------------- pure helpers

/// aipolicy.py:104-107 — lower-case id, aliases folded (chatgpt -> codex).
pub fn norm(provider: &str) -> String {
    let name = provider.trim().to_lowercase();
    match name.as_str() {
        "chatgpt" | "openai" => "codex".into(),
        "anthropic" => "claude".into(),
        _ => name,
    }
}

fn floor_of(p: &str) -> f64 {
    match p {
        "claude" => FLOOR_CLAUDE,
        "codex" => FLOOR_CODEX,
        _ => OTHER_FLOOR,
    }
}

/// aipolicy.py:156-175 — seconds between scheduled polls, env override
/// (`.env` then process env, via `Config`) clamped to `[floor, CEIL]`;
/// garbage or non-finite falls back to the default. Read at call time.
pub fn interval_with(provider: &str, cfg: &Config) -> f64 {
    let p = norm(provider);
    let (default, var) = match p.as_str() {
        "claude" => (DEFAULT_INTERVAL_CLAUDE, ENV_CLAUDE),
        "codex" => (DEFAULT_INTERVAL_CODEX, ENV_CODEX),
        _ => (OTHER_INTERVAL, ENV_OTHER),
    };
    let secs = cfg
        .get(var)
        .and_then(|raw| py_float(&raw))
        .filter(|s| s.is_finite())
        .unwrap_or(default);
    secs.max(floor_of(&p)).min(CEIL)
}

/// aipolicy.py:178-188 — shortest gap between two manual refreshes of one
/// key: the provider floor, never below `MANUAL_MIN`.
pub fn manual_floor(provider: &str) -> f64 {
    MANUAL_MIN.max(floor_of(&norm(provider)))
}

/// aipolicy.py:225-231 — `"claude:<id>"`; a missing/blank id -> `legacy`.
pub fn key(provider: &str, account_id: Option<&str>) -> String {
    let ident = account_id
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or("legacy");
    format!("{}:{}", norm(provider), ident)
}

/// aipolicy.py:413-417 — provider, else the prefix of a `provider:id` key.
fn provider_of(name: &str, provider: &str) -> String {
    if !provider.is_empty() {
        return norm(provider);
    }
    norm(name.split(':').next().unwrap_or(""))
}

fn rl_base(p: &str) -> f64 {
    match p {
        "claude" => RL_BASE_CLAUDE,
        "codex" => RL_BASE_CODEX,
        _ => OTHER_RL_BASE,
    }
}

fn rl_cap(p: &str) -> f64 {
    if p == "claude" {
        RL_CAP_CLAUDE
    } else {
        OTHER_RL_CAP
    }
}

/// aipolicy.py:426-427
fn exp2(strikes: i64) -> f64 {
    2f64.powi(strikes.clamp(0, MAX_EXPONENT) as i32)
}

// ---------------------------------------------------------------- state

#[derive(Debug, Clone, PartialEq)]
struct Entry {
    last: f64,
    next_at: f64,
    hold_until: f64,
    strikes: i64,
    inflight_until: f64,
    provider: String,
    kind: String,
}

impl Entry {
    fn new(provider: &str) -> Self {
        Self {
            last: 0.0,
            next_at: 0.0,
            hold_until: 0.0,
            strikes: 0,
            inflight_until: 0.0,
            provider: norm(provider),
            kind: String::new(),
        }
    }

    /// Fields inserted in `sort_keys` order (aipolicy.py:379); the workspace
    /// builds serde_json with `preserve_order`, so insertion order is output order.
    fn to_json(&self) -> Value {
        let mut m = Map::new();
        m.insert("hold_until".into(), self.hold_until.into());
        m.insert("inflight_until".into(), self.inflight_until.into());
        m.insert("kind".into(), self.kind.clone().into());
        m.insert("last".into(), self.last.into());
        m.insert("next_at".into(), self.next_at.into());
        m.insert("provider".into(), self.provider.clone().into());
        m.insert("strikes".into(), self.strikes.into());
        Value::Object(m)
    }
}

/// One key's row in `snapshot()` (aipolicy.py:718-735).
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct SnapshotRow {
    pub last: f64,
    pub next_at: f64,
    pub hold_until: f64,
    pub strikes: i64,
    pub inflight_until: f64,
    pub provider: String,
    pub kind: String,
    pub hold_left: f64,
}

/// JSON-safe copy of the state: timestamps and counters only.
#[derive(Debug, Clone, Default, PartialEq, Serialize)]
pub struct Snapshot {
    pub keys: BTreeMap<String, SnapshotRow>,
    /// provider -> seconds left on a provider hold.
    pub providers: BTreeMap<String, f64>,
}

/// Why a key is held (core.py:4476-4502).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HoldKind {
    RateLimited,
    Blocked,
    Error,
}

impl HoldKind {
    /// `_AI_HOLD_TEXT` (core.py:4501-4502): what a held row says.
    pub fn text(self) -> &'static str {
        match self {
            Self::RateLimited => "rate limited",
            Self::Blocked => "blocked",
            Self::Error => "retrying after error",
        }
    }
}

/// What a refused (not claimed) key shows (core.py:4683-4691, 4732-4736).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum HeldReason {
    /// `LOGIN_EXPIRED:<pid>`, offer sign-in.
    LoginDead,
    /// A real hold: `HoldKind::text()`.
    Hold(HoldKind),
    /// Ordinary interval wait: `AI_WAITING`.
    Waiting,
}

impl HeldReason {
    /// The error text core puts on the held row.
    pub fn text(self, pid: &str) -> String {
        match self {
            Self::LoginDead => format!("LOGIN_EXPIRED:{pid}"),
            Self::Hold(k) => k.text().to_string(),
            Self::Waiting => AI_WAITING.to_string(),
        }
    }
}

/// How `_ai_record_outcome` (core.py:4424-4465) classified one poll result.
#[derive(Debug, Clone, PartialEq)]
pub enum Outcome {
    RateLimited(Option<Value>),
    Blocked,
    Offline,
    LoginDead,
    Success,
    Error,
}

/// Source of uniform `[0, 1)` numbers for the success jitter.
pub type Rng = Box<dyn FnMut() -> f64 + Send>;
/// Receives each one-per-tag warning line (`aipolicy: ...`, never a secret).
pub type WarnSink = Arc<dyn Fn(&str) + Send + Sync>;

struct Inner {
    cfg: Config,
    clock: Arc<dyn Clock>,
    rng: Rng,
    warn_sink: WarnSink,
    state: BTreeMap<String, Entry>,
    /// provider -> hold_until imported or kept from a dropped key.
    provider_holds: BTreeMap<String, f64>,
    loaded: bool,
    path_override: Option<PathBuf>,
    resolved_path: Option<PathBuf>,
    /// Load time of a corrupt file; 0 when the file was sane.
    distrust_since: f64,
    warned: HashSet<&'static str>,
}

/// Thread-safe policy store (one `Mutex`, like the module's RLock).
pub struct Policy {
    inner: Mutex<Inner>,
}

impl std::fmt::Debug for Policy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Policy").finish_non_exhaustive()
    }
}

impl Policy {
    /// Store at `AI_RL_FILE` / `~/.ipbar_ai_ratelimit.json`, system clock,
    /// `fastrand` jitter, warnings to `log::warn!`. Loads lazily.
    pub fn new(cfg: Config) -> Self {
        Self {
            inner: Mutex::new(Inner {
                cfg,
                clock: Arc::new(SystemClock),
                rng: Box::new(fastrand::f64),
                warn_sink: Arc::new(|line: &str| log::warn!("{line}")),
                state: BTreeMap::new(),
                provider_holds: BTreeMap::new(),
                loaded: false,
                path_override: None,
                resolved_path: None,
                distrust_since: 0.0,
                warned: HashSet::new(),
            }),
        }
    }
    /// Use exactly this state file (bypasses AI_RL_FILE, like `reset_for_tests(path)`).
    pub fn with_path(self, path: impl Into<PathBuf>) -> Self {
        self.inner.lock().path_override = Some(path.into());
        self
    }
    pub fn with_clock(self, clock: Arc<dyn Clock>) -> Self {
        self.inner.lock().clock = clock;
        self
    }
    pub fn with_rng(self, rng: Rng) -> Self {
        self.inner.lock().rng = rng;
        self
    }
    pub fn with_warn_sink(self, sink: WarnSink) -> Self {
        self.inner.lock().warn_sink = sink;
        self
    }

    /// Replace the env view (Python reads the env at every call).
    pub fn set_config(&self, cfg: Config) {
        self.inner.lock().cfg = cfg;
    }

    /// aipolicy.py:738-755 `reset_for_tests`: point the store at `path`
    /// (`None` -> AI_RL_FILE/default) and drop memory. The file is untouched,
    /// so the next call reloads what was persisted (a "restart").
    pub fn reset(&self, path: Option<PathBuf>) {
        let mut g = self.inner.lock();
        g.path_override = path;
        g.resolved_path = None;
        g.distrust_since = 0.0;
        g.state.clear();
        g.provider_holds.clear();
        g.warned.clear();
        g.loaded = false;
    }

    /// The state file in use (resolves AI_RL_FILE on first use).
    pub fn path(&self) -> PathBuf {
        let mut g = self.inner.lock();
        g.ensure_loaded();
        g.path()
    }

    /// aipolicy.py:166-175 — scheduled interval for provider.
    pub fn interval(&self, provider: &str) -> f64 {
        interval_with(provider, &self.inner.lock().cfg)
    }

    /// aipolicy.py:477-490 — `(may_request, seconds_left)`, read-only. A hold
    /// beats `manual`. Use `claim()` when about to send.
    pub fn due(&self, key: &str, provider: &str, now: Option<f64>, manual: bool) -> (bool, f64) {
        let mut g = self.inner.lock();
        g.ensure_loaded();
        let now = g.now(now);
        let left = g.blocked_until(key, provider, now, manual) - now;
        if left <= 0.0 {
            (true, 0.0)
        } else {
            (false, left)
        }
    }

    /// aipolicy.py:493-514 — atomic due-check + reservation. A granted claim
    /// marks the key polled now and in flight for `INFLIGHT_TTL`.
    pub fn claim(&self, key: &str, provider: &str, now: Option<f64>, manual: bool) -> (bool, f64) {
        let mut g = self.inner.lock();
        g.ensure_loaded();
        let now = g.now(now);
        let left = g.blocked_until(key, provider, now, manual) - now;
        if left > 0.0 {
            return (false, left);
        }
        let p = provider_of(key, provider);
        let e = g.entry(key, &p);
        e.last = now;
        e.inflight_until = now + INFLIGHT_TTL;
        e.next_at = e.next_at.max(now + INFLIGHT_TTL);
        g.save();
        (true, 0.0)
    }

    /// aipolicy.py:517-524 — seconds left on the longest 429/block hold
    /// across every key of provider.
    pub fn provider_hold_left(&self, provider: &str, now: Option<f64>) -> f64 {
        let mut g = self.inner.lock();
        g.ensure_loaded();
        let now = g.now(now);
        (g.provider_hold_until(provider) - now).max(0.0)
    }

    /// aipolicy.py:527-539 — a good read: clear strikes and hold, schedule
    /// the next poll at `max(floor, interval * (1 ± U(0.1)))`.
    pub fn record_success(&self, key: &str, provider: &str, now: Option<f64>) {
        let mut g = self.inner.lock();
        g.ensure_loaded();
        let now = g.now(now);
        g.success(key, provider, now);
        g.save();
    }

    /// aipolicy.py:542-555 — HTTP 429: hold `max(own backoff, Retry-After)`.
    /// Returns the seconds held.
    pub fn record_rate_limited(
        &self,
        key: &str,
        provider: &str,
        retry_after: Option<RetryAfter<'_>>,
        now: Option<f64>,
    ) -> f64 {
        let mut g = self.inner.lock();
        g.ensure_loaded();
        let now = g.now(now);
        g.rate_limited(key, provider, retry_after, now)
    }

    /// aipolicy.py:558-566 — 403 with an HTML/Cloudflare body: one hour.
    pub fn record_blocked(&self, key: &str, provider: &str, now: Option<f64>) -> f64 {
        let mut g = self.inner.lock();
        g.ensure_loaded();
        let now = g.now(now);
        g.hold(key, provider, BLOCKED_HOLD, now, "blocked", true)
    }

    /// aipolicy.py:569-579 — other vendor failure: `interval * 2**strikes`,
    /// capped at `ERROR_CAP`, per key.
    pub fn record_error(&self, key: &str, provider: &str, now: Option<f64>) -> f64 {
        let mut g = self.inner.lock();
        g.ensure_loaded();
        let now = g.now(now);
        g.error(key, provider, now)
    }

    /// aipolicy.py:582-598 — transport failure: no strike, no hold; next try
    /// one interval from now. An existing hold stays.
    pub fn record_offline(&self, key: &str, provider: &str, now: Option<f64>) {
        let mut g = self.inner.lock();
        g.ensure_loaded();
        let now = g.now(now);
        g.offline(key, provider, now);
        g.save();
    }

    /// aipolicy.py:601-614 — vendor refused the login: hold this key only for
    /// an hour, no strike; lifted by `clear(key)`.
    pub fn record_login_dead(&self, key: &str, provider: &str, now: Option<f64>) -> f64 {
        let mut g = self.inner.lock();
        g.ensure_loaded();
        let now = g.now(now);
        g.hold(key, provider, LOGIN_DEAD_HOLD, now, "login_dead", false)
    }

    /// aipolicy.py:617-633 — lift a `login_dead` hold only (a fresh login
    /// never ends a 429). True if lifted.
    pub fn clear(&self, key: &str) -> bool {
        let mut g = self.inner.lock();
        g.ensure_loaded();
        let lifted = g.clear(key);
        if lifted {
            g.save();
        }
        lifted
    }

    /// aipolicy.py:636-653 — import a provider hold (an older build's
    /// `retry_until`). Never shortens; clamped to 6 h. Returns seconds left.
    pub fn seed_hold(&self, provider: &str, until_ts: f64, now: Option<f64>) -> f64 {
        let mut g = self.inner.lock();
        g.ensure_loaded();
        let now = g.now(now);
        let name = norm(provider);
        if !name.is_empty() && until_ts.is_finite() && until_ts > now {
            let until = until_ts.min(now + RETRY_AFTER_MAX);
            if until > g.provider_holds.get(&name).copied().unwrap_or(0.0) {
                g.provider_holds.insert(name.clone(), until);
                g.save();
            }
        }
        (g.provider_hold_until(&name) - now).max(0.0)
    }

    /// aipolicy.py:656-682 — drop every key not in `active`; a live 429/block
    /// on a dropped key is kept as a provider hold. Returns how many dropped.
    pub fn forget_except<I, S>(&self, active: I) -> usize
    where
        I: IntoIterator<Item = S>,
        S: AsRef<str>,
    {
        let active: HashSet<String> = active.into_iter().map(|s| s.as_ref().to_string()).collect();
        let mut g = self.inner.lock();
        g.ensure_loaded();
        let now = g.clock.now();
        let stale: Vec<String> = g
            .state
            .keys()
            .filter(|k| !active.contains(*k))
            .cloned()
            .collect();
        for name in &stale {
            if let Some(e) = g.state.remove(name)
                && PROVIDER_WIDE_KINDS.contains(&e.kind.as_str())
                && e.hold_until > now
            {
                let cur = g.provider_holds.get(&e.provider).copied().unwrap_or(0.0);
                g.provider_holds.insert(e.provider, cur.max(e.hold_until));
            }
        }
        if !stale.is_empty() {
            g.save();
        }
        stale.len()
    }

    /// aipolicy.py:685-695 — seconds left on key's own hold.
    pub fn hold_left(&self, key: &str, now: Option<f64>) -> f64 {
        let mut g = self.inner.lock();
        g.ensure_loaded();
        let now = g.now(now);
        g.state
            .get(key)
            .map_or(0.0, |e| (e.hold_until - now).max(0.0))
    }

    /// aipolicy.py:698-715 with `keys=None` — seconds until the earliest
    /// stored key is due, holds included, floor 5; no keys -> 0.
    pub fn next_wake(&self, now: Option<f64>) -> f64 {
        let mut g = self.inner.lock();
        g.ensure_loaded();
        let names: Vec<String> = g.state.keys().cloned().collect();
        g.next_wake(&names, now)
    }

    /// aipolicy.py:698-715 with `keys=` — limited to the pollable keys;
    /// unknown ones count as due; an empty list -> 0.
    pub fn next_wake_keys<S: AsRef<str>>(&self, now: Option<f64>, keys: &[S]) -> f64 {
        let names: Vec<String> = keys.iter().map(|k| k.as_ref().to_string()).collect();
        let mut g = self.inner.lock();
        g.ensure_loaded();
        g.next_wake(&names, now)
    }

    /// aipolicy.py:718-735
    pub fn snapshot(&self) -> Snapshot {
        let mut g = self.inner.lock();
        g.ensure_loaded();
        g.snapshot()
    }

    /// core.py:4468-4473 `_ai_login_dead`: held because the login is dead.
    pub fn login_dead(&self, key: &str) -> bool {
        let mut g = self.inner.lock();
        g.ensure_loaded();
        g.state.get(key).is_some_and(|e| e.kind == "login_dead")
    }

    /// core.py:4476-4497 `_ai_hold_kind`: a provider-wide 429/block outranks
    /// the key's own error hold. `pid` is compared verbatim, like core.
    pub fn hold_kind(&self, key: &str, pid: &str) -> HoldKind {
        let snap = self.snapshot();
        if let Some(own) = snap.keys.get(key)
            && own.hold_left > 0.0
        {
            match own.kind.as_str() {
                "rate_limited" => return HoldKind::RateLimited,
                "blocked" => return HoldKind::Blocked,
                _ => {}
            }
        }
        let wide: HashSet<&str> = snap
            .keys
            .values()
            .filter(|v| v.provider == pid && v.hold_left > 0.0)
            .map(|v| v.kind.as_str())
            .collect();
        if wide.contains("blocked") {
            return HoldKind::Blocked;
        }
        if wide.contains("rate_limited") || snap.providers.get(pid).is_some_and(|l| *l > 0.0) {
            return HoldKind::RateLimited;
        }
        HoldKind::Error
    }

    /// core.py:4514-4517 `_ai_hold_secs`: own hold or the provider's.
    pub fn hold_secs(&self, key: &str, pid: &str, now: Option<f64>) -> f64 {
        self.hold_left(key, now)
            .max(self.provider_hold_left(pid, now))
    }

    /// core.py:4683-4691 / 4732-4736: what a key refused by `claim()` shows —
    /// dead login first, then a real hold's kind, else the interval wait.
    pub fn held_reason(&self, key: &str, pid: &str) -> HeldReason {
        if self.login_dead(key) {
            HeldReason::LoginDead
        } else if self.hold_secs(key, pid, None) > 0.0 {
            HeldReason::Hold(self.hold_kind(key, pid))
        } else {
            HeldReason::Waiting
        }
    }

    /// core.py:4424-4465 `_ai_record_outcome`: feed one poll result (vault
    /// row `error` or legacy `err`) to the policy. On `Success` the caller
    /// still owns `_AI_DEAD_FP.pop` / `_AI_LAST_GOOD`.
    pub fn record_outcome(&self, key: &str, pid: &str, result: &Value) -> Outcome {
        let outcome = classify_outcome(result);
        match &outcome {
            Outcome::RateLimited(ra) => {
                let ra = ra.as_ref().and_then(RetryAfter::from_json);
                self.record_rate_limited(key, pid, ra, None);
            }
            Outcome::Blocked => {
                self.record_blocked(key, pid, None);
            }
            Outcome::Offline => self.record_offline(key, pid, None),
            Outcome::LoginDead => {
                self.record_login_dead(key, pid, None);
            }
            Outcome::Success => {
                self.clear(key);
                self.record_success(key, pid, None);
            }
            Outcome::Error => {
                self.record_error(key, pid, None);
            }
        }
        outcome
    }
}

// ---------------------------------------------------------------- outcome classifier

/// Python truthiness of a JSON value.
fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

/// Python `str(v or "")` for a JSON value.
// ponytail: containers stringify as JSON, not Python repr; only used for
// prefix/equality checks and 32-char kind labels, so the difference is moot.
fn py_str(v: Option<&Value>) -> String {
    if !truthy(v) {
        return String::new();
    }
    match v {
        Some(Value::String(s)) => s.clone(),
        Some(Value::Bool(_)) => "True".into(),
        Some(other) => other.to_string(),
        None => String::new(),
    }
}

/// core.py:4405-4411 `_ai_err_text`.
fn err_text(result: &Map<String, Value>) -> String {
    let raw = result
        .get("error")
        .filter(|v| truthy(Some(v)))
        .or_else(|| result.get("err"));
    py_str(raw)
}

/// core.py:4438-4460: the order matters (429, block, offline, dead login,
/// success / not configured, anything else). A non-object is an error.
pub fn classify_outcome(result: &Value) -> Outcome {
    let Value::Object(r) = result else {
        return Outcome::Error;
    };
    let err = err_text(r);
    if truthy(r.get("rate_limited")) || err == "rate limited" || err == TOKEN_429 {
        Outcome::RateLimited(r.get("retry_after").cloned())
    } else if truthy(r.get("blocked_html")) || truthy(r.get("geo_blocked")) {
        Outcome::Blocked
    } else if truthy(r.get("offline")) || err.starts_with("offline") || err == "http 0" {
        Outcome::Offline
    } else if truthy(r.get("needs_login"))
        || err.starts_with("LOGIN_EXPIRED")
        || err == "login expired"
    {
        Outcome::LoginDead
    } else if err.is_empty() || err == NOT_CONFIGURED_CLAUDE || err == NOT_CONFIGURED_CODEX {
        Outcome::Success
    } else {
        Outcome::Error
    }
}

// ---------------------------------------------------------------- inner logic

impl Inner {
    /// aipolicy.py:110-114 — injected `now` if finite, else the clock.
    fn now(&self, now: Option<f64>) -> f64 {
        now.filter(|n| n.is_finite())
            .unwrap_or_else(|| self.clock.now())
    }

    /// aipolicy.py:128-137 — one line per tag per store lifetime.
    fn warn_once(&mut self, tag: &'static str, message: &str) {
        if self.warned.insert(tag) {
            (self.warn_sink)(&format!("aipolicy: {message}"));
        }
    }

    fn interval(&self, provider: &str) -> f64 {
        interval_with(provider, &self.cfg)
    }

    // ---- persistence (aipolicy.py:236-399)

    fn default_path(&self) -> PathBuf {
        self.cfg.home().join(DEFAULT_FILE_NAME)
    }

    /// aipolicy.py:254-269 — AI_RL_FILE (expanduser + expandvars) or the
    /// default when unset or pointing at a file this widget did not write.
    fn configured_path(&mut self) -> PathBuf {
        let Some(raw) = self
            .cfg
            .get(ENV_RL_FILE)
            .map(|s| s.trim().to_string())
            .filter(|s| !s.is_empty())
        else {
            return self.default_path();
        };
        let path = PathBuf::from(pyparse::nt_expandvars(&self.expanduser(&raw), |k| {
            self.cfg.env_only(k)
        }));
        if fs::symlink_metadata(&path).is_ok() && !is_our_file(&path) {
            self.warn_once(
                "rl_file",
                "AI_RL_FILE points at a file this widget did not write; using the default state file instead",
            );
            return self.default_path();
        }
        path
    }

    /// `ntpath.expanduser`: `~` / `~\x` -> home, `~user` -> sibling of home.
    fn expanduser(&self, raw: &str) -> String {
        let Some(rest) = raw.strip_prefix('~') else {
            return raw.to_string();
        };
        let cut = rest.find(['/', '\\']).unwrap_or(rest.len());
        let (user, tail) = rest.split_at(cut);
        let home = self.cfg.home();
        let base = if user.is_empty() {
            home
        } else {
            home.parent()
                .map_or(home.clone(), Path::to_path_buf)
                .join(user)
        };
        format!("{}{}", base.display(), tail)
    }

    fn path(&self) -> PathBuf {
        if let Some(p) = &self.path_override {
            return p.clone();
        }
        self.resolved_path
            .clone()
            .unwrap_or_else(|| self.default_path())
    }

    /// aipolicy.py:322-364 — load once. A corrupt file is kept as
    /// `<path>.corrupt` and every untouched key waits one interval.
    fn ensure_loaded(&mut self) {
        if self.loaded {
            return;
        }
        self.loaded = true;
        self.state.clear();
        self.provider_holds.clear();
        self.distrust_since = 0.0;
        let now = self.clock.now();
        if self.path_override.is_none() {
            self.resolved_path = Some(self.configured_path());
        }
        let path = self.path();
        let (doc, mut corrupt) = read_doc(&path);
        if let Some(doc) = doc {
            if let Some(Value::Object(keys)) = doc.get("keys") {
                for (name, raw) in keys {
                    match clean_entry(raw, now) {
                        Some(e) => {
                            self.state.insert(name.clone(), e);
                        }
                        None => corrupt = true, // a damaged entry may have carried a hold
                    }
                }
            }
            if let Some(Value::Object(holds)) = doc.get("providers") {
                let limit = now + RETRY_AFTER_MAX;
                for (name, until) in holds {
                    if let Some(until) = json_finite(Some(until)).filter(|u| *u > now) {
                        self.provider_holds.insert(norm(name), until.min(limit));
                    }
                }
            }
        }
        if corrupt {
            self.distrust_since = now;
            let mut copy = path.clone().into_os_string();
            copy.push(".corrupt");
            let _ = fs::copy(&path, PathBuf::from(copy));
            self.warn_once(
                "corrupt",
                "AI usage policy state was unreadable; kept a .corrupt copy and paused polls for one interval",
            );
        }
    }

    /// aipolicy.py:367-399 — temp file `.ai_rl.*.tmp` in the target's folder,
    /// fsync, replace (3 tries on a sharing violation). Failures warn once.
    fn save(&mut self) {
        let path = self.path();
        let now = self.clock.now();
        let holds: Map<String, Value> = self
            .provider_holds
            .iter()
            .filter(|(_, u)| **u > now)
            .map(|(p, u)| (p.clone(), (*u).into()))
            .collect();
        let keys: Map<String, Value> = self
            .state
            .iter()
            .map(|(k, e)| (k.clone(), e.to_json()))
            .collect();
        let mut doc = Map::new(); // sort_keys order: "_v" < "keys" < "providers" < "version"
        doc.insert("_v".into(), STATE_VERSION.into());
        doc.insert("keys".into(), Value::Object(keys));
        doc.insert("providers".into(), Value::Object(holds));
        doc.insert("version".into(), STATE_VERSION.into());
        if let Err(e) = write_state(&path, &Value::Object(doc)) {
            let msg = format!(
                "could not save AI usage policy state ({}); holds will not survive a restart",
                py_exc_name(&e)
            );
            self.warn_once("save", &msg);
        }
    }

    // ---- entries (aipolicy.py:402-472)

    fn entry(&mut self, name: &str, provider: &str) -> &mut Entry {
        let e = self
            .state
            .entry(name.to_string())
            .or_insert_with(|| Entry::new(provider));
        if !provider.is_empty() {
            e.provider = norm(provider);
        }
        e
    }

    /// aipolicy.py:420-423 — interval with ±10 % jitter, never below floor.
    fn jittered(&mut self, provider: &str) -> f64 {
        let u = -JITTER + 2.0 * JITTER * (self.rng)();
        let secs = self.interval(provider) * (1.0 + u);
        floor_of(&norm(provider)).max(secs)
    }

    /// aipolicy.py:430-441 — extend (never shorten) the hold; returns the
    /// seconds left. Saves.
    fn hold(
        &mut self,
        name: &str,
        provider: &str,
        seconds: f64,
        now: f64,
        kind: &str,
        strike: bool,
    ) -> f64 {
        let e = self.entry(name, provider);
        e.hold_until = e.hold_until.max(now + seconds.max(0.0));
        e.next_at = e.next_at.max(e.hold_until);
        if strike {
            e.strikes = e.strikes.saturating_add(1);
        }
        e.last = now;
        e.kind = kind.to_string();
        e.inflight_until = 0.0;
        let left = (e.hold_until - now).max(0.0);
        self.save();
        left
    }

    fn success(&mut self, key: &str, provider: &str, now: f64) {
        let p = self.entry(key, provider).provider.clone();
        let next = now + self.jittered(&p);
        let e = self.entry(key, provider);
        e.last = now;
        e.strikes = 0;
        e.hold_until = 0.0;
        e.kind = "ok".into();
        e.inflight_until = 0.0;
        e.next_at = next;
    }

    fn rate_limited(
        &mut self,
        key: &str,
        provider: &str,
        retry_after: Option<RetryAfter<'_>>,
        now: f64,
    ) -> f64 {
        let e = self.entry(key, provider);
        let name = e.provider.clone();
        let backoff = (rl_base(&name) * exp2(e.strikes)).min(rl_cap(&name));
        let server = parse_retry_after(retry_after, now).unwrap_or(0.0);
        self.hold(key, &name, backoff.max(server), now, "rate_limited", true)
    }

    fn error(&mut self, key: &str, provider: &str, now: f64) -> f64 {
        let e = self.entry(key, provider);
        let (name, strikes) = (e.provider.clone(), e.strikes);
        let secs = (self.interval(&name) * exp2(strikes)).min(ERROR_CAP);
        self.hold(key, &name, secs, now, "error", true)
    }

    fn offline(&mut self, key: &str, provider: &str, now: f64) {
        let p = self.entry(key, provider).provider.clone();
        let iv = self.interval(&p);
        let e = self.entry(key, provider);
        e.last = now;
        e.inflight_until = 0.0;
        e.next_at = (now + iv).max(e.hold_until);
        if e.hold_until <= now {
            e.kind = "offline".into();
        }
    }

    fn clear(&mut self, key: &str) -> bool {
        match self.state.get_mut(key) {
            Some(e) if e.kind == "login_dead" => {
                e.hold_until = 0.0;
                e.next_at = 0.0;
                e.inflight_until = 0.0;
                e.kind.clear();
                true
            }
            _ => false,
        }
    }

    /// aipolicy.py:444-451
    fn provider_hold_until(&self, provider: &str) -> f64 {
        let p = norm(provider);
        let mut until = self.provider_holds.get(&p).copied().unwrap_or(0.0);
        for e in self.state.values() {
            if e.provider == p && PROVIDER_WIDE_KINDS.contains(&e.kind.as_str()) {
                until = until.max(e.hold_until);
            }
        }
        until
    }

    /// aipolicy.py:454-472 — earliest time `name` may be requested.
    fn blocked_until(&self, name: &str, provider: &str, now: f64, manual: bool) -> f64 {
        let p = provider_of(name, provider);
        let mut until = self.provider_hold_until(&p);
        let entry = self.state.get(name);
        // After a corrupt load nothing on disk can be trusted to say a key is
        // free, so every key not touched since then waits one interval.
        if self.distrust_since != 0.0 && entry.is_none_or(|e| e.last < self.distrust_since) {
            until = until.max(self.distrust_since + self.interval(&p));
        }
        let Some(e) = entry else { return until };
        until = until.max(e.hold_until).max(e.inflight_until);
        if manual {
            if 0.0 < e.last && e.last <= now {
                until = until.max(e.last + manual_floor(&p));
            }
        } else {
            until = until.max(e.next_at);
        }
        until
    }

    fn next_wake(&self, names: &[String], now: Option<f64>) -> f64 {
        if names.is_empty() {
            return 0.0;
        }
        let now = self.now(now);
        let soonest = names
            .iter()
            .map(|n| self.blocked_until(n, "", now, false))
            .fold(f64::INFINITY, f64::min)
            - now;
        soonest.max(NEXT_WAKE_FLOOR)
    }

    fn snapshot(&self) -> Snapshot {
        let now = self.clock.now();
        let keys = self
            .state
            .iter()
            .map(|(name, e)| {
                let row = SnapshotRow {
                    last: e.last,
                    next_at: e.next_at,
                    hold_until: e.hold_until,
                    strikes: e.strikes,
                    inflight_until: e.inflight_until,
                    provider: e.provider.clone(),
                    kind: e.kind.clone(),
                    hold_left: (e.hold_until - now).max(0.0),
                };
                (name.clone(), row)
            })
            .collect();
        let providers = self
            .provider_holds
            .iter()
            .filter(|(_, u)| **u > now)
            .map(|(p, u)| (p.clone(), (u - now).max(0.0)))
            .collect();
        Snapshot { keys, providers }
    }
}

// ---------------------------------------------------------------- file helpers

/// aipolicy.py:117-125 `_finite` over a JSON value (bool -> None, numeric
/// strings parse like `float()`).
fn json_finite(v: Option<&Value>) -> Option<f64> {
    match v? {
        Value::Number(n) => n.as_f64(),
        Value::String(s) => py_float(s),
        _ => None,
    }
    .filter(|f| f.is_finite())
}

/// aipolicy.py:278-296 — a sane entry from untrusted JSON, or None.
fn clean_entry(raw: &Value, now: f64) -> Option<Entry> {
    let Value::Object(r) = raw else { return None };
    let field = |k: &str| json_finite(r.get(k)).filter(|n| *n >= 0.0).unwrap_or(0.0);
    let strikes = json_finite(r.get("strikes"))
        .unwrap_or(0.0)
        .clamp(0.0, 1000.0) as i64;
    // A hold beyond the longest we could ever set means a broken clock or a
    // hand-edited file; bound it so the widget cannot be silenced forever.
    let limit = now + RETRY_AFTER_MAX.max(BLOCKED_HOLD) + CEIL;
    Some(Entry {
        last: field("last"),
        next_at: field("next_at").min(limit),
        hold_until: field("hold_until").min(limit),
        strikes,
        inflight_until: field("inflight_until").min(now + INFLIGHT_TTL),
        provider: norm(&py_str(r.get("provider"))),
        kind: py_str(r.get("kind")).chars().take(32).collect(),
    })
}

/// aipolicy.py:306-319 — `(doc, corrupt)`; a missing file is empty, not corrupt.
fn read_doc(path: &Path) -> (Option<Map<String, Value>>, bool) {
    match fs::metadata(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return (None, false),
        Err(_) => return (None, true),
        Ok(m) if m.len() > MAX_STATE_BYTES => return (None, true),
        Ok(_) => {}
    }
    let doc = match fs::read(path) {
        Err(e) if e.kind() == io::ErrorKind::NotFound => return (None, false),
        Err(_) => return (None, true),
        Ok(bytes) => serde_json::from_slice::<Value>(&bytes),
    };
    match doc {
        Ok(Value::Object(m)) if matches!(m.get("keys"), Some(Value::Object(_))) => (Some(m), false),
        _ => (None, true),
    }
}

/// aipolicy.py:240-251 — regular, not a symlink, <= 1 MiB, a JSON object
/// whose `_v == 1` (Python `==`, so `1.0` and `true` count too).
fn is_our_file(path: &Path) -> bool {
    let Ok(meta) = fs::symlink_metadata(path) else {
        return false;
    };
    if meta.file_type().is_symlink() || !meta.is_file() || meta.len() > MAX_STATE_BYTES {
        return false;
    }
    let Ok(bytes) = fs::read(path) else {
        return false;
    };
    match serde_json::from_slice::<Value>(&bytes) {
        Ok(Value::Object(m)) => match m.get("_v") {
            Some(Value::Number(n)) => n.as_f64() == Some(STATE_VERSION as f64),
            Some(Value::Bool(b)) => *b,
            _ => false,
        },
        _ => false,
    }
}

fn py_exc_name(e: &io::Error) -> &'static str {
    match e.kind() {
        io::ErrorKind::NotFound => "FileNotFoundError",
        io::ErrorKind::PermissionDenied => "PermissionError",
        io::ErrorKind::AlreadyExists => "FileExistsError",
        _ => "OSError",
    }
}

/// `json.dump(doc, fh, sort_keys=True)` bytes: `", "` / `": "` separators and
/// `ensure_ascii` escapes. Key order comes from the caller's insertion order.
struct PyFormatter;

impl serde_json::ser::Formatter for PyFormatter {
    fn begin_array_value<W: ?Sized + Write>(&mut self, w: &mut W, first: bool) -> io::Result<()> {
        if first { Ok(()) } else { w.write_all(b", ") }
    }
    fn begin_object_key<W: ?Sized + Write>(&mut self, w: &mut W, first: bool) -> io::Result<()> {
        if first { Ok(()) } else { w.write_all(b", ") }
    }
    fn begin_object_value<W: ?Sized + Write>(&mut self, w: &mut W) -> io::Result<()> {
        w.write_all(b": ")
    }
    fn write_string_fragment<W: ?Sized + Write>(
        &mut self,
        w: &mut W,
        fragment: &str,
    ) -> io::Result<()> {
        for c in fragment.chars() {
            if c.is_ascii() {
                w.write_all(&[c as u8])?;
            } else {
                let mut buf = [0u16; 2];
                for unit in c.encode_utf16(&mut buf) {
                    write!(w, "\\u{unit:04x}")?;
                }
            }
        }
        Ok(())
    }
}

/// Bytes exactly as `json.dump(doc, fh, sort_keys=True)` would write them.
fn render_state(doc: &Value) -> io::Result<Vec<u8>> {
    let mut bytes = Vec::new();
    let mut ser = serde_json::Serializer::with_formatter(&mut bytes, PyFormatter);
    doc.serialize(&mut ser).map_err(io::Error::other)?;
    Ok(bytes)
}

fn write_state(path: &Path, doc: &Value) -> io::Result<()> {
    let bytes = render_state(doc)?;
    let abs = std::path::absolute(path)?;
    let folder = abs.parent().unwrap_or(Path::new("."));
    let mut tmp = tempfile::Builder::new()
        .prefix(".ai_rl.")
        .suffix(".tmp")
        .tempfile_in(folder)?;
    tmp.write_all(&bytes)?;
    tmp.flush()?;
    tmp.as_file().sync_all()?;
    // Windows: a reader may briefly hold the file.
    for attempt in 0..3u32 {
        match tmp.persist(&abs) {
            Ok(_) => return Ok(()),
            Err(e) if e.error.kind() == io::ErrorKind::PermissionDenied => {
                tmp = e.file;
                std::thread::sleep(std::time::Duration::from_millis(
                    50 * u64::from(attempt + 1),
                ));
            }
            Err(e) => return Err(e.error), // temp removed when e.file drops
        }
    }
    Err(io::Error::new(
        io::ErrorKind::PermissionDenied,
        "state file stayed locked",
    ))
}

#[cfg(test)]
mod tests;
