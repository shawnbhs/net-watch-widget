//! sidecar.py AI half (:320-1210, :1335-1680, :2371-2486): the cache, the
//! scheduler tick, the account verbs, credential discovery and the bridge
//! the login orchestrator (nw-login) drives. Every emit is the exact
//! F2-sidecar.md §4 shape; no credential ever reaches the bus.

use std::path::Path;
use std::sync::Arc;

use nw_bus::{EngineSide, Shared};
use nw_login::orchestrator::{AccountsEvent, LoginHost, VaultError as LoginVaultError};
use serde_json::{Map, Value, json};

use crate::core::{
    AI_REFRESH_LEAD, AI_WAITING, Core, NOT_CONFIGURED_CLAUDE, NOT_CONFIGURED_CODEX, ceil_secs,
    sget, truthy, until,
};
use crate::fx::{Discovery, LoginPort};

/// sidecar.py:459
pub const AI_CRASH_WAIT: f64 = 300.0;
/// sidecar.py:460
pub const AI_WAKE_MAX: f64 = 60.0;
/// sidecar.py:498
pub const AI_VAULT_RETRY: f64 = 60.0;
/// sidecar.py:1116 `_AI_NAMES`.
fn ai_name(pid: &str) -> &str {
    match pid {
        "claude" => "Claude",
        "codex" => "ChatGPT",
        p => p,
    }
}
const DISCOVERY_MISSING: &str = "credential discovery unavailable (aicredsources not importable)";

/// Build an object from ordered `(key, value)` pairs.
pub(crate) fn obj(pairs: Vec<(&str, Value)>) -> Value {
    Value::Object(pairs.into_iter().map(|(k, v)| (k.to_string(), v)).collect())
}

/// Python `str(v)` for a command field (`None` -> "None" is never reached:
/// callers apply `or ""` first via [`field_str`]).
fn py_str(v: &Value) -> String {
    match v {
        Value::String(s) => s.clone(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::Null => "None".into(),
        other => other.to_string(),
    }
}

/// `str(cmd.get(k) or default)`.
pub(crate) fn field_str(cmd: &Value, k: &str, default: &str) -> String {
    match cmd.get(k) {
        Some(v) if truthy(Some(v)) => py_str(v),
        _ => default.to_string(),
    }
}

/// `ai_accounts_emit` (sidecar.py:879-885), usable without the engine.
pub fn accounts_emit(
    core: &Core,
    bus: &EngineSide,
    err: &str,
    note: &str,
    extra: Vec<(&str, Value)>,
) {
    let rows = core.accounts_snapshot();
    let mut pairs = vec![
        ("accounts", Value::Array(rows)),
        ("err", json!(err)),
        ("note", json!(note)),
    ];
    pairs.extend(extra);
    bus.emit("ai_accounts", obj(pairs));
}

/// The sidecar AI state: one per process.
pub struct Ai {
    pub core: Arc<Core>,
    pub bus: EngineSide,
    pub shared: Arc<Shared>,
    /// sidecar.py:322 `AI_CACHE`.
    pub cache_path: String,
    /// `None` = aicredsources not importable.
    pub discovery: Option<Arc<dyn Discovery>>,
    /// `None` = ailogin not importable.
    pub login: Option<Arc<dyn LoginPort>>,
}

impl Ai {
    fn now(&self) -> f64 {
        self.core.fx.now()
    }

    fn emit(&self, kind: &str, pairs: Vec<(&str, Value)>) {
        self.bus.emit(kind, obj(pairs));
    }

    /// `geo_verdict(_state.ip, _state.code, force)`.
    fn geo(&self, force: bool) -> (bool, String, String) {
        let s = self.shared.snap();
        self.shared
            .geo
            .verdict(s.ip.as_deref(), Some(s.code.as_str()), force)
    }

    fn latch(&self) -> Option<String> {
        let (b, r) = self.shared.geo.latch();
        b.then_some(r)
    }

    fn vpn_text(cc: &str, why: &str) -> String {
        if cc == "IR" {
            "VPN required".into()
        } else {
            format!("VPN required ({why})")
        }
    }

    // ---------------------------------------------------------- cache

    fn cache_doc(&self) -> Map<String, Value> {
        match self.core.fx.read_json(&self.cache_path) {
            Some(Value::Object(m)) => m,
            _ => Map::new(),
        }
    }

    fn cache_write(&self, doc: Map<String, Value>) {
        let _ = self
            .core
            .fx
            .write_json_atomic(&self.cache_path, &Value::Object(doc));
    }

    /// sidecar.py:326-334
    pub fn cache_save(&self, payload: &Value) {
        let mut doc = self.cache_doc();
        doc.insert("at".into(), json!(self.now()));
        doc.insert("ai".into(), payload.clone());
        self.cache_write(doc);
    }

    /// sidecar.py:337-353
    pub fn cache_mark(&self) {
        let mut doc = self.cache_doc();
        doc.insert("tried".into(), json!(self.now()));
        doc.remove("retry_until");
        self.cache_write(doc);
    }

    /// sidecar.py:356-363
    fn policy_keys(&self) -> Vec<(String, String)> {
        self.core
            .policy
            .snapshot()
            .keys
            .into_iter()
            .map(|(k, v)| {
                let p = if v.provider.is_empty() {
                    k.split(':').next().unwrap_or("").to_string()
                } else {
                    v.provider
                };
                (k, p)
            })
            .collect()
    }

    /// sidecar.py:366-371
    fn rl_hold(&self, provider: &str) -> f64 {
        self.core
            .policy
            .provider_hold_left(provider, Some(self.now()))
    }

    /// sidecar.py:374-380
    fn key_hold(&self, key: &str, provider: &str) -> f64 {
        self.core
            .policy
            .hold_left(key, Some(self.now()))
            .max(self.rl_hold(provider))
    }

    /// sidecar.py:383-386
    fn cache_hold(&self) -> f64 {
        let mut ps: Vec<String> = self.policy_keys().into_iter().map(|(_, p)| p).collect();
        ps.extend(["claude".to_string(), "codex".to_string()]);
        ps.iter().map(|p| self.rl_hold(p)).fold(0.0, f64::max)
    }

    /// sidecar.py:389-412
    pub fn cache_migrate(&self) {
        let mut doc = self.cache_doc();
        let until_ts = match doc.get("retry_until") {
            Some(Value::Number(n)) => n.as_f64().unwrap_or(0.0),
            Some(Value::String(s)) => s.trim().parse().unwrap_or(0.0),
            _ => 0.0,
        };
        if until_ts > self.now() {
            for pid in ["claude", "codex"] {
                self.core.policy.seed_hold(pid, until_ts, Some(self.now()));
            }
        }
        if doc.remove("retry_until").is_some() {
            self.cache_write(doc);
        }
    }

    /// sidecar.py:415-434 -> (first wait, last request time).
    pub fn cache_due(&self) -> (f64, f64) {
        self.cache_migrate();
        let doc = self.cache_doc();
        let now = self.now();
        let f = |k: &str| doc.get(k).and_then(Value::as_f64).filter(|v| *v != 0.0);
        let last = f("tried").or_else(|| f("at")).unwrap_or(0.0);
        if !self.policy_keys().is_empty() {
            return (self.core.policy.next_wake(Some(now)).max(0.0), last);
        }
        let base = self.core.policy.interval("codex");
        let fresh = if last != 0.0 {
            (base - (now - last)).max(0.0)
        } else {
            0.0
        };
        (fresh.max(self.cache_hold()), last)
    }

    /// sidecar.py:437-456: replay the last good reading, marked stale.
    pub fn cache_emit(&self) {
        let doc = self.cache_doc();
        let Some(Value::Object(payload)) = doc.get("ai").filter(|p| truthy(Some(p))) else {
            return;
        };
        let at = doc.get("at").and_then(Value::as_f64).unwrap_or(0.0);
        let age = ((self.now() - at) as i64).max(0);
        let mut m = Map::new();
        m.insert("stale".into(), Value::Bool(true));
        m.insert("age".into(), json!(age));
        for (k, v) in payload {
            m.insert(k.clone(), v.clone());
        }
        self.bus.emit("ai", Value::Object(m));
    }

    /// sidecar.py:566-571
    fn cached(&self) -> Map<String, Value> {
        match self.cache_doc().remove("ai") {
            Some(Value::Object(m)) => m,
            _ => Map::new(),
        }
    }

    /// sidecar.py:1029-1049
    pub fn cache_relabel(&self, aid: &str, label: &str) {
        let mut doc = self.cache_doc();
        let Some(Value::Array(rows)) = doc.get_mut("ai").and_then(|a| a.get_mut("accounts")) else {
            return;
        };
        let mut hit = false;
        for r in rows.iter_mut() {
            if let Some(m) = r.as_object_mut()
                && m.get("id").and_then(Value::as_str) == Some(aid)
                && m.get("label").and_then(Value::as_str) != Some(label)
            {
                m.insert("label".into(), json!(label));
                hit = true;
            }
        }
        if hit {
            self.cache_write(doc);
        }
    }

    // ---------------------------------------------------------- scheduler

    /// sidecar.py:501-515
    fn active_keys(&self) -> Option<Vec<(String, String)>> {
        self.core.active_keys().map(|ks| {
            ks.into_iter()
                .map(|k| {
                    let p = k.split(':').next().unwrap_or("").to_string();
                    (k, p)
                })
                .collect()
        })
    }

    /// sidecar.py:518-527
    pub fn wake(&self) -> f64 {
        let keys = self.active_keys().unwrap_or_default();
        if keys.is_empty() {
            return AI_WAKE_MAX;
        }
        let names: Vec<&str> = keys.iter().map(|(k, _)| k.as_str()).collect();
        self.core
            .policy
            .next_wake_keys(Some(self.now()), &names)
            .min(AI_WAKE_MAX)
    }

    /// sidecar.py:530-540
    fn any_due(&self, manual: bool) -> bool {
        let keys = self.active_keys().unwrap_or_default();
        if keys.is_empty() {
            return true;
        }
        self.core.lift_relogged();
        keys.iter()
            .any(|(k, p)| self.core.policy.due(k, p, Some(self.now()), manual).0)
    }

    /// sidecar.py:543-547
    fn next_due(&self, manual: bool) -> f64 {
        let keys = self.active_keys().unwrap_or_default();
        let lefts: Vec<f64> = keys
            .iter()
            .map(|(k, p)| self.core.policy.due(k, p, Some(self.now()), manual).1)
            .collect();
        if lefts.is_empty() {
            AI_WAKE_MAX
        } else {
            lefts.into_iter().fold(f64::INFINITY, f64::min)
        }
    }

    /// sidecar.py:550-563
    fn vault_state(&self) -> &'static str {
        if !self.core.vault_ready() {
            "absent"
        } else if self.core.vault_unreadable() {
            "unreadable"
        } else if self.core.accounts().is_empty() {
            "empty"
        } else {
            "accounts"
        }
    }

    /// sidecar.py:574-577
    fn hold_of(&self, row: &Value) -> f64 {
        let pid = sget(row, "provider");
        self.key_hold(
            &nw_policy::key(pid, row.get("id").and_then(Value::as_str)),
            pid,
        )
    }

    /// sidecar.py:580-603
    pub fn settle_rows(&self, rows: Vec<Value>) -> Vec<Value> {
        let cached: Vec<Value> = match self.cached().remove("accounts") {
            Some(Value::Array(a)) => a.into_iter().filter(Value::is_object).collect(),
            _ => Vec::new(),
        };
        rows.into_iter()
            .map(|row| {
                let mut row = row;
                if row.get("error").and_then(Value::as_str) == Some(AI_WAITING)
                    && let Some(c) = cached.iter().rev().find(|c| c.get("id") == row.get("id"))
                {
                    let mut c = c.clone();
                    if let Some(m) = c.as_object_mut() {
                        m.insert(
                            "label".into(),
                            row.get("label").cloned().unwrap_or(Value::Null),
                        );
                    }
                    row = c;
                }
                let hold = self.hold_of(&row);
                if let Some(m) = row.as_object_mut() {
                    if hold > 0.0 {
                        m.insert("held".into(), json!(ceil_secs(hold)));
                    } else {
                        m.remove("held");
                    }
                }
                row
            })
            .collect()
    }

    /// sidecar.py:606-621
    fn holds(&self, rows: &[Value], claude: &Value, codex: &Value) -> Vec<f64> {
        let known: Vec<String> = self.policy_keys().into_iter().map(|(k, _)| k).collect();
        let keys: Vec<(String, String)> = if !rows.is_empty() {
            rows.iter()
                .map(|r| {
                    let p = sget(r, "provider");
                    (
                        nw_policy::key(p, r.get("id").and_then(Value::as_str)),
                        p.to_string(),
                    )
                })
                .collect()
        } else {
            [("claude", claude), ("codex", codex)]
                .into_iter()
                .filter(|(_, raw)| {
                    let e = raw.get("err").and_then(Value::as_str);
                    e != Some(NOT_CONFIGURED_CLAUDE) && e != Some(NOT_CONFIGURED_CODEX)
                })
                .map(|(p, _)| (nw_policy::key(p, None), p.to_string()))
                .collect()
        };
        keys.into_iter()
            .filter(|(k, _)| known.contains(k))
            .map(|(_, p)| self.rl_hold(&p))
            .collect()
    }

    /// sidecar.py:737-753 — cached (non-forced) geo verdict.
    fn off_fields(&self) -> Vec<(&'static str, Value)> {
        if let Some(r) = self.latch() {
            let r = if r.is_empty() { "blocked".into() } else { r };
            return vec![("off", json!(true)), ("reason", json!(r))];
        }
        let (ok, cc, why) = self.geo(false);
        if ok {
            vec![("off", json!(false))]
        } else {
            vec![
                ("off", json!(true)),
                ("reason", json!(Self::vpn_text(&cc, &why))),
            ]
        }
    }

    /// sidecar.py:756-768
    fn emit_wait(&self, manual: bool, rows: &[Value]) {
        let gate = self.off_fields();
        if gate.first().is_some_and(|(_, v)| v == &json!(true)) {
            let mut p = vec![("status", Value::Null)];
            p.extend(gate);
            self.emit("ai", p);
            return;
        }
        let keys = self.active_keys().unwrap_or_default();
        let holds: Vec<f64> = keys.iter().map(|(_, p)| self.rl_hold(p)).collect();
        let mut secs = (self.next_due(manual) as i64).max(1);
        let mut reason = None;
        if !holds.is_empty() && holds.iter().all(|h| *h > 0.0) {
            secs = (holds.iter().copied().fold(f64::INFINITY, f64::min) as i64).max(1);
            reason = Some("rate limited");
        }
        let mut p = vec![("status", json!("wait")), ("seconds", json!(secs))];
        if let Some(r) = reason {
            p.push(("reason", json!(r)));
        }
        p.extend(gate);
        if !rows.is_empty() {
            p.push(("accounts", Value::Array(rows.to_vec())));
        }
        self.emit("ai", p);
    }

    /// sidecar.py:771-775
    fn vault_failed(&self, why: &str) -> f64 {
        self.bus.error("ai_accounts", why);
        self.emit(
            "ai",
            vec![
                ("status", json!("wait")),
                ("seconds", json!(AI_VAULT_RETRY as i64)),
                ("reason", json!("error")),
            ],
        );
        AI_VAULT_RETRY
    }

    /// sidecar.py:790-809 `_ai_payload`.
    fn payload(
        &self,
        raw: &Value,
        pct: &[&str],
        reset: &[&str],
        extra: Vec<(&str, Value)>,
    ) -> Value {
        let err = raw.get("err").filter(|v| truthy(Some(v)));
        let es = err.and_then(Value::as_str);
        let mut p = vec![
            ("err", err.cloned().unwrap_or(json!(""))),
            (
                "setup",
                json!(es == Some(NOT_CONFIGURED_CLAUDE) || es == Some(NOT_CONFIGURED_CODEX)),
            ),
            (
                "plan",
                raw.get("plan")
                    .filter(|v| truthy(Some(v)))
                    .cloned()
                    .unwrap_or(json!("")),
            ),
        ];
        p.extend(extra);
        let now = self.now();
        let mut out = obj(p);
        if let Some(m) = out.as_object_mut() {
            for (pk, rk) in pct.iter().zip(reset) {
                m.insert((*pk).into(), raw.get(*pk).cloned().unwrap_or(Value::Null));
                m.insert((*rk).into(), json!(until(raw.get(*rk), now)));
            }
        }
        out
    }

    /// sidecar.py:778-787 `_ai_side`.
    fn side(
        &self,
        raw: &Value,
        cached: Option<&Value>,
        pct: &[&str],
        reset: &[&str],
        extra: Vec<(&str, Value)>,
    ) -> Value {
        if raw.get("err").and_then(Value::as_str) == Some(AI_WAITING)
            && let Some(c) = cached.filter(|c| truthy(Some(c)))
        {
            return c.clone();
        }
        self.payload(raw, pct, reset, extra)
    }

    fn clock12(&self) -> String {
        // Zero-padded like the title (`06:47 am`, nw_uilogic::format).
        let (h, m, _) = self.core.fx.local_hms();
        nw_uilogic::format::clock12(h, m)
    }

    /// sidecar.py:624-734 `ai_tick` -> (wait, last_manual). `None` wait =
    /// until the policy says the next key is due.
    pub fn tick(&self, last_manual: f64, manual: bool) -> (Option<f64>, f64) {
        let now = self.now();
        let mut last_manual = last_manual;
        if manual && now - last_manual < nw_policy::MANUAL_MIN {
            let left = nw_policy::MANUAL_MIN - (now - last_manual);
            self.emit(
                "ai",
                vec![
                    ("status", json!("wait")),
                    ("seconds", json!(ceil_secs(left))),
                ],
            );
            return (None, last_manual);
        }
        if manual {
            last_manual = now;
        }
        if !self.any_due(manual) {
            if manual {
                self.emit_wait(manual, &[]);
            }
            return (None, last_manual);
        }
        if let Some(r) = self.latch() {
            self.emit("ai", vec![("off", json!(true)), ("reason", json!(r))]);
            return (Some(3600.0), last_manual);
        }
        let (ok, cc, why) = self.geo(manual);
        if !ok {
            self.emit(
                "ai",
                vec![
                    ("off", json!(true)),
                    ("reason", json!(Self::vpn_text(&cc, &why))),
                ],
            );
            return (Some(if cc == "IR" { 90.0 } else { 120.0 }), last_manual);
        }
        let vault = self.vault_state();
        if vault == "unreadable" {
            return (Some(self.vault_failed("vault unreadable")), last_manual);
        }
        self.emit(
            "ai",
            vec![("status", json!("polling")), ("off", json!(false))],
        );
        let (rows, claude, codex, requested) = if vault == "accounts" {
            let (rows, requested) = self.core.poll_accounts_due(manual, AI_REFRESH_LEAD);
            if rows.is_empty() && self.core.egress_closed() {
                self.emit(
                    "ai",
                    vec![("off", json!(true)), ("reason", json!("VPN required"))],
                );
                return (Some(90.0), last_manual);
            }
            if rows.is_empty() {
                return (Some(self.vault_failed("vault poll failed")), last_manual);
            }
            let (claude, codex) = Core::legacy_pair(&rows);
            (self.settle_rows(rows), claude, codex, requested)
        } else {
            let (claude, codex, requested) = self.core.poll_legacy(manual);
            (Vec::new(), claude, codex, requested)
        };
        let holds = self.holds(&rows, &claude, &codex);
        let all_held = !holds.is_empty() && holds.iter().all(|h| *h > 0.0);
        if !requested {
            self.emit_wait(manual, &rows);
            return (None, last_manual);
        }
        self.cache_mark();
        let (ok2, _, _) = self.geo(true);
        if !ok2 {
            self.emit(
                "ai",
                vec![("off", json!(true)), ("reason", json!("VPN required"))],
            );
            return (Some(90.0), last_manual);
        }
        let cached = self.cached();
        let model_name = claude
            .get("model_name")
            .filter(|v| truthy(Some(v)))
            .cloned()
            .unwrap_or(json!(""));
        let claude_card = self.side(
            &claude,
            cached.get("claude"),
            &["session_pct", "week_pct", "model_pct"],
            &["session_reset", "week_reset", "model_reset"],
            vec![("model_name", model_name)],
        );
        let codex_card = self.side(
            &codex,
            cached.get("codex"),
            &["sess_pct", "week_pct"],
            &["sess_reset_ts", "week_reset_ts"],
            vec![("limit_reached", json!(truthy(codex.get("limit_reached"))))],
        );
        let retry = holds.iter().copied().fold(0.0, f64::max) as i64;
        let payload = obj(vec![
            ("claude", claude_card),
            ("codex", codex_card),
            ("accounts", Value::Array(rows)),
            ("polled_at", json!(self.clock12())),
            ("retry", json!(retry)),
        ]);
        let mut msg = Map::new();
        msg.insert("stale".into(), json!(false));
        msg.insert("age".into(), json!(0));
        if let Value::Object(p) = &payload {
            msg.extend(p.clone());
        }
        self.bus.emit("ai", Value::Object(msg));
        if !truthy(payload["claude"].get("err")) || !truthy(payload["codex"].get("err")) {
            self.cache_save(&payload);
        }
        if all_held {
            let m = holds.iter().copied().fold(f64::INFINITY, f64::min);
            self.emit(
                "ai",
                vec![
                    ("status", json!("wait")),
                    ("seconds", json!((m as i64).max(1))),
                    ("reason", json!("rate limited")),
                ],
            );
        }
        (None, last_manual)
    }

    /// sidecar.py:463-492 `ai_loop`; also returns when `stop` is set.
    pub fn run_loop(&self) {
        self.core.lift_relogged();
        let (first, _) = self.cache_due();
        let mut manual = first > 0.0 && self.wait_ai(first);
        if manual {
            self.shared.ai_now.clear();
        }
        let mut last_manual = 0.0;
        while !self.shared.stop.is_set() {
            let (wait, lm) = self.tick(last_manual, manual);
            last_manual = lm;
            let wait = wait.unwrap_or_else(|| self.wake());
            manual = self.wait_ai(wait.max(5.0));
            if manual {
                self.shared.ai_now.clear();
            }
        }
    }

    /// `_ai_now.wait(secs)` that also returns once `stop` is set (the
    /// Python wait ignored `_STOP`, F2 §7). True = a manual wake.
    pub(crate) fn wait_ai(&self, secs: f64) -> bool {
        let deadline =
            std::time::Instant::now() + std::time::Duration::from_secs_f64(secs.max(0.0));
        let mut was_open = self.core.egress_open();
        loop {
            if self.shared.stop.is_set() {
                return self.shared.ai_now.is_set();
            }
            // Verdict back to OK: end the wait once as a NON-manual wake, so
            // nw-policy holds/intervals still decide who is due.
            let open = self.core.egress_open();
            if open && !was_open {
                return false;
            }
            was_open = open;
            let left = deadline.saturating_duration_since(std::time::Instant::now());
            if left.is_zero() {
                return self.shared.ai_now.is_set();
            }
            if self.shared.ai_now.wait(left.as_secs_f64().min(0.25)) {
                return true;
            }
        }
    }

    // ---------------------------------------------------------- accounts

    fn accounts_emit(&self, err: &str, note: &str, extra: Vec<(&str, Value)>) {
        accounts_emit(&self.core, &self.bus, err, note, extra);
    }

    /// sidecar.py:905-914
    pub fn providers_emit(&self) {
        let provs: Vec<Value> = self
            .core
            .providers_list()
            .into_iter()
            .map(|mut p| {
                let live = sget(&p, "status") == "live";
                let id = sget(&p, "id").to_string();
                let login = live && self.login.as_ref().is_some_and(|l| l.supported(&id));
                p["login"] = json!(login);
                p
            })
            .collect();
        let err = if provs.is_empty() { "unavailable" } else { "" };
        self.emit(
            "ai_providers",
            vec![("providers", Value::Array(provs)), ("err", json!(err))],
        );
    }

    /// sidecar.py:917-923
    fn vault_or_err(&self, where_: &str) -> bool {
        if self.core.vault_ready() {
            return true;
        }
        self.emit(
            "ai_accounts",
            vec![
                ("accounts", json!([])),
                ("err", json!("account vault unavailable")),
                ("note", json!(where_)),
            ],
        );
        false
    }

    /// sidecar.py:963-995
    pub fn account_remove(&self, aid: &str) {
        if !self.vault_or_err("remove") {
            return;
        }
        if self.core.get_account(aid).is_none() {
            self.accounts_emit("no such account", "", vec![]);
            return;
        }
        let Some(v) = &self.core.vault else { return };
        match v.remove_account(aid) {
            Err(r) => self.accounts_emit(r.reason(), "", vec![]),
            Ok(false) => {
                self.accounts_emit("remove failed: the account is still stored", "", vec![])
            }
            Ok(true) => {
                self.accounts_emit("", "removed", vec![]);
                self.shared.ai_now.set();
            }
        }
    }

    /// sidecar.py:998-1026
    pub fn account_rename(&self, aid: &str, label: &str) {
        if !self.vault_or_err("rename") {
            return;
        }
        if label.is_empty() {
            self.accounts_emit("a label is required", "", vec![]);
            return;
        }
        if self.core.get_account(aid).is_none() {
            self.accounts_emit("no such account", "", vec![]);
            return;
        }
        let Some(v) = &self.core.vault else { return };
        match v.rename_account(aid, label) {
            Err(r) => self.accounts_emit(r.reason(), "", vec![]),
            Ok(false) => {
                self.accounts_emit("rename failed: the stored label is unchanged", "", vec![])
            }
            Ok(true) => {
                self.cache_relabel(aid, label);
                self.accounts_emit("", "renamed", vec![]);
            }
        }
    }

    /// sidecar.py:1052-1113 — one account, same fail-closed gate.
    pub fn account_refresh(&self, aid: &str) {
        if !self.vault_or_err("refresh") {
            return;
        }
        let Some(acct) = self.core.get_account(aid) else {
            self.accounts_emit("no such account", "", vec![]);
            return;
        };
        if let Some(r) = self.latch() {
            let r = if r.is_empty() { "blocked".into() } else { r };
            self.accounts_emit(&r, "", vec![]);
            return;
        }
        let pid = sget(&acct, "provider").to_string();
        if !self.core.provider_is_live(&pid) {
            self.accounts_emit("not supported yet", "", vec![]);
            return;
        }
        let key = nw_policy::key(&pid, Some(aid));
        self.core.note_dead(&key, acct.get("cred"));
        let (due, left) = self.core.policy.due(&key, &pid, Some(self.now()), true);
        if !due {
            self.refresh_refused(&key, left);
            return;
        }
        let (ok, cc, why) = self.geo(true);
        if !ok {
            self.accounts_emit(&Self::vpn_text(&cc, &why), "", vec![]);
            return;
        }
        let (claimed, left) = self.core.policy.claim(&key, &pid, Some(self.now()), true);
        if !claimed {
            self.refresh_refused(&key, left);
            return;
        }
        let row = self.core.account_poll(&acct, AI_REFRESH_LEAD);
        self.core.record_outcome(&key, &pid, &row);
        self.core.set_last_row(&key, row.clone());
        let err = row
            .get("error")
            .filter(|v| truthy(Some(v)))
            .cloned()
            .unwrap_or(json!(""));
        self.emit(
            "ai_accounts",
            vec![
                ("accounts", json!([row])),
                ("err", err),
                ("note", json!("single")),
            ],
        );
    }

    /// sidecar.py:1119-1140
    fn refresh_refused(&self, key: &str, left: f64) {
        let secs = ceil_secs(left);
        let pid = key.split(':').next().unwrap_or("");
        if self.core.policy.login_dead(key) {
            self.accounts_emit(
                &format!("{} login expired - sign in again", ai_name(pid)),
                "",
                vec![
                    ("status", json!("wait")),
                    ("seconds", json!(secs)),
                    ("reason", json!("login expired")),
                ],
            );
            return;
        }
        let held = self.rl_hold(pid) > 0.0;
        let kind = if self.core.policy.hold_left(key, Some(self.now())) > 0.0 {
            self.core
                .policy
                .snapshot()
                .keys
                .get(key)
                .map(|r| r.kind.clone())
                .unwrap_or_default()
        } else {
            String::new()
        };
        let reason = if held {
            "rate limited"
        } else {
            match kind.as_str() {
                "error" => "error backoff",
                "offline" => "offline",
                _ => "",
            }
        };
        let shown = if reason.is_empty() {
            "polled recently"
        } else {
            reason
        };
        self.accounts_emit(
            &format!("{shown}, {secs}s left"),
            "",
            vec![
                ("status", json!("wait")),
                ("seconds", json!(secs)),
                ("reason", json!(reason)),
            ],
        );
    }

    /// sidecar.py:1143-1157 `ai_migrate`.
    pub fn migrate(&self) {
        let (n, note) = self.core.migrate_once();
        if n > 0 {
            self.emit(
                "ai_accounts",
                vec![
                    ("accounts", Value::Array(self.core.accounts_snapshot())),
                    ("err", json!("")),
                    ("note", json!(format!("{note} {n}"))),
                ],
            );
        }
    }

    // ---------------------------------------------------------- discovery

    /// sidecar.py:1245-1278 `_fp_candidates` (vault definition first).
    pub fn fp_candidates(
        core: &Core,
        provider: &str,
        cred: &Value,
        cred_path: Option<&str>,
    ) -> Vec<String> {
        match &core.vault {
            Some(v) => v.cred_fingerprint_candidates(provider, cred, cred_path),
            None => {
                nw_providers::cred_fingerprint_candidates(provider, cred, cred_path.map(Path::new))
            }
        }
    }

    /// sidecar.py:1335-1342
    fn discovery_or_err(&self, where_: &str) -> Option<Arc<dyn Discovery>> {
        if let Some(d) = &self.discovery {
            return Some(d.clone());
        }
        self.emit(
            "ai_cred_sources",
            vec![
                ("providers", json!([])),
                ("found", json!([])),
                ("missing", json!([])),
                ("err", json!(DISCOVERY_MISSING)),
                ("note", json!(where_)),
            ],
        );
        None
    }

    /// sidecar.py:1345-1364 — whitelist, never a filter.
    fn safe_locations(locs: Option<&Value>) -> Value {
        const KEYS: [&str; 8] = [
            "path",
            "kind",
            "exists",
            "confidence",
            "key",
            "note",
            "size",
            "mtime",
        ];
        let out: Vec<Value> = locs
            .and_then(Value::as_array)
            .map(|a| {
                a.iter()
                    .filter_map(Value::as_object)
                    .map(|l| {
                        Value::Object(
                            KEYS.iter()
                                .filter_map(|k| l.get(*k).map(|v| ((*k).to_string(), v.clone())))
                                .collect(),
                        )
                    })
                    .collect()
            })
            .unwrap_or_default();
        Value::Array(out)
    }

    /// sidecar.py:1367-1399 -> (by_fp, by_path).
    #[allow(clippy::type_complexity)]
    fn vault_fingerprints(&self) -> (Vec<(String, Value)>, Vec<((String, String), Value)>) {
        let mut by_fp: Vec<(String, Value)> = Vec::new();
        let mut by_path: Vec<((String, String), Value)> = Vec::new();
        for a in self.core.accounts() {
            let id = a.get("id").cloned().unwrap_or(Value::Null);
            let p = sget(&a, "provider");
            for fp in
                Self::fp_candidates(&self.core, p, a.get("cred").unwrap_or(&Value::Null), None)
            {
                if !by_fp.iter().any(|(f, _)| *f == fp) {
                    by_fp.push((fp, id.clone()));
                }
            }
            let path = sget(&a, "cred_path");
            if !path.is_empty() {
                let k = (p.to_string(), path.to_string());
                by_path.retain(|(x, _)| *x != k);
                by_path.push((k, id));
            }
        }
        (by_fp, by_path)
    }

    /// sidecar.py:1402-1432 -> (in vault, id, how). The credential read for
    /// the fingerprint dies in this frame.
    fn in_vault(
        &self,
        d: &dyn Discovery,
        provider: &str,
        source: Option<&str>,
        by_fp: &[(String, Value)],
        by_path: &[((String, String), Value)],
    ) -> (bool, Value, Value) {
        let cands = if self.core.vault_ready() {
            match d.read_cred(provider) {
                Ok(cred) => Self::fp_candidates(&self.core, provider, &cred, source),
                Err(_) => Vec::new(),
            }
        } else {
            Vec::new()
        };
        for fp in &cands {
            if let Some((_, id)) = by_fp.iter().find(|(f, _)| f == fp) {
                return (true, id.clone(), json!("fingerprint"));
            }
        }
        if let Some(s) = source.filter(|s| !s.is_empty())
            && let Some((_, id)) = by_path.iter().find(|((p, q), _)| p == provider && q == s)
        {
            return (true, id.clone(), json!("path"));
        }
        (false, Value::Null, Value::Null)
    }

    /// sidecar.py:1435-1478 `ai_cred_scan`.
    pub fn cred_scan(&self) {
        let Some(d) = self.discovery_or_err("scan") else {
            return;
        };
        let report = match d.scan() {
            Ok(r) => r,
            Err(e) => {
                let e = if e.is_empty() {
                    "scan failed".into()
                } else {
                    e
                };
                self.emit(
                    "ai_cred_sources",
                    vec![
                        ("providers", json!([])),
                        ("found", json!([])),
                        ("missing", json!([])),
                        ("err", json!(e)),
                        ("note", json!("scan")),
                    ],
                );
                return;
            }
        };
        let (by_fp, by_path) = self.vault_fingerprints();
        let mut recs: Vec<Value> = report
            .get("providers")
            .and_then(Value::as_array)
            .cloned()
            .unwrap_or_default();
        recs.sort_by(|a, b| sget(a, "provider").cmp(sget(b, "provider")));
        let mut rows = Vec::new();
        for rec in recs {
            let slug = sget(&rec, "provider").to_string();
            let source = rec.get("source").and_then(Value::as_str);
            let found = truthy(rec.get("found"));
            let (known, aid, how) = if found {
                self.in_vault(&*d, &slug, source, &by_fp, &by_path)
            } else {
                (false, Value::Null, Value::Null)
            };
            let g = |k: &str| rec.get(k).cloned().unwrap_or(Value::Null);
            rows.push(obj(vec![
                ("provider", json!(slug)),
                ("found", json!(found)),
                ("reason", g("reason")),
                ("source", g("source")),
                ("source_kind", g("source_kind")),
                ("locations", Self::safe_locations(rec.get("locations"))),
                ("in_vault", json!(known)),
                ("account_id", aid),
                ("matched_by", how),
            ]));
        }
        let pick = |f: bool| -> Vec<Value> {
            let mut v: Vec<String> = rows
                .iter()
                .filter(|r| truthy(r.get("found")) == f)
                .map(|r| sget(r, "provider").to_string())
                .collect();
            v.sort();
            v.into_iter().map(Value::String).collect()
        };
        let (found, missing) = (pick(true), pick(false));
        self.emit(
            "ai_cred_sources",
            vec![
                ("providers", Value::Array(rows)),
                ("found", Value::Array(found)),
                ("missing", Value::Array(missing)),
                (
                    "generated_at",
                    report.get("generated_at").cloned().unwrap_or(Value::Null),
                ),
                ("err", json!("")),
                ("note", json!("scan")),
            ],
        );
    }

    /// sidecar.py:1504-1600 `ai_cred_import` — one named login.
    pub fn cred_import(&self, provider: &str, path: Option<&str>, label: Option<&str>) {
        let Some(d) = self.discovery_or_err("import") else {
            return;
        };
        let provider = provider.trim();
        let imp = |err: &str, extra: Vec<(&str, Value)>| self.accounts_emit(err, "import", extra);
        if provider.is_empty() {
            imp("a provider is required", vec![]);
            return;
        }
        let slugs = d.provider_slugs();
        if !slugs.is_empty() && !slugs.iter().any(|s| s == provider) {
            imp(&format!("unknown provider: {provider}"), vec![]);
            return;
        }
        if !self.vault_or_err("import") {
            return;
        }
        let locs = d.cred_locations(provider);
        let known: Vec<&str> = locs
            .iter()
            .filter_map(|l| l.get("path").and_then(Value::as_str))
            .collect();
        let path = path.filter(|p| !p.is_empty());
        if let Some(p) = path
            && !known.contains(&p)
        {
            imp(&format!("unknown location for {provider}"), vec![]);
            return;
        }
        let cred = match d.read_cred(provider) {
            Ok(c) => c,
            Err(why) => {
                let e = if why.is_empty() {
                    format!("no credential found for {provider}")
                } else {
                    why
                };
                imp(&e, vec![]);
                return;
            }
        };
        let (by_fp, by_path) = self.vault_fingerprints();
        let source: Option<String> = path.map(String::from).or_else(|| {
            locs.iter()
                .find(|l| truthy(l.get("exists")))
                .and_then(|l| l.get("path").and_then(Value::as_str))
                .map(String::from)
        });
        let cands = Self::fp_candidates(&self.core, provider, &cred, source.as_deref());
        if let Some((_, hit)) = cands
            .iter()
            .find_map(|f| by_fp.iter().find(|(x, _)| x == f))
            .filter(|(_, id)| truthy(Some(id)))
        {
            imp(
                "that account is already in the vault",
                vec![("account_id", hit.clone())],
            );
            return;
        }
        if cands.is_empty()
            && let Some(s) = source.as_deref()
            && let Some((_, id)) = by_path.iter().find(|((p, q), _)| p == provider && q == s)
        {
            imp(
                "that login is already in the vault",
                vec![("account_id", id.clone())],
            );
            return;
        }
        let Some(v) = &self.core.vault else { return };
        let existing = v.list_accounts();
        let name = label
            .map(str::trim)
            .filter(|l| !l.is_empty())
            .map(String::from)
            .unwrap_or_else(|| nw_vault::import_label(provider, existing.iter()));
        let added = v.add_account(provider, &name, cred, "import", source.as_deref());
        let acct = match added {
            Ok(a) => a,
            Err(e) => {
                let msg = e
                    .refusal_reason()
                    .map_or_else(|| e.to_string(), String::from);
                let msg = if msg.is_empty() {
                    "import failed".into()
                } else {
                    msg
                };
                imp(&msg, vec![]);
                return;
            }
        };
        let g = |k: &str| acct.get(k).cloned().unwrap_or(Value::Null);
        let safe = obj(vec![
            ("id", g("id")),
            ("provider", g("provider")),
            ("label", g("label")),
            ("added_at", g("added_at")),
            ("source", g("source")),
            ("cred_path", g("cred_path")),
        ]);
        self.accounts_emit("", "imported", vec![("account", safe)]);
        self.shared.ai_now.set();
    }

    /// sidecar.py:1603-1650 `ai_windsurf_cached` — no network.
    pub fn windsurf_cached(&self) {
        let Some(d) = &self.discovery else {
            self.emit(
                "ai_windsurf_cached",
                vec![("ok", json!(false)), ("err", json!(DISCOVERY_MISSING))],
            );
            return;
        };
        let doc = d.windsurf_cached_plan();
        if !doc.is_object() {
            self.emit(
                "ai_windsurf_cached",
                vec![
                    ("ok", json!(false)),
                    ("err", json!("malformed discovery result")),
                ],
            );
            return;
        }
        let pick = |names: &[&str]| -> Value {
            names
                .iter()
                .find_map(|n| doc.get(*n).filter(|v| !v.is_null()).cloned())
                .unwrap_or(Value::Null)
        };
        let g = |k: &str| doc.get(k).cloned().unwrap_or(Value::Null);
        let err = doc
            .get("reason")
            .filter(|v| truthy(Some(v)))
            .cloned()
            .unwrap_or(json!(""));
        self.emit(
            "ai_windsurf_cached",
            vec![
                ("ok", json!(truthy(doc.get("ok")))),
                ("plan", g("plan")),
                ("path", g("path")),
                ("key", g("key")),
                ("written_at", pick(&["written_at", "_source_mtime"])),
                ("written_at_iso", g("written_at_iso")),
                ("age_seconds", pick(&["age_seconds", "_age_seconds"])),
                ("stale", pick(&["stale", "_stale"])),
                ("cached", json!(true)),
                ("err", err),
            ],
        );
    }

    // ---------------------------------------------------------- login

    /// `isolated_login` entry; `ailogin` missing -> the sidecar text.
    pub fn isolated_login(&self, provider: &str, label: &str, account_id: Option<&str>) {
        match &self.login {
            Some(l) => l.isolated_login(provider, label, account_id),
            None => self.accounts_emit(
                "isolated login not available (ailogin module missing)",
                "",
                vec![],
            ),
        }
    }

    /// sidecar.py:2371-2387 `ai_login_cancel`.
    pub fn login_cancel(&self) {
        match &self.login {
            Some(l) => l.cancel(),
            None => self.accounts_emit("no sign-in is running", "", vec![]),
        }
    }
}

/// [`LoginHost`] over the vault, the geo gate, the latch and the bus
/// (sidecar.py `_login_gate`, `_capture_identity`, `_fp_candidates`,
/// `_login_progress`, `_login_refused`, `_default_login_label`).
pub struct LoginBridge {
    pub core: Arc<Core>,
    pub bus: EngineSide,
    pub shared: Arc<Shared>,
}

/// sidecar.py:1281-1332 `_capture_identity`: staple only the opaque
/// account id; never an email, never token material.
pub fn capture_identity(pid: &str, cred: Value, cred_path: Option<&Path>) -> Value {
    let Value::Object(m) = &cred else {
        return cred;
    };
    let ident = nw_providers::cred_identity(pid, &cred, cred_path);
    if ident.kind != Some("account_uuid") {
        return cred;
    }
    let fp = ident.fp.unwrap_or_default();
    let Some(uid) = fp
        .strip_prefix("claude:acct:")
        .map(str::trim)
        .filter(|u| !u.is_empty())
    else {
        return cred;
    };
    if truthy(m.get("accountUuid")) || matches!(m.get("oauthAccount"), Some(Value::Object(_))) {
        return cred;
    }
    let mut out = m.clone();
    out.insert("oauthAccount".into(), json!({"accountUuid": uid}));
    Value::Object(out)
}

impl LoginHost for LoginBridge {
    fn emit(&self, ev: AccountsEvent) {
        let mut extra: Vec<(&str, Value)> = Vec::new();
        if let Some(s) = &ev.status {
            extra.push(("status", json!(s)));
        }
        if let Some(s) = &ev.stage {
            extra.push(("stage", json!(s)));
        }
        if let Some(s) = &ev.provider {
            extra.push(("provider", json!(s)));
        }
        if let Some(b) = ev.isolated {
            extra.push(("isolated", json!(b)));
        }
        accounts_emit(
            &self.core,
            &self.bus,
            ev.err.as_deref().unwrap_or(""),
            ev.note.as_deref().unwrap_or(""),
            extra,
        );
    }
    fn vault_ready(&self) -> bool {
        self.core.vault_ready()
    }
    fn latch(&self) -> Option<String> {
        let (b, r) = self.shared.geo.latch();
        b.then_some(r)
    }
    fn geo_verdict(&self) -> Result<(bool, String, String), String> {
        let s = self.shared.snap();
        Ok(self
            .shared
            .geo
            .verdict(s.ip.as_deref(), Some(s.code.as_str()), true))
    }
    fn geo_recheck(&self) -> Result<(bool, String, String), String> {
        let s = self.shared.snap();
        Ok(self
            .shared
            .geo
            .verdict(s.ip.as_deref(), Some(s.code.as_str()), false))
    }
    fn provider_login_error(&self, pid: &str) -> Result<String, String> {
        Ok(self.core.provider_login_error(pid).unwrap_or_default())
    }
    fn get_account(&self, id: &str) -> Result<Option<Value>, String> {
        Ok(self.core.get_account(id))
    }
    fn list_accounts(&self) -> Result<Vec<Value>, String> {
        Ok(self.core.accounts())
    }
    fn capture_identity(&self, pid: &str, cred: Value, cred_path: Option<&Path>) -> Value {
        capture_identity(pid, cred, cred_path)
    }
    fn fp_candidates(&self, pid: &str, cred: &Value, cred_path: Option<&Path>) -> Vec<String> {
        let p = cred_path.map(|p| p.to_string_lossy().into_owned());
        Ai::fp_candidates(&self.core, pid, cred, p.as_deref())
    }
    fn update_cred(&self, id: &str, cred: &Value) -> Result<bool, LoginVaultError> {
        let Some(v) = &self.core.vault else {
            return Err(LoginVaultError::Other("RuntimeError".into()));
        };
        v.update_cred(id, cred.clone(), None)
            .map_err(|r| LoginVaultError::Refused(r.reason().into()))
    }
    fn add_account(&self, pid: &str, label: &str, cred: &Value) -> Result<(), LoginVaultError> {
        let Some(v) = &self.core.vault else {
            return Err(LoginVaultError::Other("RuntimeError".into()));
        };
        match v.add_account(pid, label, cred.clone(), "login", None) {
            Ok(_) => Ok(()),
            Err(nw_vault::VaultError::NotSaved) => Err(LoginVaultError::NotSaved),
            Err(nw_vault::VaultError::Refused(r)) => {
                Err(LoginVaultError::Refused(r.reason().into()))
            }
        }
    }
    fn default_label(&self, pid: &str) -> Option<String> {
        Some(self.core.default_label(pid))
    }
    fn refresh_now(&self) {
        self.shared.ai_now.set();
    }
    fn emit_error(&self, where_: &str, err: &str) {
        self.bus.error(where_, err);
    }
    fn retry_sleep(&self, secs: f64) {
        self.core.fx.sleep(secs);
    }
}
