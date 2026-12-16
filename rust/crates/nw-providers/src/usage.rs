//! Usage adapters + refresh flows for the eight live vendors
//! (aiproviders.py:49-133, 866-1666, 1958-1997).
//!
//! Every adapter is split into a request BUILDER (pure: credential -> exact
//! wire request, or the early error dict) and a response PARSER (pure:
//! reply -> usage dict). `fetch_usage` / `refresh_cred` glue them over the
//! [`AiHttp`] seam. Usage dict contract (aiproviders.py:1053-1061):
//! `provider`, `<slot>_pct` = percent CONSUMED on 0..100, `<slot>_reset`,
//! slot in `session|week|month`; extras allowed. On failure: `error` plus
//! scheduler flags (`offline`, `transport_denied`, `rate_limited` +
//! `retry_after`, `geo_blocked`, `blocked_html`).

use crate::creds::{
    claude_oauth, codex_tokens, jwt_payload, kimi_cred, parse_ts, token, vendor_cred,
};
use crate::http::{AiHttp, HttpReply, Request, err, oauth_usage_error, usage_http_error};
use crate::py::{
    AdResult, Dict, clamp_pct, fv, get_dflt, num, obj_get, ofv, or_obj, pct_of, pct_of_f, py_dumps,
    py_str, quote, round2, truthy, truthy_opt, urlencode1,
};
use crate::registry::{NOT_SUPPORTED, UNKNOWN_PROVIDER, provider};
use serde_json::{Value, json};

// ------------------------------------------------------------ constants

/// aiproviders.py:62-68. platform.claude.com, NOT console.anthropic.com (404).
pub const CLAUDE_UA: &str = "claude-cli/2.0.32 (external, cli)";
pub const CLAUDE_USAGE: &str = "https://api.anthropic.com/api/oauth/usage";
pub const CLAUDE_TOKEN: &str = "https://platform.claude.com/v1/oauth/token";
pub const CLAUDE_CLIENT: &str = "9d1c250a-e61b-44d9-88ed-5944d1962f5e";
/// aiproviders.py:70-73
pub const CODEX_UA: &str = "codex_cli_rs/0.20.0";
pub const CODEX_USAGE: &str = "https://chatgpt.com/backend-api/wham/usage";
pub const CODEX_TOKEN: &str = "https://auth.openai.com/oauth/token";
pub const CODEX_CLIENT: &str = "app_EMoamEEZ73f0CkXaXp7hrann";
/// aiproviders.py:80 — honest UA; stock library UAs are WAF-blocked.
pub const WIDGET_UA: &str = "net-watch-widget/1.0 (usage-poll; +stdlib-urllib)";
/// aiproviders.py:88-92
pub const CURSOR_RPC: &str =
    "https://api2.cursor.sh/aiserver.v1.DashboardService/GetCurrentPeriodUsage";
pub const CURSOR_REST: &str = "https://cursor.com/api/usage";
pub const CURSOR_TOKEN: &str = "https://api2.cursor.sh/oauth/token";
pub const CURSOR_CLIENT: &str = "KbZUR41cY7W6zRSdpSUJ7I7mLYBKOCmB";
/// aiproviders.py:99-102
pub const COPILOT_USER: &str = "https://api.github.com/copilot_internal/user";
pub const COPILOT_EDITOR: &str = "vscode/1.95.0";
/// aiproviders.py:110-112 — key travels in the BODY, no Authorization header.
pub const COGNITION_STATUS: &str =
    "https://server.codeium.com/exa.seat_management_pb.SeatManagementService/GetUserStatus";
/// aiproviders.py:123
pub const KIMI_USAGE: &str = "https://api.kimi.com/coding/v1/usages";
/// aiproviders.py:129
pub const CLINE_USAGE: &str = "https://api.cline.bot/api/v1/users/me/plan/usage-limits";

/// The eight vendors with an adapter (aiproviders.py:1643-1666).
pub const ADAPTER_IDS: [&str; 8] = [
    "claude", "codex", "cursor", "copilot", "windsurf", "devin", "kimi", "cline",
];

fn adapter_error(t: &str) -> Dict {
    err(format!("adapter error ({t})"))
}

fn no_cred() -> Dict {
    err("no credential")
}

/// `"Bearer " + value`: a non-string raises TypeError in Python.
fn prefixed(prefix: &str, v: &Value) -> AdResult<String> {
    match v {
        Value::String(s) => Ok(format!("{prefix}{s}")),
        _ => Err("TypeError"),
    }
}

fn h(k: &'static str, v: impl Into<String>) -> (&'static str, String) {
    (k, v.into())
}

fn into_dict(r: AdResult<Dict>) -> Dict {
    r.unwrap_or_else(adapter_error)
}

// ------------------------------------------------------------ claude

/// aiproviders.py:867-876: the usage request, or the early error dict.
pub fn claude_usage_request(cred: &Value) -> Result<Request, Dict> {
    let o = claude_oauth(cred)
        .filter(|o| !o.is_empty())
        .ok_or_else(no_cred)?;
    let at = o
        .get("accessToken")
        .filter(|v| truthy(v))
        .ok_or_else(no_cred)?;
    let auth = prefixed("Bearer ", at).map_err(adapter_error)?;
    Ok(Request::new(
        CLAUDE_USAGE,
        &[
            h("Authorization", auth),
            h("anthropic-beta", "oauth-2025-04-20"),
            h("User-Agent", CLAUDE_UA),
            h("Accept", "application/json"),
        ],
        None,
    ))
}

/// Python `a > b` for the JSON scalars a vendor can send.
fn py_gt(a: &Value, b: &Value) -> AdResult<bool> {
    let n = |v: &Value| match v {
        Value::Bool(x) => Some(if *x { 1.0 } else { 0.0 }),
        Value::Number(x) => x.as_f64(),
        _ => None,
    };
    match (a, b) {
        (Value::String(x), Value::String(y)) => Ok(x > y),
        _ => match (n(a), n(b)) {
            (Some(x), Some(y)) => Ok(x > y),
            _ => Err("TypeError"),
        },
    }
}

/// Iterating `x or []` in Python: list items; strings/dicts yield non-dict
/// items (skipped by every caller); numbers raise TypeError.
fn iter_items(v: Option<&Value>) -> AdResult<Vec<&Value>> {
    match v {
        Some(Value::Array(a)) => Ok(a.iter().collect()),
        Some(x) if !truthy(x) => Ok(Vec::new()),
        None => Ok(Vec::new()),
        Some(Value::String(_)) | Some(Value::Object(_)) => Ok(Vec::new()),
        Some(_) => Err("TypeError"),
    }
}

/// aiproviders.py:877-912: claude usage response -> usage dict.
pub fn claude_usage_parse(r: &HttpReply, now: f64) -> Dict {
    if let Some(e) = oauth_usage_error(r, now) {
        return e;
    }
    into_dict(claude_shape(r.obj().unwrap_or(&Dict::new())))
}

fn claude_shape(p: &Dict) -> AdResult<Dict> {
    let fh = or_obj(p.get("five_hour"))?;
    let sd = or_obj(p.get("seven_day"))?;
    let g = |o: Option<&Dict>, k: &str| obj_get(o, k).cloned().unwrap_or(Value::Null);
    let mut out = Dict::new();
    out.insert("provider".into(), json!("claude"));
    out.insert("session_pct".into(), g(fh, "utilization"));
    out.insert("session_reset".into(), g(fh, "resets_at"));
    out.insert("week_pct".into(), g(sd, "utilization"));
    out.insert("week_reset".into(), g(sd, "resets_at"));
    out.insert(
        "extra_usage".into(),
        p.get("extra_usage").cloned().unwrap_or(Value::Null),
    );
    // `limits` order is not contractual: pick weekly_scoped, prefer the
    // active one, ties go to the highest utilisation.
    let mut best: Option<(Value, Value, Value)> = None;
    for lim in iter_items(p.get("limits"))? {
        let Some(lim) = lim.as_object() else { continue };
        if lim.get("kind") != Some(&json!("weekly_scoped")) {
            continue;
        }
        let pct = match lim.get("percent") {
            None | Some(Value::Null) => continue,
            Some(v) => v.clone(),
        };
        let scope = or_obj(lim.get("scope"))?;
        let model = or_obj(obj_get(scope, "model"))?;
        let name = obj_get(model, "display_name")
            .filter(|v| truthy(v))
            .cloned()
            .unwrap_or(json!("model"));
        let take = match &best {
            None => true,
            Some(b) => truthy_opt(lim.get("is_active")) || py_gt(&pct, &b.1)?,
        };
        if take {
            best = Some((
                name,
                pct,
                lim.get("resets_at").cloned().unwrap_or(Value::Null),
            ));
        }
    }
    if let Some((n, p, r)) = best {
        out.insert("model_name".into(), n);
        out.insert("model_pct".into(), p);
        out.insert("model_reset".into(), r);
    }
    Ok(out)
}

/// aiproviders.py:915-933: refresh request, or the reason no request is sent.
pub fn claude_refresh_request(cred: &Value) -> Result<Request, String> {
    let o = claude_oauth(cred)
        .filter(|o| !o.is_empty())
        .ok_or("no credential")?;
    // Gutted logged-out file: say "login expired" without spending a request.
    let rt = o
        .get("refreshToken")
        .filter(|v| truthy(v))
        .ok_or("login expired")?;
    let body =
        json!({"grant_type": "refresh_token", "refresh_token": rt, "client_id": CLAUDE_CLIENT});
    Ok(Request::new(
        CLAUDE_TOKEN,
        &[
            h("Content-Type", "application/json"),
            h("Accept", "application/json"),
            h("User-Agent", CLAUDE_UA),
        ],
        Some(py_dumps(&body)),
    ))
}

/// Python `float(v)` raising like CPython.
fn float_raise(v: &Value) -> AdResult<f64> {
    match v {
        Value::Bool(b) => Ok(if *b { 1.0 } else { 0.0 }),
        Value::Number(n) => n.as_f64().ok_or("ValueError"),
        Value::String(s) => {
            let t = s.trim().to_ascii_lowercase();
            match t.as_str() {
                "nan" | "+nan" | "-nan" => Ok(f64::NAN),
                "inf" | "+inf" | "infinity" | "+infinity" => Ok(f64::INFINITY),
                "-inf" | "-infinity" => Ok(f64::NEG_INFINITY),
                _ => t.parse::<f64>().map_err(|_| "ValueError"),
            }
        }
        _ => Err("TypeError"),
    }
}

/// Python `int(x)` on a float.
fn int_raise(x: f64) -> AdResult<i64> {
    if x.is_nan() {
        return Err("ValueError");
    }
    if x.is_infinite() || x.abs() >= 9.2e18 {
        return Err("OverflowError");
    }
    Ok(x.trunc() as i64)
}

fn success_body(r: &HttpReply) -> Option<&Dict> {
    r.obj()
        .filter(|p| r.status == 200 && truthy_opt(p.get("access_token")))
}

type Refreshed = (Option<Value>, Option<String>);

/// aiproviders.py:934-950: response -> WHOLE credential deep copy with the
/// rotated refresh token, or the classified failure reason.
pub fn claude_refresh_parse(cred: &Value, r: &HttpReply, now: f64) -> Refreshed {
    let Some(p) = success_body(r) else {
        return (None, Some(crate::http::classify(r.status, &r.raw)));
    };
    match claude_apply(cred, p, now) {
        Ok(v) => (Some(v), None),
        Err(t) => (None, Some(format!("adapter error ({t})"))),
    }
}

fn claude_apply(cred: &Value, p: &Dict, now: f64) -> AdResult<Value> {
    let mut new = cred.clone();
    let n = new
        .get_mut("claudeAiOauth")
        .and_then(Value::as_object_mut)
        .ok_or("TypeError")?;
    n.insert("accessToken".into(), p["access_token"].clone());
    if let Some(rt) = p.get("refresh_token").filter(|v| truthy(v)) {
        n.insert("refreshToken".into(), rt.clone());
    }
    if let Some(ei) = p.get("expires_in").filter(|v| truthy(v)) {
        let secs = float_raise(ei)?;
        n.insert("expiresAt".into(), json!(int_raise((now + secs) * 1000.0)?));
    }
    if let Some(sc) = p.get("scope").filter(|v| truthy(v)) {
        let s = sc.as_str().ok_or("AttributeError")?;
        n.insert(
            "scopes".into(),
            json!(s.split_whitespace().collect::<Vec<_>>()),
        );
    }
    Ok(new)
}

// ------------------------------------------------------------ codex

/// aiproviders.py:954-966
pub fn codex_usage_request(cred: &Value) -> Result<Request, Dict> {
    let t = codex_tokens(cred)
        .filter(|t| !t.is_empty())
        .ok_or_else(no_cred)?;
    let at = t
        .get("access_token")
        .filter(|v| truthy(v))
        .ok_or_else(no_cred)?;
    let mut hs = vec![
        h(
            "Authorization",
            prefixed("Bearer ", at).map_err(adapter_error)?,
        ),
        h("originator", "codex_cli_rs"),
        h("User-Agent", CODEX_UA),
        h("Accept", "application/json"),
    ];
    if let Some(a) = t.get("account_id").filter(|v| truthy(v)) {
        hs.push(h("chatgpt-account-id", py_str(a)));
    }
    Ok(Request::new(CODEX_USAGE, &hs, None))
}

/// aiproviders.py:967-992. Windows are slotted by declared LENGTH
/// (<= 86400 s -> session, else week), never by primary/secondary position.
pub fn codex_usage_parse(r: &HttpReply, now: f64) -> Dict {
    if let Some(e) = oauth_usage_error(r, now) {
        return e;
    }
    into_dict(codex_shape(r.obj().unwrap_or(&Dict::new())))
}

fn codex_shape(p: &Dict) -> AdResult<Dict> {
    let rl = or_obj(p.get("rate_limit"))?;
    let plan = match p.get("plan_type").filter(|v| truthy(v)) {
        None => Value::Null,
        Some(Value::String(s)) => json!(s.to_uppercase()),
        Some(_) => return Err("AttributeError"),
    };
    let credits = or_obj(p.get("credits"))?;
    let mut out = Dict::new();
    out.insert("provider".into(), json!("codex"));
    out.insert("plan".into(), plan);
    out.insert(
        "credits".into(),
        obj_get(credits, "balance").cloned().unwrap_or(Value::Null),
    );
    out.insert(
        "limit_reached".into(),
        obj_get(rl, "limit_reached").cloned().unwrap_or(Value::Null),
    );
    for key in ["primary_window", "secondary_window"] {
        let w = match obj_get(rl, key) {
            Some(Value::Object(w)) if !w.is_empty() => w,
            _ => continue,
        };
        let secs = w
            .get("limit_window_seconds")
            .filter(|v| truthy(v))
            .cloned()
            .unwrap_or(json!(0));
        let short = match &secs {
            Value::Number(n) => n.as_f64().is_some_and(|f| f != 0.0 && f <= 86400.0),
            Value::Bool(b) => *b, // True <= 86400
            Value::Null => false,
            v if !truthy(v) => false,
            _ => return Err("TypeError"),
        };
        let slot = if short { "session" } else { "week" };
        out.insert(
            format!("{slot}_pct"),
            w.get("used_percent").cloned().unwrap_or(Value::Null),
        );
        out.insert(
            format!("{slot}_reset"),
            w.get("reset_at").cloned().unwrap_or(Value::Null),
        );
        out.insert(format!("{slot}_window"), secs);
    }
    Ok(out)
}

/// aiproviders.py:995-1020. Honours `earliest_refresh_at` (epoch or ISO):
/// refreshing early is throttled provider-side, so no request is sent.
pub fn codex_refresh_request(cred: &Value, now: f64) -> Result<Request, String> {
    let t = codex_tokens(cred)
        .filter(|t| !t.is_empty())
        .ok_or("no credential")?;
    let rt = t
        .get("refresh_token")
        .filter(|v| truthy(v))
        .ok_or("login expired")?;
    let ear = t.get("earliest_refresh_at");
    if let Some(ts) = parse_ts(ear)
        && ts != 0.0
        && ts > now
    {
        return Err(format!(
            "too soon (earliest refresh {})",
            py_str(ear.unwrap_or(&Value::Null))
        ));
    }
    let body = json!({"grant_type": "refresh_token", "refresh_token": rt, "client_id": CODEX_CLIENT,
                      "scope": "openid profile email"});
    Ok(Request::new(
        CODEX_TOKEN,
        &[
            h("Content-Type", "application/json"),
            h("Accept", "application/json"),
            h("User-Agent", CODEX_UA),
        ],
        Some(py_dumps(&body)),
    ))
}

/// aiproviders.py:1021-1032
pub fn codex_refresh_parse(cred: &Value, r: &HttpReply) -> Refreshed {
    let Some(p) = success_body(r) else {
        return (None, Some(crate::http::classify(r.status, &r.raw)));
    };
    let mut new = cred.clone();
    let Some(n) = new.get_mut("tokens").and_then(Value::as_object_mut) else {
        return (None, Some("adapter error (TypeError)".into()));
    };
    n.insert("access_token".into(), p["access_token"].clone());
    for k in ["refresh_token", "id_token", "earliest_refresh_at"] {
        if let Some(v) = p.get(k).filter(|v| truthy(v)) {
            n.insert(k.into(), v.clone());
        }
    }
    (Some(new), None)
}

// ------------------------------------------------------------ cursor

fn cursor_token(cred: &Value) -> Option<&str> {
    token(
        vendor_cred(cred, &["cursor", "cursorAuth"]),
        &["accessToken", "access_token", "token"],
    )
}

/// aiproviders.py:1178-1195 `_cursor_user_id`: second `|` field of `sub`.
pub fn cursor_user_id(tok: &str) -> Option<String> {
    let p = jwt_payload(Some(&json!(tok)))?;
    let sub = p.as_object()?.get("sub")?.as_str()?;
    if !sub.contains('|') {
        return None;
    }
    let id = sub.split('|').nth(1)?;
    (!id.is_empty()).then(|| id.to_string())
}

/// aiproviders.py:1245-1251: the Connect RPC request.
pub fn cursor_rpc_request(cred: &Value) -> Result<Request, Dict> {
    let tok = cursor_token(cred).ok_or_else(no_cred)?;
    Ok(Request::new(
        CURSOR_RPC,
        &[
            h("Authorization", format!("Bearer {tok}")),
            h("Content-Type", "application/json"),
            h("Connect-Protocol-Version", "1"),
            h("Accept", "application/json"),
            h("User-Agent", WIDGET_UA),
        ],
        Some(b"{}".to_vec()),
    ))
}

/// aiproviders.py:1272-1284: the REST fallback (None when no user id).
/// Cookie is `<uid>%3A%3A<jwt>`, built by hand.
pub fn cursor_rest_request(cred: &Value) -> Option<Request> {
    let tok = cursor_token(cred)?;
    let uid = cursor_user_id(tok)?;
    let url = format!("{CURSOR_REST}?{}", urlencode1("user", &uid));
    Some(Request::new(
        url,
        &[
            h(
                "Cookie",
                format!("WorkosCursorSessionToken={}%3A%3A{tok}", quote(&uid)),
            ),
            h("Accept", "application/json"),
            h("User-Agent", WIDGET_UA),
        ],
        None,
    ))
}

/// aiproviders.py:1198-1237 `_cursor_shape`: flagship pool = largest cap;
/// `startOfMonth` is an anchor, never turned into a reset.
pub fn cursor_shape(p: Option<&Value>) -> Option<Dict> {
    let p = p?.as_object()?;
    let mut best: Option<(&String, f64, Option<f64>)> = None;
    for (name, v) in p {
        let Some(v) = v.as_object() else { continue };
        let Some(used) = num(get_dflt(v, "numRequests", "num_requests")) else {
            continue;
        };
        let lim = num(get_dflt(v, "maxRequestUsage", "max_request_usage"));
        if best
            .as_ref()
            .is_none_or(|b| lim.unwrap_or(0.0) > b.2.unwrap_or(0.0))
        {
            best = Some((name, used, lim));
        }
    }
    let (name, used, lim) = best?;
    let mut out = Dict::new();
    out.insert("provider".into(), json!("cursor"));
    out.insert("model_name".into(), json!(name));
    out.insert("month_pct".into(), ofv(pct_of_f(Some(used), lim)));
    out.insert("month_used".into(), fv(used));
    out.insert("month_limit".into(), ofv(lim));
    let anchor = p
        .get("startOfMonth")
        .filter(|v| truthy(v))
        .or_else(|| p.get("start_of_month").filter(|v| truthy(v)));
    if let Some(a) = anchor {
        out.insert("month_start".into(), a.clone());
    }
    Some(out)
}

/// aiproviders.py:1240-1292: RPC first, REST once, never after a
/// rate limit / WAF / region block.
pub fn cursor_usage(cred: &Value, http: &dyn AiHttp, now: f64) -> Dict {
    let req = match cursor_rpc_request(cred) {
        Ok(r) => r,
        Err(e) => return e,
    };
    let r = req.send(http);
    if r.status == 200
        && let Some(mut out) = cursor_shape(r.json.as_ref())
    {
        out.insert("source".into(), json!("rpc"));
        return out;
    }
    if r.status == 0 {
        return crate::http::flagged(err("offline"), &r, now);
    }
    let rpc_err = usage_http_error(&r, now);
    if let Some(e) = &rpc_err
        && ["rate_limited", "blocked_html", "geo_blocked"]
            .iter()
            .any(|k| truthy_opt(e.get(*k)))
    {
        return e.clone();
    }
    let Some(rest) = cursor_rest_request(cred) else {
        return rpc_err.unwrap_or_else(|| err("unrecognised response"));
    };
    let r2 = rest.send(http);
    if let Some(e) = usage_http_error(&r2, now) {
        return e;
    }
    match cursor_shape(r2.json.as_ref()) {
        Some(mut out) => {
            out.insert("source".into(), json!("rest"));
            out
        }
        None => err("unrecognised response"),
    }
}

/// aiproviders.py:1295-1311
pub fn cursor_refresh_request(cred: &Value) -> Result<Request, String> {
    let o = vendor_cred(cred, &["cursor", "cursorAuth"])
        .filter(|o| !o.is_empty())
        .ok_or("no credential")?;
    let rt = token(Some(o), &["refreshToken", "refresh_token"]).ok_or("login expired")?;
    let body =
        json!({"grant_type": "refresh_token", "client_id": CURSOR_CLIENT, "refresh_token": rt});
    Ok(Request::new(
        CURSOR_TOKEN,
        &[
            h("Content-Type", "application/json"),
            h("Accept", "application/json"),
            h("User-Agent", WIDGET_UA),
        ],
        Some(py_dumps(&body)),
    ))
}

/// aiproviders.py:1312-1324: whole credential back, in its arrival shape.
pub fn cursor_refresh_parse(cred: &Value, r: &HttpReply) -> Refreshed {
    let Some(p) = success_body(r) else {
        return (None, Some(crate::http::classify(r.status, &r.raw)));
    };
    let mut new = cred.clone();
    let key = ["cursor", "cursorAuth"]
        .into_iter()
        .find(|k| new.get(*k).is_some_and(Value::is_object));
    let n = match key {
        Some(k) => new.get_mut(k),
        None => Some(&mut new),
    };
    let Some(n) = n.and_then(Value::as_object_mut) else {
        return (None, Some("adapter error (TypeError)".into()));
    };
    n.insert("accessToken".into(), p["access_token"].clone());
    if let Some(rt) = p.get("refresh_token").filter(|v| truthy(v)) {
        n.insert("refreshToken".into(), rt.clone());
    }
    (Some(new), None)
}

// ------------------------------------------------------------ copilot

/// aiproviders.py:1386-1398. `token <oauth>`, NOT Bearer.
pub fn copilot_usage_request(cred: &Value) -> Result<Request, Dict> {
    let o = vendor_cred(cred, &["copilotAuth", "copilot", "github"]);
    let tok =
        token(o, &["oauth_token", "token", "access_token", "accessToken"]).ok_or_else(no_cred)?;
    Ok(Request::new(
        COPILOT_USER,
        &[
            h("Authorization", format!("token {tok}")),
            h("Accept", "application/json"),
            h("Editor-Version", COPILOT_EDITOR),
            h("User-Agent", WIDGET_UA),
        ],
        None,
    ))
}

fn pool(unlimited: bool, pct: Option<f64>, used: Option<f64>, limit: Option<f64>) -> Value {
    if unlimited {
        return json!({"unlimited": true, "pct": null});
    }
    json!({"unlimited": false, "pct": ofv(pct), "used": ofv(used), "limit": ofv(limit)})
}

/// aiproviders.py:1328-1353 paid seat pools.
fn copilot_pools_paid(snaps: &Dict) -> Dict {
    let mut pools = Dict::new();
    for name in ["premium_interactions", "chat", "completions"] {
        let Some(Value::Object(s)) = snaps.get(name) else {
            continue;
        };
        if truthy_opt(s.get("unlimited")) {
            pools.insert(name.into(), pool(true, None, None, None));
            continue;
        }
        let (ent, rem) = (num(s.get("entitlement")), num(s.get("remaining")));
        let pct = if !matches!(s.get("percent_remaining"), None | Some(Value::Null)) {
            let r = num(s.get("percent_remaining"))
                .filter(|r| *r != 0.0)
                .unwrap_or(0.0);
            clamp_pct(Some(&fv(100.0 - r)))
        } else {
            match (ent, rem) {
                (Some(e), Some(r)) => pct_of_f(Some(e - r), Some(e)),
                _ => None,
            }
        };
        let used = ent.zip(rem).map(|(e, r)| e - r);
        pools.insert(name.into(), pool(false, pct, used, ent));
    }
    pools
}

/// aiproviders.py:1356-1383 free tier: `monthly_quotas` allowance,
/// `limited_user_quotas` = what is LEFT.
fn copilot_pools_free(p: &Dict) -> Dict {
    let mut pools = Dict::new();
    let Some(Value::Object(monthly)) = p.get("monthly_quotas") else {
        return pools;
    };
    let left = p.get("limited_user_quotas").and_then(Value::as_object);
    for name in ["chat", "completions"] {
        let ent = num(monthly.get(name));
        let rem = left.and_then(|l| num(l.get(name)));
        if ent.is_none() && rem.is_none() {
            continue;
        }
        let both = ent.zip(rem);
        pools.insert(
            name.into(),
            pool(
                false,
                both.and_then(|(e, r)| pct_of_f(Some(e - r), Some(e))),
                both.map(|(e, r)| e - r),
                ent,
            ),
        );
    }
    pools
}

/// aiproviders.py:1399-1428
pub fn copilot_usage_parse(r: &HttpReply, now: f64) -> Dict {
    if let Some(e) = usage_http_error(r, now) {
        return e;
    }
    let empty = Dict::new();
    let p = r.obj().unwrap_or(&empty);
    let (pools, tier, reset) = match p.get("quota_snapshots") {
        Some(Value::Object(s)) if !s.is_empty() => {
            (copilot_pools_paid(s), "paid", p.get("quota_reset_date"))
        }
        _ => (
            copilot_pools_free(p),
            "free",
            p.get("limited_user_reset_date"),
        ),
    };
    if pools.is_empty() {
        return err("unrecognised response");
    }
    let mut out = Dict::new();
    out.insert("provider".into(), json!("copilot"));
    out.insert("tier".into(), json!(tier));
    out.insert("pools".into(), Value::Object(pools.clone()));
    if let Some(plan) = p.get("copilot_plan").filter(|v| truthy(v)) {
        out.insert("plan".into(), json!(py_str(plan).to_uppercase()));
    }
    for name in ["premium_interactions", "chat", "completions"] {
        let Some(pl) = pools.get(name).and_then(Value::as_object) else {
            continue;
        };
        if matches!(pl.get("pct"), None | Some(Value::Null)) {
            continue;
        }
        out.insert("month_pct".into(), pl["pct"].clone());
        out.insert(
            "month_used".into(),
            pl.get("used").cloned().unwrap_or(Value::Null),
        );
        out.insert(
            "month_limit".into(),
            pl.get("limit").cloned().unwrap_or(Value::Null),
        );
        out.insert("month_pool".into(), json!(name));
        break;
    }
    if let Some(rs) = reset.filter(|v| truthy(v)) {
        out.insert("month_reset".into(), rs.clone());
    }
    out
}

// ------------------------------------------------------------ windsurf / devin

fn cognition_wrappers(pid: &str) -> &'static [&'static str] {
    if pid == "devin" {
        &["devin", "cognition"]
    } else {
        &["windsurf", "codeium"]
    }
}

pub(crate) fn cognition_key<'a>(cred: &'a Value, pid: &str) -> Option<&'a str> {
    token(
        vendor_cred(cred, cognition_wrappers(pid)),
        &["apiKey", "api_key", "token", "access_token", "accessToken"],
    )
}

/// aiproviders.py:1432-1451. pid is `windsurf` or `devin` (ideName = pid).
pub fn cognition_usage_request(cred: &Value, pid: &str) -> Result<Request, Dict> {
    let key = cognition_key(cred, pid).ok_or_else(no_cred)?;
    let body = json!({"metadata": {"apiKey": key, "ideName": pid, "ideVersion": "1.0.0"}});
    Ok(Request::new(
        COGNITION_STATUS,
        &[
            h("Content-Type", "application/json"),
            h("Connect-Protocol-Version", "1"),
            h("Accept", "application/json"),
            h("User-Agent", WIDGET_UA),
        ],
        Some(py_dumps(&body)),
    ))
}

/// aiproviders.py:1452-1501. Percentages are REMAINING (100 - x = used);
/// proto3 omits zeros, so an absent pct with a populated sibling = 100% used.
pub fn cognition_usage_parse(r: &HttpReply, pid: &str, now: f64) -> Dict {
    if let Some(e) = usage_http_error(r, now) {
        return e;
    }
    let Some(Value::Object(ps)) = r.obj().and_then(|p| p.get("planStatus")) else {
        return err("unrecognised response");
    };
    if ps.is_empty() {
        return err("unrecognised response");
    }
    let consumed = |key: &str, anchor: &dyn Fn(&str) -> bool| -> Option<f64> {
        if ps.contains_key(key) {
            return num(ps.get(key)).and_then(|rem| clamp_pct(Some(&fv(100.0 - rem))));
        }
        ps.keys().any(|k| anchor(k)).then_some(100.0)
    };
    let mut out = Dict::new();
    out.insert("provider".into(), json!(pid));
    if let Some(s) = consumed("dailyQuotaRemainingPercent", &|k| {
        k == "dailyQuotaResetAtUnix"
    }) {
        out.insert("session_pct".into(), fv(s));
    }
    if let Some(rs) = num(ps.get("dailyQuotaResetAtUnix")).filter(|v| *v != 0.0) {
        out.insert("session_reset".into(), fv(rs));
    }
    if let Some(w) = consumed("weeklyQuotaRemainingPercent", &|k| {
        k != "weeklyQuotaRemainingPercent"
    }) {
        out.insert("week_pct".into(), fv(w));
    }
    if let Some(m) = num(ps.get("overageBalanceMicros")) {
        out.insert("overage_usd".into(), fv(round2(m / 1_000_000.0)));
    }
    if out.len() == 1 {
        return err("unrecognised response");
    }
    out
}

// ------------------------------------------------------------ kimi

/// aiproviders.py:1519-1524
pub const KIMI_WINDOWS: [(&str, &str); 10] = [
    ("five_hour", "session"),
    ("fivehour", "session"),
    ("5h", "session"),
    ("five_hourly", "session"),
    ("session", "session"),
    ("weekly", "week"),
    ("week", "week"),
    ("seven_day", "week"),
    ("monthly", "month"),
    ("month", "month"),
];

fn kimi_slot(name: &Value) -> Option<&'static str> {
    let n = py_str(name).to_lowercase().replace('-', "_");
    KIMI_WINDOWS.iter().find(|(k, _)| *k == n).map(|(_, s)| *s)
}

/// aiproviders.py:1527-1547 — dict (window -> row) or list (row names itself).
fn kimi_window_rows(usages: Option<&Value>) -> Vec<(&'static str, &Dict)> {
    let mut out = Vec::new();
    match usages {
        Some(Value::Object(m)) => {
            for (name, row) in m {
                if let (Some(slot), Some(row)) = (kimi_slot(&json!(name)), row.as_object()) {
                    out.push((slot, row));
                }
            }
        }
        Some(Value::Array(a)) => {
            for row in a {
                let Some(row) = row.as_object() else { continue };
                let name = ["window", "type", "name"]
                    .iter()
                    .find_map(|k| row.get(*k).filter(|v| truthy(v)))
                    .or_else(|| row.get("name"))
                    .cloned()
                    .unwrap_or(Value::Null);
                if let Some(slot) = kimi_slot(&name) {
                    out.push((slot, row));
                }
            }
        }
        _ => {}
    }
    out
}

/// aiproviders.py:1550-1564. Device-id header deliberately omitted.
pub fn kimi_usage_request(cred: &Value) -> Result<Request, Dict> {
    let tok = token(
        kimi_cred(cred),
        &["access_token", "accessToken", "token", "apiKey"],
    )
    .ok_or_else(no_cred)?;
    Ok(Request::new(
        KIMI_USAGE,
        &[
            h("Authorization", format!("Bearer {tok}")),
            h("Accept", "application/json"),
            h("x-msh-platform", "cli"),
            h("User-Agent", WIDGET_UA),
        ],
        None,
    ))
}

/// aiproviders.py:1565-1596. Ratio generation (0..1) first, legacy count
/// generation second; an unreported window stays ABSENT, never 0.
pub fn kimi_usage_parse(r: &HttpReply, now: f64) -> Dict {
    if let Some(e) = usage_http_error(r, now) {
        return e;
    }
    let empty = Dict::new();
    let p = r.obj().unwrap_or(&empty);
    let mut usages = p.get("usages");
    if matches!(usages, None | Some(Value::Null))
        && let Some(Value::Object(d)) = p.get("data")
    {
        usages = d.get("usages");
    }
    let mut out = Dict::new();
    out.insert("provider".into(), json!("kimi"));
    for (slot, row) in kimi_window_rows(usages) {
        let mut pct = ["ratio", "usage_ratio", "used_ratio", "usedRatio"]
            .iter()
            .find_map(|k| num(row.get(*k)))
            .map(|r| (r * 100.0).clamp(0.0, 100.0));
        if pct.is_none() {
            pct = pct_of(
                get_dflt(row, "used", "usage"),
                get_dflt(row, "limit", "quota"),
            );
        }
        let Some(pct) = pct else { continue };
        out.insert(format!("{slot}_pct"), fv(pct));
        let reset = ["reset_at", "resetAt", "reset_time", "refresh_at"]
            .iter()
            .find_map(|k| row.get(*k).filter(|v| truthy(v)));
        if let Some(rs) = reset {
            out.insert(format!("{slot}_reset"), rs.clone());
        }
    }
    if out.len() == 1 {
        return err("unrecognised response");
    }
    out
}

// ------------------------------------------------------------ cline

/// aiproviders.py:1600-1601
pub const CLINE_WINDOWS: [(&str, &str); 3] = [
    ("five_hour", "session"),
    ("weekly", "week"),
    ("monthly", "month"),
];

pub(crate) fn cline_token(cred: &Value) -> Option<&str> {
    token(
        vendor_cred(cred, &["cline"]),
        &["token", "access_token", "accessToken", "apiKey"],
    )
}

/// aiproviders.py:1604-1613
pub fn cline_usage_request(cred: &Value) -> Result<Request, Dict> {
    let tok = cline_token(cred).ok_or_else(no_cred)?;
    Ok(Request::new(
        CLINE_USAGE,
        &[
            h("Authorization", format!("Bearer {tok}")),
            h("Accept", "application/json"),
            h("User-Agent", WIDGET_UA),
        ],
        None,
    ))
}

/// aiproviders.py:1614-1640. `resetsAt` is nullable: the clock is dropped,
/// the percentage kept.
pub fn cline_usage_parse(r: &HttpReply, now: f64) -> Dict {
    if let Some(e) = usage_http_error(r, now) {
        return e;
    }
    let empty = Dict::new();
    let p = r.obj().unwrap_or(&empty);
    let limits = match p.get("data") {
        Some(Value::Object(d)) => d.get("limits"),
        _ => None,
    };
    let (Some(Value::Array(limits)), false) =
        (limits, p.get("success") == Some(&Value::Bool(false)))
    else {
        return err("unrecognised response");
    };
    let mut out = Dict::new();
    out.insert("provider".into(), json!("cline"));
    for row in limits {
        let Some(row) = row.as_object() else { continue };
        let t = row
            .get("type")
            .filter(|v| truthy(v))
            .map(|v| py_str(v).to_lowercase())
            .unwrap_or_default();
        let Some(slot) = CLINE_WINDOWS.iter().find(|(k, _)| *k == t).map(|(_, s)| *s) else {
            continue;
        };
        let Some(pct) = clamp_pct(row.get("percentUsed")) else {
            continue;
        };
        out.insert(format!("{slot}_pct"), fv(pct));
        if let Some(rs) = row.get("resetsAt").filter(|v| truthy(v)) {
            out.insert(format!("{slot}_reset"), rs.clone());
        }
    }
    if out.len() == 1 {
        return err("unrecognised response");
    }
    out
}

// ------------------------------------------------------------ dispatch

fn send_parse(
    req: Result<Request, Dict>,
    http: &dyn AiHttp,
    parse: impl FnOnce(&HttpReply) -> Dict,
) -> Dict {
    match req {
        Ok(r) => parse(&r.send(http)),
        Err(e) => e,
    }
}

fn usage_inner(pid: &str, cred: &Value, http: &dyn AiHttp, now: f64) -> Dict {
    match pid {
        "claude" => send_parse(claude_usage_request(cred), http, |r| {
            claude_usage_parse(r, now)
        }),
        "codex" => send_parse(codex_usage_request(cred), http, |r| {
            codex_usage_parse(r, now)
        }),
        "cursor" => cursor_usage(cred, http, now),
        "copilot" => send_parse(copilot_usage_request(cred), http, |r| {
            copilot_usage_parse(r, now)
        }),
        "windsurf" | "devin" => send_parse(cognition_usage_request(cred, pid), http, |r| {
            cognition_usage_parse(r, pid, now)
        }),
        "kimi" => send_parse(kimi_usage_request(cred), http, |r| kimi_usage_parse(r, now)),
        "cline" => send_parse(cline_usage_request(cred), http, |r| {
            cline_usage_parse(r, now)
        }),
        _ => err(if provider(pid).is_some() {
            NOT_SUPPORTED
        } else {
            UNKNOWN_PROVIDER
        }),
    }
}

/// aiproviders.py:1959-1979 `fetch_usage` at an explicit clock. Always a
/// dict: every path is total by construction (Python's `adapter error
/// (<Type>)` arm is reproduced where CPython would have raised). The release
/// profile is `panic = "abort"`, so the transport must not panic.
pub fn fetch_usage_at(provider_id: &str, cred: &Value, http: &dyn AiHttp, now: f64) -> Dict {
    usage_inner(provider_id, cred, http, now)
}

/// aiproviders.py:1959 `fetch_usage` against the system clock.
pub fn fetch_usage(provider_id: &str, cred: &Value, http: &dyn AiHttp) -> Dict {
    fetch_usage_at(provider_id, cred, http, nw_core::now_epoch())
}

fn refresh_with(
    req: Result<Request, String>,
    http: &dyn AiHttp,
    parse: impl FnOnce(&HttpReply) -> Refreshed,
) -> Refreshed {
    match req {
        Ok(r) => parse(&r.send(http)),
        Err(why) => (None, Some(why)),
    }
}

fn refresh_inner(pid: &str, cred: &Value, http: &dyn AiHttp, now: f64) -> Refreshed {
    match pid {
        "claude" => refresh_with(claude_refresh_request(cred), http, |r| {
            claude_refresh_parse(cred, r, now)
        }),
        "codex" => refresh_with(codex_refresh_request(cred, now), http, |r| {
            codex_refresh_parse(cred, r)
        }),
        "cursor" => refresh_with(cursor_refresh_request(cred), http, |r| {
            cursor_refresh_parse(cred, r)
        }),
        // Long-lived tokens: say so instead of faking a success (1647-1665).
        "copilot" | "windsurf" | "devin" | "cline" => (None, Some("token does not expire".into())),
        // Kimi's refresh endpoint was never read from a primary source.
        "kimi" => (None, Some("refresh endpoint not verified".into())),
        _ => (
            None,
            Some(
                if provider(pid).is_some() {
                    NOT_SUPPORTED
                } else {
                    UNKNOWN_PROVIDER
                }
                .into(),
            ),
        ),
    }
}

/// aiproviders.py:1982-1997 `refresh_cred` at an explicit clock:
/// `(new_credential, reason)`. The new credential is the COMPLETE object in
/// the shape it arrived in, refresh token rotated (F3 §10 invariant 5).
pub fn refresh_cred_at(provider_id: &str, cred: &Value, http: &dyn AiHttp, now: f64) -> Refreshed {
    refresh_inner(provider_id, cred, http, now)
}

/// aiproviders.py:1982 `refresh_cred` against the system clock.
pub fn refresh_cred(provider_id: &str, cred: &Value, http: &dyn AiHttp) -> Refreshed {
    refresh_cred_at(provider_id, cred, http, nw_core::now_epoch())
}
