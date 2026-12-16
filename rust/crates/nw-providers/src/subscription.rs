//! Subscription (plan) dates (aiproviders.py:1669-1955, 2000-2026; F3 §2.7).
//!
//! A plan date is a billing fact: token expiry, quota resets and account
//! creation never feed this path. Results carry fixed strings only, so
//! nothing from a credential or response body leaks. At most ONE request.

use crate::creds::{codex_tokens, token, vendor_cred};
use crate::http::{AiHttp, HttpReply, Request, failure_flags};
use crate::py::{
    Dict, parse_iso_date, parse_iso_datetime, py_dumps, truthy_opt, unix_of, urlencode1,
};
use crate::registry::provider;
use crate::usage::{CODEX_UA, COGNITION_STATUS, WIDGET_UA, cline_token, cognition_key};
use serde_json::{Value, json};

/// aiproviders.py:132-133
pub const CODEX_SUBSCRIPTIONS: &str = "https://chatgpt.com/backend-api/subscriptions";
pub const CLINE_PLAN: &str = "https://api.cline.bot/api/v1/users/me/plan";
/// aiproviders.py:1673-1677
pub const SUB_MIN_TS: f64 = 946684800.0;
pub const SUB_MAX_TS: f64 = 4102444800.0;
pub const SUB_NONE: &str = "none";
pub const SUB_CODEX: &str = "codex:backend-api/subscriptions";
pub const SUB_CLINE: &str = "cline:users/me/plan";
/// aiproviders.py:1800-1803
pub const GLM_SUBSCRIPTIONS: [(&str, &str); 2] = [
    ("global", "https://api.z.ai/api/biz/subscription/list"),
    ("cn", "https://open.bigmodel.cn/api/biz/subscription/list"),
];
/// aiproviders.py:1804-1814
pub const RAILWAY_BILLING: &str = "https://backboard.railway.com/graphql/v2";
pub const RAILWAY_SUB_QUERY: &str = "query SubscriptionClock($workspaceId: String!) {
  workspace(workspaceId: $workspaceId) {
    id
    customer {
      state
      billingPeriod { start end }
      subscriptions { nextInvoiceDate cancelAt cancelAtPeriodEnd status }
    }
  }
}";

/// aiproviders.py:1680-1702 `_subscription_ts`: finite seconds, or an ISO
/// string with a `T` AND a timezone; 2000..2100 only (ms values refused).
pub fn subscription_ts(v: Option<&Value>) -> Option<i64> {
    let secs = match v? {
        Value::Bool(b) => {
            if *b {
                1.0
            } else {
                0.0
            }
        }
        Value::Number(n) => n.as_f64()?,
        Value::String(s) if s.contains('T') => {
            let p = parse_iso_datetime(&s.trim().replace('Z', "+00:00"))?;
            unix_of(p.dt, p.offset?)
        }
        _ => return None,
    };
    if !secs.is_finite() || !(SUB_MIN_TS..=SUB_MAX_TS).contains(&secs) {
        return None;
    }
    Some(secs.trunc() as i64)
}

/// aiproviders.py:1705-1710 `_sub_result`.
pub fn sub_result(source: &str, note: Option<&str>, event: Option<&str>, at: Option<i64>) -> Dict {
    let (status, event, at) = match (event, at) {
        (Some(e), Some(a)) => ("known", json!(e), json!(a)),
        _ => ("unknown", Value::Null, Value::Null),
    };
    let mut d = Dict::new();
    d.insert("status".into(), json!(status));
    d.insert("event".into(), event);
    d.insert("at".into(), at);
    d.insert("source".into(), json!(source));
    d.insert("note".into(), note.map_or(Value::Null, |n| json!(n)));
    d
}

fn unknown(source: &str, note: &str) -> Dict {
    sub_result(source, Some(note), None, None)
}

/// aiproviders.py:1713-1727 `_sub_http_failure`.
pub fn sub_http_failure(source: &str, r: &HttpReply, now: f64) -> Option<Dict> {
    let note = match r.status {
        0 => "offline",
        429 => "rate limited",
        401 | 403 => "token rejected",
        st if st != 200 || r.obj().is_none() => "http error",
        _ => return None,
    };
    let mut out = unknown(source, note);
    out.extend(failure_flags(r.status, &r.raw, &r.headers, now));
    Some(out)
}

fn h(k: &str, v: impl Into<String>) -> (&str, String) {
    (k, v.into())
}

// ------------------------------------------------------------ codex

/// aiproviders.py:1738-1753: request bound to THIS credential's account.
pub fn codex_subscription_request(cred: &Value) -> Result<Request, Dict> {
    let t = codex_tokens(cred);
    let (Some(tok), Some(acct)) = (token(t, &["access_token"]), token(t, &["account_id"])) else {
        return Err(unknown(SUB_CODEX, "no credential"));
    };
    let url = format!("{CODEX_SUBSCRIPTIONS}?{}", urlencode1("account_id", acct));
    Ok(Request::new(
        url,
        &[
            h("Authorization", format!("Bearer {tok}")),
            h("chatgpt-account-id", acct),
            h("originator", "codex_cli_rs"),
            h("User-Agent", CODEX_UA),
            h("Accept", "application/json"),
            h("Origin", "https://chatgpt.com"),
            h("Referer", "https://chatgpt.com/"),
        ],
        None,
    ))
}

/// aiproviders.py:1754-1765: `will_renew` exactly true -> renews, exactly
/// false -> ends, else period_end; a record naming another account is
/// discarded; lists are never picked from.
pub fn codex_subscription_parse(cred: &Value, r: &HttpReply, now: f64) -> Dict {
    if let Some(f) = sub_http_failure(SUB_CODEX, r, now) {
        return f;
    }
    let acct = token(codex_tokens(cred), &["account_id"]).unwrap_or("");
    let empty = Dict::new();
    let p = r.obj().unwrap_or(&empty);
    if p.contains_key("account_id") && p.get("account_id") != Some(&json!(acct)) {
        return unknown(SUB_CODEX, "account mismatch");
    }
    let Some(at) = subscription_ts(p.get("active_until")) else {
        return unknown(SUB_CODEX, "no date");
    };
    let event = match p.get("will_renew") {
        Some(Value::Bool(true)) => "renews",
        Some(Value::Bool(false)) => "ends",
        _ => "period_end",
    };
    sub_result(SUB_CODEX, None, Some(event), Some(at))
}

// ------------------------------------------------------------ cline

/// aiproviders.py:1774-1782
pub fn cline_subscription_request(cred: &Value) -> Result<Request, Dict> {
    let tok = cline_token(cred).ok_or_else(|| unknown(SUB_CLINE, "no credential"))?;
    Ok(Request::new(
        CLINE_PLAN,
        &[
            h("Authorization", format!("Bearer {tok}")),
            h("Accept", "application/json"),
            h("User-Agent", WIDGET_UA),
        ],
        None,
    ))
}

/// aiproviders.py:1783-1795: scheduled `cancelAt` ends access;
/// `canceledAt` only records the action; else `currentPeriodEnd` boundary.
pub fn cline_subscription_parse(r: &HttpReply, now: f64) -> Dict {
    if let Some(f) = sub_http_failure(SUB_CLINE, r, now) {
        return f;
    }
    let empty = Dict::new();
    let p = r.obj().unwrap_or(&empty);
    let Some(Value::Object(data)) = p
        .get("data")
        .filter(|_| p.get("success") != Some(&Value::Bool(false)))
    else {
        return unknown(SUB_CLINE, "unrecognised response");
    };
    let cancel = data.get("cancelAt").filter(|v| !v.is_null());
    let at = subscription_ts(cancel.or_else(|| data.get("currentPeriodEnd")));
    let Some(at) = at else {
        return unknown(SUB_CLINE, "no date");
    };
    sub_result(
        SUB_CLINE,
        None,
        Some(if cancel.is_some() {
            "ends"
        } else {
            "period_end"
        }),
        Some(at),
    )
}

// ------------------------------------------------------------ windsurf / devin

fn cognition_source(pid: &str) -> String {
    format!("{pid}:GetUserStatus/planEnd")
}

/// aiproviders.py:1817-1835: the IDE key scopes the RPC to one account.
pub fn cognition_subscription_request(cred: &Value, pid: &str) -> Result<Request, Dict> {
    let key =
        cognition_key(cred, pid).ok_or_else(|| unknown(&cognition_source(pid), "no credential"))?;
    let body = json!({"metadata": {"apiKey": key, "ideName": pid, "ideVersion": "1.0.0",
                      "extensionName": pid, "extensionVersion": "1.0.0", "locale": "en"}});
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

/// aiproviders.py:1836-1843: genuine `userStatus.planStatus.planEnd` only.
pub fn cognition_subscription_parse(r: &HttpReply, pid: &str, now: f64) -> Dict {
    let source = cognition_source(pid);
    if let Some(f) = sub_http_failure(&source, r, now) {
        return f;
    }
    let ps = r
        .obj()
        .and_then(|p| p.get("userStatus"))
        .and_then(Value::as_object)
        .and_then(|u| u.get("planStatus"))
        .and_then(Value::as_object);
    let Some(at) = subscription_ts(ps.and_then(|p| p.get("planEnd"))) else {
        return unknown(&source, "no date");
    };
    sub_result(&source, Some("plan period"), Some("period_end"), Some(at))
}

// ------------------------------------------------------------ glm

const SUB_GLM: &str = "glm:subscription/list";

/// aiproviders.py:1855-1864. Region selects a FIXED host, never a URL from
/// the credential.
pub fn glm_subscription_request(cred: &Value) -> Result<Request, Dict> {
    let o = vendor_cred(cred, &["glm", "zai"]);
    let key = token(
        o,
        &["apiKey", "api_key", "token", "access_token", "accessToken"],
    );
    let region = match o.and_then(|o| o.get("region")) {
        None => Some("global"),
        Some(Value::String(s)) => Some(s.as_str()),
        Some(_) => None,
    };
    let url = region.and_then(|r| {
        GLM_SUBSCRIPTIONS
            .iter()
            .find(|(k, _)| *k == r)
            .map(|(_, u)| *u)
    });
    let (Some(key), Some(url)) = (key, url) else {
        return Err(unknown(
            SUB_GLM,
            if key.is_none() {
                "no credential"
            } else {
                "unknown region"
            },
        ));
    };
    Ok(Request::new(
        url,
        &[
            h("Authorization", format!("Bearer {key}")),
            h("Accept", "application/json"),
            h("User-Agent", WIDGET_UA),
        ],
        None,
    ))
}

/// aiproviders.py:1865-1899. Exactly one VALID current record; `autoRenew`
/// int 0/1; `WAIT_PAY` never claims renewal; date-only evidence goes to
/// `day` while status stays unknown.
pub fn glm_subscription_parse(cred: &Value, r: &HttpReply, now: f64) -> Dict {
    if let Some(f) = sub_http_failure(SUB_GLM, r, now) {
        return f;
    }
    let empty = Dict::new();
    let p = r.obj().unwrap_or(&empty);
    let code_ok = match p.get("code") {
        None => true,
        Some(Value::Number(n)) => n.as_f64() == Some(200.0),
        Some(Value::Bool(_)) | Some(_) => false,
    };
    let record = match p.get("data") {
        Some(Value::Array(a)) if a.len() == 1 => a[0].as_object(),
        _ => None,
    };
    let Some(record) = record.filter(|_| p.get("success") != Some(&Value::Bool(false)) && code_ok)
    else {
        return unknown(SUB_GLM, "unrecognised response");
    };
    if record.get("status") != Some(&json!("VALID"))
        || record.get("inCurrentPeriod") != Some(&Value::Bool(true))
    {
        return unknown(SUB_GLM, "no current plan");
    }
    let o = vendor_cred(cred, &["glm", "zai"]);
    if let Some(customer) = token(o, &["customerId"])
        && record.contains_key("customerId")
        && record.get("customerId") != Some(&json!(customer))
    {
        return unknown(SUB_GLM, "account mismatch");
    }
    // `type(renew) is int and renew in (0, 1)` — bool is not int here.
    let mut event = match record.get("autoRenew") {
        Some(Value::Number(n)) if n.is_i64() || n.is_u64() => match n.as_i64() {
            Some(0) => "ends",
            Some(1) => "renews",
            _ => "period_end",
        },
        _ => "period_end",
    };
    if record.get("paymentType") == Some(&json!("WAIT_PAY")) && event == "renews" {
        event = "period_end";
    }
    let value = record.get("nextRenewTime");
    if let Some(at) = subscription_ts(value) {
        return sub_result(SUB_GLM, None, Some(event), Some(at));
    }
    if let Some(Value::String(s)) = value
        && s.chars().count() == 10
    {
        let Some(day) = parse_iso_date(s) else {
            return unknown(SUB_GLM, "no date");
        };
        let iso = format!(
            "{:04}-{:02}-{:02}",
            day.year(),
            u8::from(day.month()),
            day.day()
        );
        if iso == *s && (2000..2100).contains(&day.year()) {
            let mut out = unknown(SUB_GLM, "date only");
            out.insert("day".into(), json!({"date": s, "event": event}));
            return out;
        }
    }
    unknown(SUB_GLM, "no precise date")
}

// ------------------------------------------------------------ railway

const SUB_RAILWAY: &str = "railway:workspace/customer";

/// aiproviders.py:1909-1919: workspace-bound query; project tokens never substituted.
pub fn railway_subscription_request(cred: &Value) -> Result<Request, Dict> {
    let o = vendor_cred(cred, &["railway"]);
    let (Some(tok), Some(ws)) = (
        token(o, &["token", "access_token", "apiKey"]),
        token(o, &["workspace_id"]),
    ) else {
        return Err(unknown(SUB_RAILWAY, "no credential"));
    };
    let body = json!({"query": RAILWAY_SUB_QUERY, "variables": {"workspaceId": ws}});
    Ok(Request::new(
        RAILWAY_BILLING,
        &[
            h("Authorization", format!("Bearer {tok}")),
            h("Content-Type", "application/json"),
            h("Accept", "application/json"),
            h("User-Agent", WIDGET_UA),
        ],
        Some(py_dumps(&body)),
    ))
}

fn dict_of(v: Option<&Value>) -> Option<&Dict> {
    v.and_then(Value::as_object)
}

/// aiproviders.py:1920-1945. `nextInvoiceDate` is invoice timing, a weaker
/// marker with its own note; multiple subscriptions are ambiguous.
pub fn railway_subscription_parse(cred: &Value, r: &HttpReply, now: f64) -> Dict {
    if let Some(f) = sub_http_failure(SUB_RAILWAY, r, now) {
        return f;
    }
    let empty = Dict::new();
    let p = r.obj().unwrap_or(&empty);
    let ws = token(vendor_cred(cred, &["railway"]), &["workspace_id"]).unwrap_or("");
    let w = dict_of(dict_of(p.get("data")).and_then(|d| d.get("workspace"))).unwrap_or(&empty);
    if truthy_opt(p.get("errors")) || w.get("id") != Some(&json!(ws)) {
        return unknown(SUB_RAILWAY, "workspace response rejected");
    }
    let customer = dict_of(w.get("customer")).unwrap_or(&empty);
    match customer.get("state") {
        None | Some(Value::Null) => {}
        Some(Value::String(s)) if s == "ACTIVE" || s == "CANCELLED" => {}
        _ => return unknown(SUB_RAILWAY, "billing state unavailable"),
    }
    let subs = match customer.get("subscriptions") {
        Some(Value::Array(a)) if a.len() <= 1 && a.first().is_none_or(Value::is_object) => a,
        _ => return unknown(SUB_RAILWAY, "ambiguous subscription"),
    };
    let sub = subs.first().and_then(Value::as_object).unwrap_or(&empty);
    let end = dict_of(customer.get("billingPeriod")).and_then(|b| b.get("end"));
    let cancel = sub.get("cancelAt").filter(|v| !v.is_null());
    let (event, at, note) =
        if cancel.is_some() || sub.get("cancelAtPeriodEnd") == Some(&Value::Bool(true)) {
            (
                "ends",
                subscription_ts(cancel.or(end)),
                "scheduled cancellation",
            )
        } else if let Some(at) = subscription_ts(end) {
            ("period_end", Some(at), "billing period")
        } else {
            (
                "period_end",
                subscription_ts(sub.get("nextInvoiceDate")),
                "next invoice",
            )
        };
    let Some(at) = at else {
        return unknown(SUB_RAILWAY, "no date");
    };
    sub_result(SUB_RAILWAY, Some(note), Some(event), Some(at))
}

// ------------------------------------------------------------ dispatch

/// aiproviders.py:2000-2026 `fetch_subscription` at an explicit clock.
/// `{status, event, at, source, note}` + failure flags (+ optional `day`).
/// At most one request; no retry, refresh or alternate host. Kimi CLI auth
/// is not a web membership session, so kimi never sends (1948-1949).
pub fn fetch_subscription_at(provider_id: &str, cred: &Value, http: &dyn AiHttp, now: f64) -> Dict {
    fn go(
        req: Result<Request, Dict>,
        http: &dyn AiHttp,
        parse: impl FnOnce(&HttpReply) -> Dict,
    ) -> Dict {
        match req {
            Ok(r) => parse(&r.send(http)),
            Err(e) => e,
        }
    }
    match provider_id {
        "codex" => go(codex_subscription_request(cred), http, |r| {
            codex_subscription_parse(cred, r, now)
        }),
        "cline" => go(cline_subscription_request(cred), http, |r| {
            cline_subscription_parse(r, now)
        }),
        "glm" => go(glm_subscription_request(cred), http, |r| {
            glm_subscription_parse(cred, r, now)
        }),
        "railway" => go(railway_subscription_request(cred), http, |r| {
            railway_subscription_parse(cred, r, now)
        }),
        "windsurf" | "devin" => go(
            cognition_subscription_request(cred, provider_id),
            http,
            |r| cognition_subscription_parse(r, provider_id, now),
        ),
        "claude" => unknown(SUB_NONE, "no oauth billing source"),
        pid if provider(pid).is_some() => unknown(SUB_NONE, "not supported"),
        _ => unknown(SUB_NONE, "unknown provider"),
    }
}

/// aiproviders.py:2000 `fetch_subscription` against the system clock.
pub fn fetch_subscription(provider_id: &str, cred: &Value, http: &dyn AiHttp) -> Dict {
    fetch_subscription_at(provider_id, cred, http, nw_core::now_epoch())
}
