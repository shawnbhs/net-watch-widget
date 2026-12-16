//! AI accounts: the data made uniform, failures kept apart, quota rows.
//! Port of the pure parts of `app/src/components/AiAccounts.jsx` (:41-56, :468-648).

use crate::reset::reset_label;
use crate::theme::Tone;
use crate::{js_string, nn, str_of, truthy};
use serde_json::{Value, json};

/// `FALLBACK_PROVIDERS` (:41-54): used while the sidecar's registry is absent.
pub fn fallback_providers() -> Vec<Value> {
    let live = |id: &str, name: &str| json!({"id": id, "name": name, "status": "live"});
    let nologin =
        |id: &str, name: &str| json!({"id": id, "name": name, "status": "live", "login": false});
    let planned = |id: &str, name: &str| json!({"id": id, "name": name, "status": "planned"});
    vec![
        live("claude", "Claude Code"),
        live("codex", "OpenAI Codex / ChatGPT"),
        nologin("cursor", "Cursor"),
        nologin("copilot", "GitHub Copilot"),
        nologin("windsurf", "Windsurf"),
        nologin("devin", "Devin"),
        planned("replit", "Replit"),
        nologin("kimi", "Kimi Code"),
        planned("glm", "GLM Coding Plan"),
        nologin("cline", "Cline"),
        planned("antigravity", "Google Antigravity"),
        planned("railway", "Railway"),
    ]
}

/// `accountsOf(ai)` (:468-490): `ai.accounts`, or rows built from the legacy
/// `ai.claude` / `ai.codex` readings while an older sidecar runs.
pub fn accounts_of(ai: Option<&Value>) -> Vec<Value> {
    let ai = nn(ai);
    if let Some(Value::Array(a)) = ai.and_then(|a| a.get("accounts"))
        && !a.is_empty()
    {
        return a.clone();
    }
    let mut out = Vec::new();
    for (id, provider, label, key) in [
        ("legacy:claude", "claude", "Claude", "claude"),
        ("legacy:codex", "codex", "GPT", "codex"),
    ] {
        let Some(d) = ai.and_then(|a| a.get(key)).filter(|d| truthy(Some(d))) else {
            continue;
        };
        let err = nn(d.get("err"));
        let expired = err
            .map(js_string)
            .unwrap_or_default()
            .contains("LOGIN_EXPIRED");
        let held = truthy(d.get("held"));
        out.push(json!({
            "id": id,
            "provider": provider,
            "label": label,
            "status": if truthy(err) && !held { "error" } else { "ok" },
            "usage": d,
            "error": err.cloned().unwrap_or(Value::Null),
            "expires_at": null,
            "needs_login": expired || truthy(d.get("setup")),
            "held": held,
        }));
    }
    out
}

/// `providersOf(list)` (:492-494).
pub fn providers_of(list: Option<&Value>) -> Vec<Value> {
    match list {
        Some(Value::Array(a)) if !a.is_empty() => a.clone(),
        _ => fallback_providers(),
    }
}

/// `providerName(providers, id)` (:496-498).
pub fn provider_name(providers: &[Value], id: Option<&str>) -> String {
    providers
        .iter()
        .find(|p| id.is_some() && p.get("id").and_then(Value::as_str) == id)
        .and_then(|p| nn(p.get("name")))
        .map(js_string)
        .or_else(|| id.map(str::to_string))
        .unwrap_or_else(|| "unknown".into())
}

/// `isPlanned(account, providers)` (:501-505): no verified usage endpoint.
pub fn is_planned(account: Option<&Value>, providers: &[Value]) -> bool {
    let get = |k: &str| account.and_then(|a| a.get(k));
    if str_of(get("status")) == Some("planned") {
        return true;
    }
    let want = get("provider").cloned().unwrap_or(Value::Null);
    providers
        .iter()
        .find(|q| q.get("id").cloned().unwrap_or(Value::Null) == want)
        .is_some_and(|p| str_of(p.get("status")) != Some("live"))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum FaultKind {
    Planned,
    Expired,
    Offline,
    Http,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Fault {
    pub kind: FaultKind,
    pub short: String,
    pub full: String,
}

/// `/login[_\s-]?expired/i`.
fn has_login_expired(raw: &str) -> bool {
    let l = raw.to_ascii_lowercase();
    l.match_indices("login").any(|(i, _)| {
        let rest = &l[i + 5..];
        rest.starts_with("expired")
            || rest
                .chars()
                .next()
                .filter(|c| *c == '_' || *c == '-' || c.is_whitespace())
                .is_some_and(|c| rest[c.len_utf8()..].starts_with("expired"))
    })
}

/// `/offline|geo|vpn|blocked|unreachable|dns|timed? ?out|network|connection/i`.
fn is_offline_text(raw: &str) -> bool {
    let l = raw.to_ascii_lowercase();
    [
        "offline",
        "geo",
        "vpn",
        "blocked",
        "unreachable",
        "dns",
        "network",
        "connection",
        "timeout",
        "timedout",
        "time out",
        "timed out",
    ]
    .iter()
    .any(|w| l.contains(w))
}

/// `/\b(\d{3})\b/`: the first standalone three-digit number.
fn http_code(raw: &str) -> Option<&str> {
    let b = raw.as_bytes();
    let word = |i: usize| {
        b.get(i)
            .is_some_and(|c| c.is_ascii_alphanumeric() || *c == b'_')
    };
    (0..b.len().saturating_sub(2)).find_map(|i| {
        let digits = b[i..i + 3].iter().all(u8::is_ascii_digit);
        (digits && (i == 0 || !word(i - 1)) && !word(i + 3)).then(|| &raw[i..i + 3])
    })
}

/// `classify(account, planned)` (:523-549). Only `needs_login` or the
/// `LOGIN_EXPIRED` sentinel mean a dead login (audit D16 F4).
pub fn classify(account: Option<&Value>, planned: bool) -> Option<Fault> {
    let raw = nn(account.and_then(|a| a.get("error")))
        .map(js_string)
        .unwrap_or_default();
    let raw = raw.trim();
    let f = |kind, short: &str, full: String| {
        Some(Fault {
            kind,
            short: short.into(),
            full,
        })
    };
    if planned {
        return f(
            FaultKind::Planned,
            "not wired up yet",
            "No usage endpoint for this provider yet".into(),
        );
    }
    if truthy(account.and_then(|a| a.get("needs_login"))) || has_login_expired(raw) {
        let full = if !raw.is_empty() && !has_login_expired(raw) {
            format!("Login expired — {raw}")
        } else {
            "Login expired — click to sign in".into()
        };
        return f(FaultKind::Expired, "login expired", full);
    }
    if is_offline_text(raw) {
        return f(
            FaultKind::Offline,
            "offline",
            format!("Offline — {raw}. Your login is untouched."),
        );
    }
    if raw.is_empty() {
        return None;
    }
    Some(match http_code(raw) {
        Some(c) => Fault {
            kind: FaultKind::Http,
            short: format!("refresh failed · {c}"),
            full: format!("Refresh failed (HTTP {c}) — {raw}"),
        },
        None => Fault {
            kind: FaultKind::Http,
            short: "refresh failed".into(),
            full: format!("Refresh failed — {raw}"),
        },
    })
}

/// `expiryLabel(seconds)` (:569-578), with `now` passed in.
pub fn expiry_label(seconds: Option<&Value>, now_ms: f64) -> String {
    if !truthy(seconds) {
        return String::new();
    }
    let secs = match seconds {
        Some(Value::Number(n)) => n.as_f64(),
        Some(Value::String(s)) => s.trim().parse::<f64>().ok(),
        Some(Value::Bool(true)) => Some(1.0),
        _ => None,
    };
    let left = secs.map_or(f64::NAN, |s| s * 1000.0 - now_ms);
    if left <= 0.0 {
        return "token expired".into();
    }
    let days = (left / 86_400_000.0).floor();
    if days >= 1.0 {
        return format!("token good for {days}d");
    }
    let hours = (left / 3_600_000.0).floor();
    if hours >= 1.0 {
        return format!("token good for {hours}h");
    }
    // NaN falls through here in JS too and prints "NaNm".
    format!(
        "token good for {}m",
        crate::js_num(crate::js_round(left / 60_000.0).max(1.0))
    )
}

/// One quota row of the detail pane.
#[derive(Clone, Debug, PartialEq)]
pub struct QuotaRow {
    pub key: String,
    pub label: String,
    /// `u[key]`; a non-number reading (never sent today) is `None`.
    pub pct: Option<f64>,
    pub reset: String,
}

type Known = &'static [(
    &'static str,
    &'static [&'static str],
    &'static [&'static str],
)];

/// `KNOWN_ROWS` (:589-600).
fn known_rows(provider: &str) -> Option<Known> {
    match provider {
        "claude" => Some(&[
            ("5h", &["session_pct"], &["session_reset"]),
            ("week", &["week_pct"], &["week_reset"]),
            ("model", &["model_pct"], &["model_reset"]),
        ]),
        "codex" => Some(&[
            (
                "5h",
                &["session_pct", "sess_pct"],
                &["session_reset", "sess_reset_ts"],
            ),
            ("week", &["week_pct"], &["week_reset", "week_reset_ts"]),
        ]),
        _ => None,
    }
}

/// `usageRows(account)` (:604-626): known provider pairs first (canonical keys
/// win), otherwise every numeric `*_pct` in key order.
pub fn usage_rows(account: Option<&Value>, now_ms: f64) -> Vec<QuotaRow> {
    let Some(u) = account
        .and_then(|a| nn(a.get("usage")))
        .and_then(Value::as_object)
    else {
        return Vec::new();
    };
    let first = |keys: &[&'static str]| keys.iter().copied().find(|k| nn(u.get(*k)).is_some());
    let provider = str_of(account.and_then(|a| a.get("provider"))).unwrap_or_default();
    let mut rows = Vec::new();
    if let Some(known) = known_rows(provider) {
        for (name, pct_keys, reset_keys) in known {
            let Some(pk) = first(pct_keys) else { continue };
            let model = nn(u.get("model_name")).filter(|v| truthy(Some(v)));
            let label = match model {
                Some(m) if pk == "model_pct" => js_string(m),
                _ => name.to_string(),
            };
            let reset = first(reset_keys).and_then(|k| u.get(k));
            rows.push(QuotaRow {
                key: pk.into(),
                label,
                pct: u[pk].as_f64(),
                reset: reset_label(reset, now_ms),
            });
        }
        if !rows.is_empty() {
            return rows;
        }
    }
    for (k, v) in u {
        let Some(stem) = k.strip_suffix("_pct") else {
            continue;
        };
        let Some(pct) = v.as_f64() else { continue };
        let reset =
            nn(u.get(&format!("{stem}_reset"))).or_else(|| u.get(&format!("{stem}_reset_ts")));
        rows.push(QuotaRow {
            key: k.clone(),
            label: stem.replace('_', " "),
            pct: Some(pct),
            reset: reset_label(reset, now_ms),
        });
    }
    rows
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Chip {
    pub text: &'static str,
    pub tone: Tone,
}

/// `statusChip(account, planned, fault)` (:636-648): one short word per row.
pub fn status_chip(account: Option<&Value>, planned: bool, fault: Option<&Fault>) -> Chip {
    let c = |text, tone| Chip { text, tone };
    if planned {
        return c("planned", Tone::Faint);
    }
    match fault.map(|f| f.kind) {
        Some(FaultKind::Expired) => c("sign in", Tone::Warn),
        Some(FaultKind::Offline) => c("offline", Tone::Muted),
        Some(_) => c("failed", Tone::Bad),
        None if quota_dim(account) => c("stale", Tone::Muted),
        None => c("ok", Tone::Good),
    }
}

/// `<QuotaRow dim={Boolean(account.stale || account.held)}>` (:1310).
pub fn quota_dim(account: Option<&Value>) -> bool {
    account.is_some_and(|a| truthy(a.get("stale")) || truthy(a.get("held")))
}

/// How many roster rows show before the list scrolls (`VISIBLE_ACCOUNT_ROWS`).
pub const VISIBLE_ACCOUNT_ROWS: usize = 4;

#[cfg(test)]
mod tests {
    use super::*;

    fn cl(v: Value) -> Option<Fault> {
        classify(Some(&v), false)
    }

    /// tests/ai_accounts_classify_regression.mjs, all 14 rows.
    #[test]
    fn ai_accounts_classify_regression() {
        let kind = |v: Value| cl(v).map(|f| f.kind);
        assert_eq!(
            kind(json!({"error": "unauthorized", "needs_login": false})),
            Some(FaultKind::Http)
        );
        assert_eq!(
            kind(json!({"error": "HTTP 401 Unauthorized", "needs_login": false})),
            Some(FaultKind::Http)
        );
        assert_eq!(
            kind(json!({"error": "not logged in"})),
            Some(FaultKind::Http)
        );
        assert_eq!(
            kind(json!({"error": "no credential"})),
            Some(FaultKind::Http)
        );
        assert_eq!(
            kind(json!({"error": "unauthorized", "needs_login": true})),
            Some(FaultKind::Expired)
        );
        assert_eq!(
            cl(json!({"error": "LOGIN_EXPIRED:codex"})),
            Some(Fault {
                kind: FaultKind::Expired,
                short: "login expired".into(),
                full: "Login expired — click to sign in".into()
            })
        );
        assert_eq!(kind(json!({"error": "offline"})), Some(FaultKind::Offline));
        assert_eq!(cl(json!({"error": null})), None);
        assert_eq!(
            status_chip(Some(&json!({"stale": true})), false, None).text,
            "stale"
        );
        assert_eq!(
            status_chip(Some(&json!({"held": true})), false, None).text,
            "stale"
        );
        assert_eq!(status_chip(Some(&json!({})), false, None).text, "ok");
        assert!(quota_dim(Some(&json!({"stale": true}))));
        assert!(quota_dim(Some(&json!({"held": true}))));
        assert!(!quota_dim(Some(&json!({}))));
    }

    #[test]
    fn classify_texts() {
        let f = cl(json!({"error": " HTTP 429 Too Many "})).unwrap();
        assert_eq!(
            (f.short.as_str(), f.full.as_str()),
            (
                "refresh failed · 429",
                "Refresh failed (HTTP 429) — HTTP 429 Too Many"
            )
        );
        assert_eq!(
            cl(json!({"error": "x4290 y"})).unwrap().short,
            "refresh failed"
        );
        assert_eq!(
            cl(json!({"error": "Request timed out"})).unwrap().full,
            "Offline — Request timed out. Your login is untouched."
        );
        assert_eq!(
            cl(json!({"error": "scope", "needs_login": true}))
                .unwrap()
                .full,
            "Login expired — scope"
        );
        assert_eq!(
            cl(json!({"error": "Login-Expired"})).unwrap().kind,
            FaultKind::Expired
        );
        assert_eq!(classify(None, true).unwrap().kind, FaultKind::Planned);
        assert_eq!(
            status_chip(None, false, cl(json!({"error": "500"})).as_ref()),
            Chip {
                text: "failed",
                tone: Tone::Bad
            }
        );
        assert_eq!(
            status_chip(None, true, None),
            Chip {
                text: "planned",
                tone: Tone::Faint
            }
        );
    }

    fn rows(usage: Value, provider: &str) -> Vec<(String, Option<f64>, String)> {
        usage_rows(Some(&json!({"provider": provider, "usage": usage})), 0.0)
            .into_iter()
            .map(|r| (r.label, r.pct, r.reset))
            .collect()
    }
    fn r(l: &str, p: f64, s: &str) -> (String, Option<f64>, String) {
        (l.into(), Some(p), s.into())
    }

    /// tests/codex_detail_windows_regression.mjs, all 9 asserts.
    #[test]
    fn codex_detail_windows_regression() {
        assert_eq!(
            rows(
                json!({"session_pct": 86, "session_reset": "2h", "week_pct": 13, "week_reset": "4d"}),
                "codex"
            ),
            [r("5h", 86.0, "2h"), r("week", 13.0, "4d")]
        );
        assert_eq!(
            rows(
                json!({"sess_pct": 86, "sess_reset_ts": "2h", "week_pct": 13, "week_reset_ts": "4d"}),
                "codex"
            ),
            [r("5h", 86.0, "2h"), r("week", 13.0, "4d")]
        );
        let mixed = json!({"session_pct": 0, "sess_pct": 99, "session_reset": "1h", "sess_reset_ts": "9h", "week_pct": 100, "week_reset": "3d", "week_reset_ts": "9d"});
        let before = mixed.clone();
        assert_eq!(
            rows(mixed.clone(), "codex"),
            [r("5h", 0.0, "1h"), r("week", 100.0, "3d")]
        );
        assert_eq!(mixed, before, "usage unchanged");
        assert_eq!(
            rows(json!({"week_pct": 0, "week_reset": "1d"}), "codex"),
            [r("week", 0.0, "1d")]
        );
        assert!(rows(Value::Null, "codex").is_empty());
        assert_eq!(
            rows(
                json!({"session_pct": 12, "session_reset": "2h", "model_pct": 3, "model_name": "Opus"}),
                "claude"
            ),
            [r("5h", 12.0, "2h"), r("Opus", 3.0, "")]
        );
        assert_eq!(
            rows(json!({"month_pct": 7, "month_reset": "2d"}), "future"),
            [r("month", 7.0, "2d")]
        );
    }

    #[test]
    fn accounts_and_providers() {
        let ai = json!({"claude": {"sess_pct": 1, "err": "LOGIN_EXPIRED:claude"}, "codex": {"week_pct": 2, "err": "offline", "held": true}});
        let a = accounts_of(Some(&ai));
        assert_eq!(a.len(), 2);
        assert_eq!(
            (&a[0]["status"], &a[0]["needs_login"], &a[0]["label"]),
            (&json!("error"), &json!(true), &json!("Claude"))
        );
        assert_eq!(
            (&a[1]["status"], &a[1]["held"], &a[1]["id"]),
            (&json!("ok"), &json!(true), &json!("legacy:codex"))
        );
        assert_eq!(
            accounts_of(Some(&json!({"accounts": [{"id": "x"}]}))),
            vec![json!({"id": "x"})]
        );
        assert!(accounts_of(None).is_empty());
        let p = providers_of(None);
        assert_eq!(p.len(), 12);
        assert_eq!(provider_name(&p, Some("codex")), "OpenAI Codex / ChatGPT");
        assert_eq!(provider_name(&p, Some("zzz")), "zzz");
        assert_eq!(provider_name(&p, None), "unknown");
        assert!(is_planned(Some(&json!({"provider": "glm"})), &p));
        assert!(!is_planned(Some(&json!({"provider": "claude"})), &p));
        assert!(!is_planned(Some(&json!({"provider": "new"})), &p));
        assert!(is_planned(Some(&json!({"status": "planned"})), &p));
    }

    #[test]
    fn expiry() {
        let now = 1_000_000_000_000.0;
        assert_eq!(expiry_label(None, now), "");
        assert_eq!(expiry_label(Some(&json!(0)), now), "");
        assert_eq!(
            expiry_label(Some(&json!(now / 1000.0 - 1.0)), now),
            "token expired"
        );
        assert_eq!(
            expiry_label(Some(&json!(now / 1000.0 + 2.0 * 86400.0 + 5.0)), now),
            "token good for 2d"
        );
        assert_eq!(
            expiry_label(Some(&json!(now / 1000.0 + 7200.0)), now),
            "token good for 2h"
        );
        assert_eq!(
            expiry_label(Some(&json!(now / 1000.0 + 10.0)), now),
            "token good for 1m"
        );
        assert_eq!(
            expiry_label(Some(&json!(crate::js_num(now / 1000.0 + 1800.0))), now),
            "token good for 30m"
        );
    }
}
