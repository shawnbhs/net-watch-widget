//! Integration-level ports of tests/ai_provider_adapters_regression.py,
//! provider_credential_join_regression.py, subscription_dates_regression.py,
//! ai_accounts_regression.py (provider rows) and core_followups (provider
//! contract parts), over a recording FakeHttp. No network, no real files.

use super::*;
use base64::Engine;
use parking_lot::Mutex;
use serde_json::{Value, json};

const FAKE_ACCESS: &str = "FAKE-ACCESS-TOKEN-DO-NOT-USE";
const FAKE_REFRESH: &str = "FAKE-REFRESH-TOKEN-DO-NOT-USE";
const NOW: f64 = 1_790_000_000.0;

#[derive(Clone)]
struct Call {
    method: String,
    url: String,
    headers: Vec<(String, String)>,
    body: Option<Vec<u8>>,
}

impl Call {
    fn h(&self, k: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(n, _)| n == k)
            .map(|(_, v)| v.as_str())
    }
    fn body_json(&self) -> Value {
        serde_json::from_slice(self.body.as_deref().unwrap_or(b"null")).unwrap()
    }
}

type Router = Box<dyn Fn(&str) -> HttpReply + Send + Sync>;

/// Records every request; answers from a queue, else a router, else a default.
struct FakeHttp {
    calls: Mutex<Vec<Call>>,
    queue: Mutex<Vec<HttpReply>>,
    route: Option<Router>,
    default: HttpReply,
}

impl FakeHttp {
    fn new(default: HttpReply) -> Self {
        Self {
            calls: Mutex::new(Vec::new()),
            queue: Mutex::new(Vec::new()),
            route: None,
            default,
        }
    }
    fn ok(body: Value) -> Self {
        Self::new(HttpReply::json(200, body))
    }
    fn routed(f: impl Fn(&str) -> HttpReply + Send + Sync + 'static) -> Self {
        Self {
            route: Some(Box::new(f)),
            ..Self::new(HttpReply::offline("unused"))
        }
    }
    fn queued(replies: Vec<HttpReply>) -> Self {
        let f = Self::new(HttpReply::offline("exhausted"));
        *f.queue.lock() = replies.into_iter().rev().collect();
        f
    }
    fn calls(&self) -> Vec<Call> {
        self.calls.lock().clone()
    }
    fn n(&self) -> usize {
        self.calls.lock().len()
    }
}

impl AiHttp for FakeHttp {
    fn request(
        &self,
        method: &str,
        url: &str,
        headers: &[(String, String)],
        body: Option<&[u8]>,
        timeout_s: f64,
    ) -> HttpReply {
        assert_eq!(timeout_s, HTTP_TIMEOUT);
        self.calls.lock().push(Call {
            method: method.into(),
            url: url.into(),
            headers: headers.to_vec(),
            body: body.map(<[u8]>::to_vec),
        });
        if let Some(r) = self.queue.lock().pop() {
            return r;
        }
        match &self.route {
            Some(f) => f(url),
            None => self.default.clone(),
        }
    }
}

fn fake_jwt(payload: Value) -> String {
    let e = |v: &Value| base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(v.to_string());
    format!(
        "{}.{}.FAKE-SIGNATURE-DO-NOT-USE",
        e(&json!({"alg": "none", "typ": "JWT"})),
        e(&payload)
    )
}

const CURSOR_UID: &str = "00000000-0000-4000-8000-00000000fake";

fn cursor_jwt() -> String {
    fake_jwt(json!({"sub": format!("auth0|{CURSOR_UID}"), "exp": NOW + 3600.0}))
}
fn cursor_cred_tok(tok: Value) -> Value {
    json!({"accessToken": tok, "refreshToken": FAKE_REFRESH})
}

fn cursor_ok() -> Value {
    json!({
        "gpt-4": {"numRequests": 120, "numRequestsTotal": 120, "maxRequestUsage": 500, "maxTokenUsage": null},
        "gpt-3.5-turbo": {"numRequests": 12, "numRequestsTotal": 12, "maxRequestUsage": null, "maxTokenUsage": null},
        "startOfMonth": "2026-09-01T00:00:00Z"
    })
}
fn copilot_paid() -> Value {
    json!({"quota_snapshots": {
        "premium_interactions": {"entitlement": 300, "remaining": 75.0, "percent_remaining": 25.0, "unlimited": false},
        "chat": {"entitlement": 0, "remaining": 0, "percent_remaining": 0, "unlimited": true},
        "completions": {"entitlement": 0, "remaining": 0, "percent_remaining": 0, "unlimited": true}},
        "quota_reset_date": "2026-10-01", "copilot_plan": "individual"})
}
fn copilot_free() -> Value {
    json!({"monthly_quotas": {"chat": 50, "completions": 2000},
           "limited_user_quotas": {"chat": 30, "completions": 1200},
           "limited_user_reset_date": "2026-10-01", "access_type_sku": "free_limited_copilot", "copilot_plan": "free"})
}
const WD_RESET: f64 = 1790000000.0;
fn wd_remaining_20() -> Value {
    json!({"planStatus": {"dailyQuotaRemainingPercent": 20, "dailyQuotaResetAtUnix": WD_RESET, "overageBalanceMicros": 3500000}})
}
fn kimi_ratio() -> Value {
    json!({"usages": {"five_hour": {"usedRatio": 0.42, "resetAt": "2026-09-19T18:00:00Z"}}})
}
fn cline_ok() -> Value {
    json!({"success": true, "data": {"limits": [
        {"type": "five_hour", "percentUsed": 42.5, "resetsAt": "2026-10-01T00:00:00Z"},
        {"type": "weekly", "percentUsed": 10, "resetsAt": null}]}})
}

fn cred_for(pid: &str) -> Value {
    match pid {
        "cursor" => cursor_cred_tok(json!(cursor_jwt())),
        "copilot" => json!({"oauth_token": FAKE_ACCESS}),
        "windsurf" | "devin" => json!({"apiKey": FAKE_ACCESS}),
        "kimi" => json!({"access_token": FAKE_ACCESS, "refresh_token": FAKE_REFRESH}),
        "cline" => json!({"token": FAKE_ACCESS}),
        "claude" => claude_cred(),
        "codex" => codex_cred(),
        _ => json!({}),
    }
}
fn ok_body(pid: &str) -> Value {
    match pid {
        "cursor" => cursor_ok(),
        "copilot" => copilot_paid(),
        "windsurf" | "devin" => wd_remaining_20(),
        "kimi" => kimi_ratio(),
        "cline" => cline_ok(),
        _ => json!({}),
    }
}
fn claude_cred() -> Value {
    json!({"claudeAiOauth": {"accessToken": FAKE_ACCESS, "refreshToken": FAKE_REFRESH,
           "expiresAt": ((NOW + 3600.0) * 1000.0) as i64, "subscriptionType": "max", "scopes": ["user:inference"]}})
}
fn codex_cred() -> Value {
    json!({"tokens": {"access_token": FAKE_ACCESS, "account_id": "acct-fake-0001", "refresh_token": FAKE_REFRESH}})
}

fn usage(pid: &str, cred: &Value, http: &FakeHttp) -> Dict {
    fetch_usage_at(pid, cred, http, NOW)
}
fn f(d: &Dict, k: &str) -> Option<f64> {
    d.get(k).and_then(Value::as_f64)
}
fn no_secret(d: &Dict) {
    let s = Value::Object(d.clone()).to_string();
    assert!(
        !s.contains("FAKE-ACCESS") && !s.contains("FAKE-REFRESH"),
        "secret leaked: {s}"
    );
}

// ===================================================================== registry

// t03 + ai_accounts t11: planned -> 'not supported yet', no request
#[test]
fn planned_not_supported_and_no_request() {
    let http = FakeHttp::ok(json!({}));
    for p in PROVIDERS.iter().filter(|p| p.status != "live") {
        for c in [
            json!({}),
            Value::Null,
            json!("junk"),
            json!({"accessToken": FAKE_ACCESS}),
        ] {
            assert_eq!(usage(p.id, &c, &http)["error"], NOT_SUPPORTED);
            assert_eq!(
                refresh_cred_at(p.id, &c, &http, NOW),
                (None, Some(NOT_SUPPORTED.into()))
            );
        }
    }
    assert_eq!(
        usage("no-such", &json!({}), &http)["error"],
        UNKNOWN_PROVIDER
    );
    assert_eq!(
        refresh_cred_at("no-such", &json!({}), &http, NOW)
            .1
            .as_deref(),
        Some(UNKNOWN_PROVIDER)
    );
    assert_eq!(http.n(), 0, "planned providers must never poll");
}

// t04: every live provider answers a dict on 3 bodies, never 'not supported'
#[test]
fn live_adapters_respond() {
    for pid in ADAPTER_IDS {
        for body in [Some(ok_body(pid)), Some(json!({})), None] {
            let http = FakeHttp::new(match body {
                Some(b) => HttpReply::json(200, b),
                None => HttpReply::text(200, ""),
            });
            let out = usage(pid, &cred_for(pid), &http);
            assert_ne!(out.get("error"), Some(&json!(NOT_SUPPORTED)), "{pid}");
        }
    }
}

// ===================================================================== success parsing

#[test]
fn cursor_success() {
    let http = FakeHttp::ok(cursor_ok());
    let out = usage("cursor", &cred_for("cursor"), &http);
    assert_eq!(f(&out, "month_used"), Some(120.0));
    assert_eq!(f(&out, "month_limit"), Some(500.0));
    assert_eq!(f(&out, "month_pct"), Some(24.0));
    assert_eq!(out["month_start"], "2026-09-01T00:00:00Z");
    assert_eq!(out["model_name"], "gpt-4");
    assert_eq!(out["source"], "rpc");
    assert!(!out.contains_key("month_reset"));
    let c = &http.calls()[0];
    assert_eq!((c.method.as_str(), c.url.as_str()), ("POST", CURSOR_RPC));
    assert_eq!(c.body.as_deref(), Some(&b"{}"[..]));
    assert_eq!(c.h("Connect-Protocol-Version"), Some("1"));
    assert_eq!(c.h("User-Agent"), Some(WIDGET_UA));
    assert_eq!(
        c.h("Authorization"),
        Some(format!("Bearer {}", cursor_jwt()).as_str())
    );
}

#[test]
fn copilot_paid_success() {
    let http = FakeHttp::ok(copilot_paid());
    let out = usage("copilot", &cred_for("copilot"), &http);
    assert_eq!(f(&out, "month_limit"), Some(300.0));
    assert_eq!(f(&out, "month_used"), Some(225.0));
    assert_eq!(f(&out, "month_pct"), Some(75.0));
    assert_eq!(out["month_pool"], "premium_interactions");
    assert_eq!(out["month_reset"], "2026-10-01");
    assert_eq!(out["tier"], "paid");
    assert_eq!(out["plan"], "INDIVIDUAL");
    assert_eq!(
        out["pools"]["chat"],
        json!({"unlimited": true, "pct": null})
    );
    let c = &http.calls()[0];
    assert_eq!(
        c.h("Authorization"),
        Some(format!("token {FAKE_ACCESS}").as_str())
    );
    assert_eq!(c.h("Editor-Version"), Some(COPILOT_EDITOR));
    assert_eq!((c.method.as_str(), c.url.as_str()), ("GET", COPILOT_USER));
}

// t22 TRAP: free tier gives real numbers
#[test]
fn copilot_free_tier() {
    let http = FakeHttp::ok(copilot_free());
    let out = usage("copilot", &cred_for("copilot"), &http);
    assert_eq!(out["tier"], "free");
    assert_eq!(f(&out, "month_limit"), Some(50.0));
    assert_eq!(f(&out, "month_used"), Some(20.0));
    assert_eq!(f(&out, "month_pct"), Some(40.0));
    assert_eq!(out["month_pool"], "chat");
    assert_eq!(out["pools"]["completions"]["limit"].as_f64(), Some(2000.0));
    assert_eq!(out["month_reset"], "2026-10-01");
    let empty = usage(
        "copilot",
        &cred_for("copilot"),
        &FakeHttp::ok(json!({"x": 1})),
    );
    assert_eq!(empty["error"], "unrecognised response");
}

#[test]
fn cognition_success_trap_omitted_and_inverted() {
    for pid in ["windsurf", "devin"] {
        let http = FakeHttp::ok(wd_remaining_20());
        let out = usage(pid, &cred_for(pid), &http);
        assert_eq!(
            f(&out, "session_pct"),
            Some(80.0),
            "{pid}: 20 remaining -> 80 used"
        );
        assert_eq!(f(&out, "session_reset"), Some(WD_RESET));
        assert_eq!(f(&out, "overage_usd"), Some(3.5));
        // weekly absent but siblings populated -> proto3 omitted zero -> 100%
        assert_eq!(f(&out, "week_pct"), Some(100.0));
        assert_eq!(out["provider"], pid);
        let c = &http.calls()[0];
        assert_eq!(c.url, COGNITION_STATUS);
        assert!(c.h("Authorization").is_none(), "key travels in the body");
        assert_eq!(
            c.body_json(),
            json!({"metadata": {"apiKey": FAKE_ACCESS, "ideName": pid, "ideVersion": "1.0.0"}})
        );
        // t23/t24: omitted pct + anchor = 100% consumed
        let out = usage(
            pid,
            &cred_for(pid),
            &FakeHttp::ok(json!({"planStatus": {"dailyQuotaResetAtUnix": WD_RESET}})),
        );
        assert_eq!(f(&out, "session_pct"), Some(100.0));
        assert_eq!(f(&out, "session_reset"), Some(WD_RESET));
        // genuinely empty -> unknown, not a fabricated 100%
        assert_eq!(
            usage(
                pid,
                &cred_for(pid),
                &FakeHttp::ok(json!({"planStatus": {}}))
            )["error"],
            "unrecognised response"
        );
        assert_eq!(
            usage(
                pid,
                &cred_for(pid),
                &FakeHttp::ok(json!({"planStatus": "nope"}))
            )["error"],
            "unrecognised response"
        );
    }
    // wrappers
    let http = FakeHttp::ok(wd_remaining_20());
    usage("devin", &json!({"cognition": {"api_key": "K"}}), &http);
    assert_eq!(http.calls()[0].body_json()["metadata"]["apiKey"], "K");
    // overage rounding to cents
    let out = usage(
        "windsurf",
        &cred_for("windsurf"),
        &FakeHttp::ok(json!({"planStatus": {"overageBalanceMicros": 3000000.4}})),
    );
    assert_eq!(f(&out, "overage_usd"), Some(3.0));
}

#[test]
fn kimi_success_absent_window_and_legacy() {
    let http = FakeHttp::ok(kimi_ratio());
    let out = usage("kimi", &cred_for("kimi"), &http);
    assert_eq!(f(&out, "session_pct"), Some(42.0));
    assert_eq!(out["session_reset"], "2026-09-19T18:00:00Z");
    assert!(
        out.keys()
            .all(|k| !k.contains("week") && !k.contains("month")),
        "absent window must stay absent"
    );
    let c = &http.calls()[0];
    assert_eq!(c.h("x-msh-platform"), Some("cli"));
    assert_eq!(
        c.h("Authorization"),
        Some(format!("Bearer {FAKE_ACCESS}").as_str())
    );
    assert_eq!(c.url, KIMI_USAGE);
    // t29 legacy count shape
    let out = usage(
        "kimi",
        &cred_for("kimi"),
        &FakeHttp::ok(
            json!({"usages": {"five_hour": {"used": 120, "limit": 500, "reset_at": "2026-09-19T18:00:00Z"}}}),
        ),
    );
    assert_eq!(f(&out, "session_pct"), Some(24.0));
    assert_eq!(out["session_reset"], "2026-09-19T18:00:00Z");
    // list generation + data.usages + hyphenated names
    let out = usage(
        "kimi",
        &cred_for("kimi"),
        &FakeHttp::ok(json!({"data": {"usages": [
        {"window": "seven-day", "usage_ratio": "0.5"}, {"type": "monthly", "usage": 1, "quota": 4}, {"name": "nope", "ratio": 1}]}})),
    );
    assert_eq!(f(&out, "week_pct"), Some(50.0));
    assert_eq!(f(&out, "month_pct"), Some(25.0));
    assert_eq!(
        usage(
            "kimi",
            &cred_for("kimi"),
            &FakeHttp::ok(json!({"usages": [[[]]]}))
        )["error"],
        "unrecognised response"
    );
}

#[test]
fn cline_success_and_null_reset() {
    let http = FakeHttp::ok(cline_ok());
    let out = usage("cline", &cred_for("cline"), &http);
    assert_eq!(f(&out, "session_pct"), Some(42.5));
    assert_eq!(f(&out, "week_pct"), Some(10.0));
    assert_eq!(out["session_reset"], "2026-10-01T00:00:00Z");
    assert!(
        !out.contains_key("week_reset"),
        "null resetsAt -> key absent"
    );
    assert_eq!(http.calls()[0].url, CLINE_USAGE);
    for body in [
        json!({"success": false, "data": {"limits": []}}),
        json!({"data": {"limits": "x"}}),
        json!({"data": {"limits": [null, 5, {"type": null}]}}),
    ] {
        assert_eq!(
            usage("cline", &cred_for("cline"), &FakeHttp::ok(body))["error"],
            "unrecognised response"
        );
    }
}

#[test]
fn claude_usage_shape_and_headers() {
    let body = json!({
    "five_hour": {"utilization": 12.5, "resets_at": "2026-09-19T18:00:00Z"},
    "seven_day": {"utilization": 40, "resets_at": "2026-09-22T00:00:00Z"},
    "extra_usage": {"is_enabled": false},
    "limits": [
        {"kind": "weekly_scoped", "percent": 30, "scope": {"model": {"display_name": "Opus"}}, "resets_at": "r1"},
        {"kind": "weekly_scoped", "percent": 70, "scope": {}, "resets_at": "r2"},
        {"kind": "weekly_scoped", "percent": 5, "is_active": true, "scope": {"model": {"display_name": "Sonnet"}}, "resets_at": "r3"},
        {"kind": "other", "percent": 99},
        {"kind": "weekly_scoped", "percent": null}
    ]});
    let http = FakeHttp::ok(body);
    let out = usage("claude", &claude_cred(), &http);
    assert_eq!(f(&out, "session_pct"), Some(12.5));
    assert_eq!(f(&out, "week_pct"), Some(40.0));
    assert_eq!(out["week_reset"], "2026-09-22T00:00:00Z");
    assert_eq!(out["extra_usage"], json!({"is_enabled": false}));
    assert_eq!(
        (
            out["model_name"].clone(),
            out["model_pct"].clone(),
            out["model_reset"].clone()
        ),
        (json!("Sonnet"), json!(5), json!("r3"))
    );
    let c = &http.calls()[0];
    assert_eq!(c.url, CLAUDE_USAGE);
    assert_eq!(c.method, "GET");
    let names: Vec<&str> = c.headers.iter().map(|(k, _)| k.as_str()).collect();
    assert_eq!(
        names,
        ["Authorization", "anthropic-beta", "User-Agent", "Accept"]
    );
    assert_eq!(c.h("anthropic-beta"), Some("oauth-2025-04-20"));
    assert_eq!(c.h("User-Agent"), Some(CLAUDE_UA));
    // highest pct when none active; "model" default name
    let out = usage(
        "claude",
        &claude_cred(),
        &FakeHttp::ok(json!({"limits": [
        {"kind": "weekly_scoped", "percent": 30}, {"kind": "weekly_scoped", "percent": 70}]})),
    );
    assert_eq!(
        (out["model_name"].clone(), out["model_pct"].clone()),
        (json!("model"), json!(70))
    );
    assert_eq!(out["session_pct"], Value::Null);
    // errors: 401 unflagged, 403 http + flags, 429 retry-after
    assert_eq!(
        usage(
            "claude",
            &claude_cred(),
            &FakeHttp::new(HttpReply::text(401, "region"))
        ),
        {
            let mut d = Dict::new();
            d.insert("error".into(), json!("token rejected"));
            d
        }
    );
    let e = usage(
        "claude",
        &claude_cred(),
        &FakeHttp::new(HttpReply::text(403, "unsupported_country")),
    );
    assert_eq!(
        (e["error"].clone(), e["geo_blocked"].clone()),
        (json!("http 403"), json!(true))
    );
    let e = usage(
        "claude",
        &claude_cred(),
        &FakeHttp::new(HttpReply::text(429, "").with_header("retry-after", "0")),
    );
    assert_eq!(
        (e["error"].clone(), e["retry_after"].clone()),
        (json!("rate limited"), Value::Null)
    );
    assert_eq!(
        usage(
            "claude",
            &json!({"claudeAiOauth": {"accessToken": ""}}),
            &FakeHttp::ok(json!({}))
        )["error"],
        "no credential"
    );
}

#[test]
fn codex_usage_windows_by_length_not_position() {
    let body = json!({"plan_type": "plus", "credits": {"balance": "12.5"}, "rate_limit": {"limit_reached": false,
        "primary_window": {"limit_window_seconds": 604800, "used_percent": 33, "reset_at": 1790600000},
        "secondary_window": {"limit_window_seconds": 18000, "used_percent": 7, "reset_at": 1790018000}}});
    let http = FakeHttp::ok(body);
    let out = usage("codex", &codex_cred(), &http);
    assert_eq!(out["plan"], "PLUS");
    assert_eq!(out["credits"], "12.5");
    assert_eq!(out["limit_reached"], false);
    assert_eq!(
        (out["session_pct"].clone(), out["session_window"].clone()),
        (json!(7), json!(18000))
    );
    assert_eq!(
        (out["week_pct"].clone(), out["week_reset"].clone()),
        (json!(33), json!(1790600000))
    );
    let c = &http.calls()[0];
    assert_eq!(c.h("chatgpt-account-id"), Some("acct-fake-0001"));
    assert_eq!(c.h("originator"), Some("codex_cli_rs"));
    assert_eq!(c.h("User-Agent"), Some(CODEX_UA));
    // missing length -> week; empty window skipped; no account id -> no header
    let http = FakeHttp::ok(
        json!({"rate_limit": {"primary_window": {"used_percent": 1}, "secondary_window": {}}}),
    );
    let out = usage("codex", &json!({"tokens": {"access_token": "A"}}), &http);
    assert_eq!(
        (
            out["week_pct"].clone(),
            out["week_window"].clone(),
            out["plan"].clone()
        ),
        (json!(1), json!(0), Value::Null)
    );
    assert!(!out.contains_key("session_pct"));
    assert!(http.calls()[0].h("chatgpt-account-id").is_none());
}

// ===================================================================== failure classification

const DEAD_BODY: &str = r#"{"error":"invalid_grant","error_description":"token expired"}"#;
const BARE_400: &str = r#"{"error":"malformed_request","message":"missing parameter"}"#;

fn rep(st: u16, raw: &str) -> HttpReply {
    match serde_json::from_str::<Value>(raw) {
        Ok(v) => HttpReply {
            status: st,
            json: Some(v),
            raw: raw.into(),
            headers: vec![],
        },
        Err(_) => HttpReply::text(st, raw),
    }
}

// t11-t16 + ai_accounts t13/t13b
#[test]
fn three_failure_kinds_stay_distinct() {
    for pid in ADAPTER_IDS {
        let cred = cred_for(pid);
        let probe = FakeHttp::new(rep(400, DEAD_BODY));
        let (_, r_dead) = refresh_cred_at(pid, &cred, &probe, NOW);
        if probe.n() > 0 {
            let r = |st, raw| {
                refresh_cred_at(pid, &cred, &FakeHttp::new(rep(st, raw)), NOW)
                    .1
                    .unwrap()
            };
            assert_eq!(r_dead.as_deref(), Some("login expired"), "{pid}");
            assert_eq!(r(401, DEAD_BODY), "login expired");
            assert_eq!(
                refresh_cred_at(
                    pid,
                    &cred,
                    &FakeHttp::new(HttpReply::offline("URLError")),
                    NOW
                )
                .1
                .unwrap(),
                "offline"
            );
            assert_eq!(r(500, "upstream boom"), "refresh failed (500)");
            assert_eq!(r(400, BARE_400), "refresh failed (400)");
        } else {
            let e = |reply: HttpReply| {
                usage(pid, &cred, &FakeHttp::new(reply))["error"]
                    .as_str()
                    .unwrap()
                    .to_string()
            };
            let (off, e401, srv, bare) = (
                e(HttpReply::offline("URLError")),
                e(rep(401, DEAD_BODY)),
                e(rep(500, "upstream boom")),
                e(rep(400, BARE_400)),
            );
            assert_eq!(off, "offline", "{pid}");
            assert_eq!(e401, "token rejected");
            assert_eq!(srv, "http 500");
            assert_eq!(bare, "http 400");
            assert!(![&e401, &srv, &bare].iter().any(|v| v.contains("expired")));
        }
    }
}

// t18 + provider_credential_join refusal contract
#[test]
fn no_refresh_vendors_say_so_without_request() {
    let http = FakeHttp::new(HttpReply::offline("URLError"));
    for pid in ["copilot", "windsurf", "devin", "cline"] {
        assert_eq!(
            refresh_cred_at(pid, &cred_for(pid), &http, NOW),
            (None, Some("token does not expire".into()))
        );
    }
    assert_eq!(
        refresh_cred_at(
            "kimi",
            &json!({"kimiAuth": {"credentials": {"access_token": FAKE_ACCESS}}}),
            &http,
            NOW
        ),
        (None, Some("refresh endpoint not verified".into()))
    );
    for pid in ["claude", "codex"] {
        let c = if pid == "claude" {
            json!({"claudeAiOauth": {"accessToken": FAKE_ACCESS, "expiresAt": 1}})
        } else {
            json!({"tokens": {"access_token": FAKE_ACCESS}})
        };
        assert_eq!(
            refresh_cred_at(pid, &c, &http, NOW),
            (None, Some("login expired".into()))
        );
        assert_eq!(
            refresh_cred_at(pid, &json!({}), &http, NOW),
            (None, Some("no credential".into()))
        );
    }
    assert_eq!(
        refresh_cred_at(
            "cursor",
            &json!({"cursor": {"accessToken": "a"}}),
            &http,
            NOW
        )
        .1
        .as_deref(),
        Some("login expired")
    );
    assert_eq!(
        refresh_cred_at("cursor", &json!(5), &http, NOW)
            .1
            .as_deref(),
        Some("no credential")
    );
    assert_eq!(http.n(), 0);
}

// ai_transport_regression: refresh adapters preserve a provider region block
#[test]
fn refresh_region_block_is_geo_blocked_one_request() {
    let creds = [
        ("claude", claude_cred()),
        ("codex", codex_cred()),
        (
            "cursor",
            json!({"cursor": {"accessToken": "fixture", "refreshToken": "fixture"}}),
        ),
    ];
    for (pid, cred) in creds {
        for st in [403, 451] {
            let http = FakeHttp::new(HttpReply::text(st, "unsupported_country"));
            assert_eq!(
                refresh_cred_at(pid, &cred, &http, NOW),
                (None, Some("geo_blocked".into()))
            );
            assert_eq!(http.n(), 1);
        }
    }
}

// ===================================================================== refresh rotation

const ROT_ACCESS: &str = "FAKE-ROTATED-ACCESS";
const ROT_REFRESH: &str = "FAKE-ROTATED-REFRESH";

// ai_accounts t14: complete rotated credential, shape preserved, input untouched
#[test]
fn refresh_returns_complete_rotated_cred() {
    let mut cred = claude_cred();
    cred["extraTopLevelKey"] = json!({"keep": "me"});
    let before = cred.clone();
    let http = FakeHttp::ok(
        json!({"access_token": ROT_ACCESS, "refresh_token": ROT_REFRESH, "expires_in": 3600,
                                   "scope": "user:inference user:profile"}),
    );
    let (new, why) = refresh_cred_at("claude", &cred, &http, NOW);
    assert_eq!(why, None);
    let new = new.unwrap();
    let o = &new["claudeAiOauth"];
    assert_eq!(
        (o["accessToken"].as_str(), o["refreshToken"].as_str()),
        (Some(ROT_ACCESS), Some(ROT_REFRESH))
    );
    assert_eq!(o["expiresAt"], json!(((NOW + 3600.0) * 1000.0) as i64));
    assert_eq!(o["scopes"], json!(["user:inference", "user:profile"]));
    assert_eq!(o["subscriptionType"], "max");
    assert_eq!(new["extraTopLevelKey"], json!({"keep": "me"}));
    assert_eq!(cred, before, "input mutated");
    let c = &http.calls()[0];
    assert_eq!((c.method.as_str(), c.url.as_str()), ("POST", CLAUDE_TOKEN));
    assert_eq!(
        String::from_utf8(c.body.clone().unwrap()).unwrap(),
        format!(
            r#"{{"grant_type": "refresh_token", "refresh_token": "{FAKE_REFRESH}", "client_id": "{CLAUDE_CLIENT}"}}"#
        )
    );
    let names: Vec<&str> = c.headers.iter().map(|(k, _)| k.as_str()).collect();
    assert_eq!(names, ["Content-Type", "Accept", "User-Agent"]);
    // no refresh_token in the reply keeps the old one
    let (new, _) = refresh_cred_at(
        "claude",
        &cred,
        &FakeHttp::ok(json!({"access_token": ROT_ACCESS})),
        NOW,
    );
    assert_eq!(new.unwrap()["claudeAiOauth"]["refreshToken"], FAKE_REFRESH);

    let mut cc = codex_cred();
    cc["last_refresh"] = json!("2026-01-01T00:00:00Z");
    let http = FakeHttp::ok(
        json!({"access_token": ROT_ACCESS, "refresh_token": ROT_REFRESH, "id_token": "FAKE.ID.TOKEN",
                                   "earliest_refresh_at": "2026-12-01T00:00:00Z"}),
    );
    let (new, why) = refresh_cred_at("codex", &cc, &http, NOW);
    assert_eq!(why, None);
    let new = new.unwrap();
    let t = &new["tokens"];
    assert_eq!(
        (t["refresh_token"].as_str(), t["account_id"].as_str()),
        (Some(ROT_REFRESH), Some("acct-fake-0001"))
    );
    assert_eq!(
        (t["id_token"].as_str(), t["earliest_refresh_at"].as_str()),
        (Some("FAKE.ID.TOKEN"), Some("2026-12-01T00:00:00Z"))
    );
    assert_eq!(new["last_refresh"], "2026-01-01T00:00:00Z");
    assert_eq!(
        http.calls()[0].body_json(),
        json!({"grant_type": "refresh_token", "refresh_token": FAKE_REFRESH, "client_id": CODEX_CLIENT, "scope": "openid profile email"})
    );

    // cursor writes into whichever wrapper it arrived in
    for (cred, path) in [
        (
            json!({"cursorAuth": {"accessToken": "o", "refreshToken": "r"}, "x": 1}),
            "/cursorAuth",
        ),
        (json!({"accessToken": "o", "refresh_token": "r"}), ""),
    ] {
        let http = FakeHttp::ok(json!({"access_token": ROT_ACCESS, "refresh_token": ROT_REFRESH}));
        let (new, why) = refresh_cred_at("cursor", &cred, &http, NOW);
        assert_eq!(why, None);
        let new = new.unwrap();
        let n = new.pointer(path).unwrap();
        assert_eq!(
            (n["accessToken"].as_str(), n["refreshToken"].as_str()),
            (Some(ROT_ACCESS), Some(ROT_REFRESH))
        );
        assert_eq!(
            http.calls()[0].body_json(),
            json!({"grant_type": "refresh_token", "client_id": CURSOR_CLIENT, "refresh_token": "r"})
        );
    }
    // 200 without access_token is a classified failure, not a success
    assert_eq!(
        refresh_cred_at("claude", &claude_cred(), &FakeHttp::ok(json!({})), NOW)
            .1
            .as_deref(),
        Some("refresh failed (200)")
    );
}

// codex earliest_refresh_at guard
#[test]
fn codex_too_soon_sends_nothing() {
    let http = FakeHttp::ok(json!({}));
    let mut c = codex_cred();
    c["tokens"]["earliest_refresh_at"] = json!(NOW + 60.0);
    let why = refresh_cred_at("codex", &c, &http, NOW).1.unwrap();
    assert_eq!(
        why,
        format!("too soon (earliest refresh {})", "1790000060.0")
    );
    c["tokens"]["earliest_refresh_at"] = json!("2030-01-01T00:00:00Z");
    assert_eq!(
        refresh_cred_at("codex", &c, &http, NOW).1.unwrap(),
        "too soon (earliest refresh 2030-01-01T00:00:00Z)"
    );
    assert_eq!(http.n(), 0);
    c["tokens"]["earliest_refresh_at"] = json!(NOW - 60.0);
    refresh_cred_at("codex", &c, &http, NOW);
    c["tokens"]["earliest_refresh_at"] = json!("garbage");
    refresh_cred_at("codex", &c, &http, NOW);
    assert_eq!(http.n(), 2);
}

// ===================================================================== junk / totality

// t19 + ai_accounts t12: junk never panics, always an error key, never 'adapter error'
#[test]
fn junk_never_panics() {
    let junk = [
        Value::Null,
        json!({}),
        json!([]),
        json!(""),
        json!(0),
        json!("a-string"),
        json!(true),
        json!({"accessToken": null}),
        json!({"tokens": "not-a-dict"}),
        json!({"a": {"b": {"c": {"d": [1, {"e": null}]}}}}),
        json!({"quota_snapshots": "string-not-object"}),
        json!({"limits": "not-a-list"}),
        json!({"token": FAKE_ACCESS, "limits": [null, 5, {"type": null}]}),
        json!({"token": FAKE_ACCESS, "planStatus": "nope"}),
        json!({"token": FAKE_ACCESS, "usages": [[[]]]}),
        json!({"claudeAiOauth": null}),
        json!({"claudeAiOauth": {}}),
        json!({"tokens": {}}),
        json!({"claudeAiOauth": {"accessToken": FAKE_ACCESS}}),
    ];
    let bodies = [
        HttpReply::json(200, json!({})),
        HttpReply::text(200, "x"),
        HttpReply::json(200, json!([])),
        HttpReply::json(200, json!("text")),
        HttpReply::offline("x"),
        HttpReply::text(500, "x"),
        HttpReply::json(404, json!({"x": 1})),
    ];
    let mut ids = provider_ids();
    ids.push("no-such-provider");
    for pid in ids {
        for b in &bodies {
            let http = FakeHttp::new(b.clone());
            for c in &junk {
                let out = usage(pid, c, &http);
                // the full credential `{"claudeAiOauth":{"accessToken":..}}` is valid for claude
                if pid == "claude"
                    && c.pointer("/claudeAiOauth/accessToken")
                        .is_some_and(|v| v.is_string())
                    && b.status == 200
                    && b.obj().is_some()
                {
                    continue;
                }
                assert!(out.contains_key("error"), "{pid} {c} -> {out:?}");
                assert!(
                    !out["error"]
                        .as_str()
                        .unwrap_or("")
                        .contains("adapter error"),
                    "{pid} {c}: {out:?}"
                );
                no_secret(&out);
                let _ = refresh_cred_at(pid, c, &http, NOW);
                let _ = fetch_subscription_at(pid, c, &http, NOW);
                let _ = cred_expiry(pid, c);
                let _ = is_unrecoverable_at(pid, c, NOW);
            }
        }
    }
}

// Hostile response bodies against a valid credential: still total.
#[test]
fn hostile_bodies_never_panic() {
    let bodies = [
        json!({"five_hour": 5, "limits": 7}),
        json!({"five_hour": "x"}),
        json!({"limits": [{"kind": "weekly_scoped", "percent": "a"}, {"kind": "weekly_scoped", "percent": 3}]}),
        json!({"rate_limit": {"primary_window": {"limit_window_seconds": "86400"}}}),
        json!({"plan_type": 5}),
        json!({"credits": 3}),
        json!({"quota_snapshots": {"chat": {"percent_remaining": "x"}}}),
        json!({"planStatus": {"dailyQuotaRemainingPercent": "nan"}}),
        json!({"usages": {"five_hour": {"ratio": 1e308}}}),
        json!({"data": {"limits": [{"type": 5, "percentUsed": 1}]}}),
        json!({"a": {"numRequests": "1e400"}}),
    ];
    for pid in ADAPTER_IDS {
        for b in &bodies {
            let out = usage(pid, &cred_for(pid), &FakeHttp::ok(b.clone()));
            no_secret(&out);
            let _ = refresh_cred_at(
                pid,
                &cred_for(pid),
                &FakeHttp::ok(json!({"access_token": "A", "expires_in": "x", "scope": 5})),
                NOW,
            );
        }
    }
    // Python's TypeError arms are reproduced, type name only
    let out = usage(
        "claude",
        &claude_cred(),
        &FakeHttp::ok(json!({"five_hour": 5})),
    );
    assert_eq!(out["error"], "adapter error (AttributeError)");
    let out = usage(
        "codex",
        &codex_cred(),
        &FakeHttp::ok(json!({"rate_limit": {"primary_window": {"limit_window_seconds": "86400"}}})),
    );
    assert_eq!(out["error"], "adapter error (TypeError)");
    let (n, why) = refresh_cred_at(
        "claude",
        &claude_cred(),
        &FakeHttp::ok(json!({"access_token": "A", "expires_in": "x"})),
        NOW,
    );
    assert_eq!(
        (n, why.as_deref()),
        (None, Some("adapter error (ValueError)"))
    );
}

// ===================================================================== cursor traps

// t30: user id split out of the sub claim; REST fallback
#[test]
fn cursor_jwt_user_id_and_rest_fallback() {
    let http = FakeHttp::routed(|url| {
        if url.to_lowercase().contains("user") && url.contains('=') {
            HttpReply::json(200, cursor_ok())
        } else {
            HttpReply::text(404, "not found")
        }
    });
    let out = usage("cursor", &cred_for("cursor"), &http);
    let calls = http.calls();
    assert_eq!(calls.len(), 2);
    let rest = &calls[1];
    assert_eq!(rest.url, format!("{CURSOR_REST}?user={CURSOR_UID}"));
    assert!(!rest.url.contains("auth0"));
    assert_eq!(rest.method, "GET");
    assert_eq!(
        rest.h("Cookie"),
        Some(
            format!(
                "WorkosCursorSessionToken={CURSOR_UID}%3A%3A{}",
                cursor_jwt()
            )
            .as_str()
        )
    );
    assert_eq!(
        (f(&out, "month_used"), out["source"].clone()),
        (Some(120.0), json!("rest"))
    );
    // RPC 200 but unusable -> REST too
    let http = FakeHttp::queued(vec![
        HttpReply::json(200, json!({"x": 1})),
        HttpReply::json(200, cursor_ok()),
    ]);
    assert_eq!(
        usage("cursor", &cred_for("cursor"), &http)["source"],
        "rest"
    );
}

// rate limit / WAF / region on the RPC never doubles requests
#[test]
fn cursor_blocks_do_not_fall_back() {
    for reply in [
        HttpReply::text(429, "").with_header("Retry-After", "30"),
        HttpReply::text(403, "<html>cloudflare</html>"),
        HttpReply::text(451, "unsupported_country"),
    ] {
        let http = FakeHttp::new(reply);
        let out = usage("cursor", &cred_for("cursor"), &http);
        assert_eq!(http.n(), 1);
        assert!(out.contains_key("error"));
    }
    let http = FakeHttp::new(HttpReply::text(429, "").with_header("Retry-After", "30"));
    assert_eq!(
        f(&usage("cursor", &cred_for("cursor"), &http), "retry_after"),
        Some(30.0)
    );
    let http = FakeHttp::new(HttpReply::offline("geo_blocked"));
    let out = usage("cursor", &cred_for("cursor"), &http);
    assert_eq!(
        (
            out["error"].clone(),
            out["transport_denied"].clone(),
            http.n()
        ),
        (json!("offline"), json!(true), 1)
    );
}

// t31: malformed JWT -> error, never panic, no REST request without an id
#[test]
fn cursor_malformed_jwt() {
    let toks = [
        json!(""),
        json!("not-a-jwt"),
        json!("a.b"),
        json!("a.b.c"),
        json!("eyJhbG...lIn0.!!!not-base64!!!.sig"),
        json!(fake_jwt(json!({"nosub": 1}))),
        json!(fake_jwt(json!({"sub": "no-pipe-here"}))),
        json!(fake_jwt(json!({"sub": "auth0|"}))),
        json!(fake_jwt(json!({"sub": 12345}))),
        Value::Null,
        json!(12345),
    ];
    for t in toks {
        let http = FakeHttp::new(HttpReply::text(404, "not found"));
        let out = usage("cursor", &cursor_cred_tok(t.clone()), &http);
        assert!(out.contains_key("error"), "{t}");
        assert!(!out["error"].as_str().unwrap().contains("adapter error"));
        assert!(http.n() <= 1, "{t}: no REST fallback without a user id");
    }
}

// ===================================================================== credential joins

// provider_credential_join: copilot/kimi wrappers, Authorization prefix, no mutation
#[test]
fn credential_wrapper_joins() {
    let inner = json!({"oauth_token": FAKE_ACCESS, "host": "synthetic"});
    let shapes = [
        inner.clone(),
        json!({"copilotAuth": inner}),
        json!({"copilot": inner}),
        json!({"github": inner}),
    ];
    let resp =
        json!({"quota_snapshots": {"premium_interactions": {"entitlement": 100, "remaining": 75}}});
    for c in &shapes {
        let before = c.clone();
        let http = FakeHttp::ok(resp.clone());
        let out = usage("copilot", c, &http);
        assert_eq!(f(&out, "month_pct"), Some(25.0));
        assert_eq!(http.n(), 1);
        assert_eq!(
            http.calls()[0].h("Authorization"),
            Some(format!("token {FAKE_ACCESS}").as_str())
        );
        assert_eq!(*c, before);
    }
    let inner = json!({"access_token": FAKE_ACCESS, "expires_at": NOW + 7200.0});
    for c in [
        inner.clone(),
        json!({"kimi": inner}),
        json!({"kimiAuth": inner}),
        json!({"kimiAuth": {"credentials": inner, "device_id": "FAKE-DEVICE"}}),
    ] {
        let http = FakeHttp::ok(json!({"usages": {"five_hour": {"usedRatio": 0.25}}}));
        let out = usage("kimi", &c, &http);
        assert_eq!(f(&out, "session_pct"), Some(25.0));
        assert_eq!(
            http.calls()[0].h("Authorization"),
            Some(format!("Bearer {FAKE_ACCESS}").as_str())
        );
    }
    // malformed wrappers do not send
    for (pid, creds) in [
        (
            "copilot",
            vec![
                Value::Null,
                json!({"copilotAuth": null}),
                json!({"copilotAuth": {}}),
            ],
        ),
        (
            "kimi",
            vec![
                Value::Null,
                json!({"kimiAuth": {"credentials": null}}),
                json!({"kimiAuth": {"credentials": {}}}),
            ],
        ),
    ] {
        for c in creds {
            let http = FakeHttp::ok(json!({}));
            assert_eq!(usage(pid, &c, &http)["error"], "no credential", "{pid} {c}");
            assert_eq!(http.n(), 0);
        }
    }
}

// ===================================================================== core_followups provider contract

// core_followups: the strings core.py's _codex_token / ai_account_poll branch on
#[test]
fn core_followups_provider_contract() {
    let c = json!({"tokens": {"access_token": fake_jwt(json!({"exp": 1})), "refresh_token": "fixture", "account_id": "acct"}});
    let (n, why) = refresh_cred_at("codex", &c, &FakeHttp::new(rep(400, DEAD_BODY)), NOW);
    assert_eq!((n, why.as_deref()), (None, Some("login expired")));
    let (_, why) = refresh_cred_at("codex", &c, &FakeHttp::new(HttpReply::offline("x")), NOW);
    assert_eq!(why.as_deref(), Some("offline"));
    let (n, why) = refresh_cred_at(
        "codex",
        &c,
        &FakeHttp::ok(json!({"access_token": "new", "refresh_token": "r2"})),
        NOW,
    );
    assert_eq!(why, None);
    assert_eq!(n.unwrap()["tokens"]["access_token"], "new");
    let (_, why) = refresh_cred_at("codex", &c, &FakeHttp::new(HttpReply::text(451, "x")), NOW);
    assert_eq!(why.as_deref(), Some("refresh failed (451)"));
    // copilot: unknown expiry, not unrecoverable (preflight relies on both)
    assert_eq!(cred_expiry("copilot", &json!({})), None);
    assert!(!is_unrecoverable_at("copilot", &json!({}), NOW));
}

// ===================================================================== subscription dates

const T: i64 = 1798761600; // 2027-01-01T00:00:00Z
const ACCT: &str = "acct-FAKE-DO-NOT-USE";
const ISO: &str = "2027-01-01T00:00:00Z";

fn codex_sub() -> Value {
    json!({"tokens": {"access_token": "FAKE-ACCESS-DO-NOT-USE", "account_id": ACCT}})
}
fn cline_sub() -> Value {
    json!({"cline": {"token": "FAKE-CLINE-DO-NOT-USE"}})
}

/// subscription_dates_regression `run_with`: shape invariants on every result.
fn sub(pid: &str, cred: &Value, replies: Vec<HttpReply>) -> (Dict, Vec<Call>) {
    let http = FakeHttp::queued(replies);
    let out = fetch_subscription_at(pid, cred, &http, NOW);
    let keys = ["status", "event", "at", "source", "note"];
    let flags = [
        "day",
        "offline",
        "transport_denied",
        "rate_limited",
        "retry_after",
        "geo_blocked",
        "blocked_html",
    ];
    assert!(keys.iter().all(|k| out.contains_key(*k)), "{out:?}");
    assert!(
        out.keys()
            .all(|k| keys.contains(&k.as_str()) || flags.contains(&k.as_str())),
        "{out:?}"
    );
    if out["status"] == "unknown" {
        assert!(out["at"].is_null() && out["event"].is_null());
    } else {
        assert!(out["at"].is_i64());
        assert!(["ends", "renews", "period_end"].contains(&out["event"].as_str().unwrap()));
    }
    assert!(out["source"].is_string());
    assert!(!Value::Object(out.clone()).to_string().contains("FAKE"));
    (out, http.calls())
}
fn ok(v: Value) -> Vec<HttpReply> {
    vec![HttpReply::json(200, v)]
}
fn sev(o: &Dict) -> (Value, Value, Value) {
    (o["status"].clone(), o["event"].clone(), o["at"].clone())
}

#[test]
fn sub_codex_semantics() {
    let (o, calls) = sub(
        "codex",
        &codex_sub(),
        ok(json!({"active_until": ISO, "will_renew": true, "plan_type": "plus"})),
    );
    assert_eq!(sev(&o), (json!("known"), json!("renews"), json!(T)));
    assert_eq!(calls.len(), 1);
    let (o, _) = sub(
        "codex",
        &codex_sub(),
        ok(json!({"active_until": "2027-01-01T00:00:00+00:00", "will_renew": false})),
    );
    assert_eq!(
        (o["event"].clone(), o["at"].clone()),
        (json!("ends"), json!(T))
    );
    for v in [json!("true"), json!(1), Value::Null, json!("false")] {
        let (o, _) = sub(
            "codex",
            &codex_sub(),
            ok(json!({"active_until": ISO, "will_renew": v})),
        );
        assert_eq!(o["event"], "period_end");
    }
    let (o, _) = sub("codex", &codex_sub(), ok(json!({"active_until": ISO})));
    assert_eq!(o["event"], "period_end");
    // request bound to own account
    let (_, calls) = sub("codex", &codex_sub(), ok(json!({})));
    let c = &calls[0];
    assert_eq!(c.url, format!("{CODEX_SUBSCRIPTIONS}?account_id={ACCT}"));
    assert_eq!(c.h("chatgpt-account-id"), Some(ACCT));
    assert_eq!(c.h("Authorization"), Some("Bearer FAKE-ACCESS-DO-NOT-USE"));
    assert_eq!(
        (c.h("Origin"), c.h("Referer")),
        (Some("https://chatgpt.com"), Some("https://chatgpt.com/"))
    );
    assert!(c.body.is_none());
    let (_, calls) = sub(
        "codex",
        &json!({"tokens": {"access_token": "FAKE-A", "account_id": "a&b=c"}}),
        ok(json!({})),
    );
    assert!(calls[0].url.ends_with("?account_id=a%26b%3Dc"));
    for c in [
        json!({"tokens": {"access_token": "FAKE-A"}}),
        json!({"tokens": {"access_token": "FAKE-A", "account_id": 7}}),
        json!({"tokens": {"account_id": ACCT}}),
        Value::Null,
        json!(5),
        json!([]),
    ] {
        let (o, calls) = sub("codex", &c, vec![]);
        assert_eq!((o["status"].clone(), calls.len()), (json!("unknown"), 0));
    }
    let (o, _) = sub(
        "codex",
        &codex_sub(),
        ok(json!({"account_id": "someone-else", "will_renew": true, "active_until": ISO})),
    );
    assert_eq!(
        (o["status"].clone(), o["note"].clone()),
        (json!("unknown"), json!("account mismatch"))
    );
    let (o, _) = sub(
        "codex",
        &codex_sub(),
        ok(json!({"account_id": ACCT, "will_renew": true, "active_until": ISO})),
    );
    assert_eq!(o["status"], "known");
    let rec = json!({"active_until": ISO, "will_renew": true});
    for body in [
        json!([rec, rec]),
        json!([rec]),
        json!({"subscriptions": [rec]}),
        json!({"items": [rec, rec]}),
    ] {
        let (o, _) = sub("codex", &codex_sub(), ok(body));
        assert_eq!(o["status"], "unknown");
    }
    let (o, _) = sub(
        "codex",
        &codex_sub(),
        ok(json!({"active_until": null, "will_renew": false})),
    );
    assert_eq!(o["status"], "unknown");
}

#[test]
fn sub_codex_failure_flags_one_call() {
    let (o, calls) = sub(
        "codex",
        &codex_sub(),
        vec![HttpReply::text(429, "").with_header("Retry-After", "120")],
    );
    assert_eq!(
        (
            o["status"].clone(),
            o["rate_limited"].clone(),
            o["retry_after"].as_f64()
        ),
        (json!("unknown"), json!(true), Some(120.0))
    );
    assert_eq!(calls.len(), 1);
    let (o, _) = sub(
        "codex",
        &codex_sub(),
        vec![HttpReply::text(403, "<html>cloudflare</html>")],
    );
    assert_eq!(
        (o["blocked_html"].clone(), o["note"].clone()),
        (json!(true), json!("token rejected"))
    );
    let (o, _) = sub(
        "codex",
        &codex_sub(),
        vec![HttpReply::json(
            403,
            json!({"error": {"code": "unsupported_country"}}),
        )],
    );
    assert_eq!(o["geo_blocked"], true);
    let (o, calls) = sub("codex", &codex_sub(), vec![HttpReply::offline("URLError")]);
    assert_eq!(
        (o["offline"].clone(), o["note"].clone(), calls.len()),
        (json!(true), json!("offline"), 1)
    );
    let (o, _) = sub("codex", &codex_sub(), vec![HttpReply::text(500, "")]);
    assert_eq!(o["note"], "http error");
}

#[test]
fn sub_cline_semantics() {
    let (o, calls) = sub(
        "cline",
        &cline_sub(),
        ok(json!({"success": true, "data": {"currentPeriodEnd": "2027-01-01T00:00:00.000Z"}})),
    );
    assert_eq!(sev(&o), (json!("known"), json!("period_end"), json!(T)));
    assert_eq!(calls[0].url, CLINE_PLAN);
    let (o, _) = sub(
        "cline",
        &cline_sub(),
        ok(
            json!({"success": true, "data": {"cancelAt": ISO, "canceledAt": "2026-01-01T00:00:00Z"}}),
        ),
    );
    assert_eq!(
        (o["event"].clone(), o["at"].clone()),
        (json!("ends"), json!(T))
    );
    for body in [
        json!({"success": false, "data": {"currentPeriodEnd": ISO}}),
        json!({"data": null}),
        json!({"data": []}),
        json!({}),
        json!({"currentPeriodEnd": ISO}),
        json!({"success": true, "data": {"limits": [{"type": "monthly", "resetsAt": ISO}]}}),
        json!({"data": {"canceledAt": ISO}}),
    ] {
        let (o, _) = sub("cline", &cline_sub(), ok(body));
        assert_eq!(o["status"], "unknown");
    }
    let (o, calls) = sub("cline", &json!({"cline": {}}), vec![]);
    assert_eq!((o["status"].clone(), calls.len()), (json!("unknown"), 0));
}

#[test]
fn sub_strict_dates() {
    let at = |v: Value| {
        sub(
            "codex",
            &codex_sub(),
            ok(json!({"active_until": v, "will_renew": true})),
        )
        .0["at"]
            .clone()
    };
    for v in [
        json!(true),
        json!(false),
        json!("nan"),
        json!("inf"),
        json!("2027-01-01"),
        json!("2027-01-01T00:00:00"),
        json!("not a date"),
        json!(""),
        json!("1798761600"),
        json!(0),
        json!(-5),
        json!(1798761600000_i64),
        json!(1e30),
        json!([]),
        json!({}),
        json!("2027-13-01T00:00:00Z"),
    ] {
        assert_eq!(at(v.clone()), Value::Null, "{v}");
    }
    assert_eq!(at(json!(T)), json!(T));
    assert_eq!(at(json!(T as f64)), json!(T));
    assert_eq!(at(json!("2027-01-01T03:30:00+03:30")), json!(T));
}

#[test]
fn sub_others_send_nothing() {
    let (o, calls) = sub(
        "claude",
        &json!({"claudeAiOauth": {"accessToken": "FAKE-C", "expiresAt": T * 1000}}),
        vec![],
    );
    assert_eq!(
        (o["status"].clone(), o["note"].clone(), calls.len()),
        (json!("unknown"), json!("no oauth billing source"), 0)
    );
    for pid in provider_ids() {
        if ["codex", "cline", "glm", "railway", "windsurf", "devin"].contains(&pid) {
            continue;
        }
        let (o, calls) = sub(pid, &json!({"token": "FAKE-T"}), vec![]);
        assert_eq!(
            (o["status"].clone(), calls.len()),
            (json!("unknown"), 0),
            "{pid}"
        );
    }
    let (o, _) = sub(
        "kimi",
        &json!({"kimiAuth": {"credentials": {"access_token": "FAKE-KIMI"}}}),
        vec![],
    );
    assert_eq!(o["note"], "not supported");
    let (o, calls) = sub("nope", &codex_sub(), vec![]);
    assert_eq!(
        (o["note"].clone(), o["source"].clone(), calls.len()),
        (json!("unknown provider"), json!("none"), 0)
    );
}

#[test]
fn sub_cognition() {
    for pid in ["windsurf", "devin"] {
        let mut cred = Dict::new();
        cred.insert(pid.into(), json!({"apiKey": "FAKE-IDE"}));
        let (o, calls) = sub(
            pid,
            &Value::Object(cred),
            ok(json!({"userStatus": {"planStatus": {"planEnd": ISO}}})),
        );
        assert_eq!(
            (o["event"].clone(), o["at"].clone(), o["note"].clone()),
            (json!("period_end"), json!(T), json!("plan period"))
        );
        assert_eq!(o["source"], format!("{pid}:GetUserStatus/planEnd"));
        assert_eq!(calls.len(), 1);
        assert_eq!(calls[0].url, COGNITION_STATUS);
        let md = calls[0].body_json()["metadata"].clone();
        assert_eq!(
            (
                md["apiKey"].as_str(),
                md["ideName"].as_str(),
                md["extensionName"].as_str(),
                md["locale"].as_str()
            ),
            (Some("FAKE-IDE"), Some(pid), Some(pid), Some("en"))
        );
        assert!(calls[0].h("Authorization").is_none());
    }
    for body in [
        json!({"userStatus": {"planStatus": {"dailyQuotaResetAtUnix": T}}}),
        json!({"userStatus": {"planStatus": {"planEnd": "2027-01-01"}}}),
        json!({"planStatus": {"planEnd": ISO}}),
        json!({"userStatus": []}),
        json!({}),
    ] {
        let (o, _) = sub(
            "windsurf",
            &json!({"windsurf": {"apiKey": "FAKE-IDE"}}),
            ok(body),
        );
        assert_eq!(o["status"], "unknown");
    }
}

fn glm_body(extra: Value) -> Value {
    let mut base =
        json!({"status": "VALID", "inCurrentPeriod": true, "nextRenewTime": "2027-01-01"});
    for (k, v) in extra.as_object().unwrap() {
        base[k] = v.clone();
    }
    json!({"code": 200, "success": true, "data": [base]})
}

#[test]
fn sub_glm() {
    let glm = json!({"glm": {"apiKey": "FAKE-GLM"}});
    for (renew, event) in [
        (json!(1), "renews"),
        (json!(0), "ends"),
        (Value::Null, "period_end"),
    ] {
        let (o, calls) = sub("glm", &glm, ok(glm_body(json!({"autoRenew": renew}))));
        assert_eq!(o["status"], "unknown");
        assert_eq!(o["day"], json!({"date": "2027-01-01", "event": event}));
        assert_eq!(o["note"], "date only");
        assert_eq!(calls[0].url, GLM_SUBSCRIPTIONS[0].1);
        assert_eq!(calls[0].h("Authorization"), Some("Bearer FAKE-GLM"));
        assert!(calls[0].body.is_none());
    }
    let (o, _) = sub(
        "glm",
        &glm,
        ok(glm_body(json!({"nextRenewTime": ISO, "autoRenew": 1}))),
    );
    assert_eq!(sev(&o), (json!("known"), json!("renews"), json!(T)));
    let (o, _) = sub(
        "glm",
        &glm,
        ok(glm_body(json!({"autoRenew": 1, "paymentType": "WAIT_PAY"}))),
    );
    assert_eq!(o["day"]["event"], "period_end");
    let (o, _) = sub("glm", &glm, ok(glm_body(json!({"autoRenew": true}))));
    assert_eq!(o["day"]["event"], "period_end", "bool is not int");
    let cred = json!({"glm": {"apiKey": "FAKE-GLM", "customerId": "self"}});
    let one = glm_body(json!({}));
    let mut bad_success = one.clone();
    bad_success["success"] = json!(false);
    for body in [
        bad_success,
        json!({"data": [one["data"][0], one["data"][0]]}),
        glm_body(json!({"nextRenewTime": "2027-02-30"})),
        glm_body(json!({"nextRenewTime": "2027-01-01 12:30:00"})),
        glm_body(json!({"status": "EXPIRED"})),
        glm_body(json!({"inCurrentPeriod": null})),
        glm_body(json!({"customerId": "other"})),
        glm_body(json!({"nextRenewTime": null, "nextResetTime": T})),
        glm_body(json!({"nextRenewTime": 20270101})),
        json!({"data": {}}),
        json!({}),
        json!({"code": 500, "data": one["data"]}),
    ] {
        let (o, _) = sub("glm", &cred, ok(body.clone()));
        assert_eq!(o["status"], "unknown", "{body}");
        assert!(!o.contains_key("day"), "{body}");
    }
    let (_, calls) = sub(
        "glm",
        &json!({"glm": {"apiKey": "FAKE-GLM", "region": "cn"}}),
        ok(json!({})),
    );
    assert_eq!(calls[0].url, GLM_SUBSCRIPTIONS[1].1);
    for c in [
        json!({"glm": {"apiKey": "FAKE-GLM", "region": "evil"}}),
        json!({"glm": {}}),
        Value::Null,
    ] {
        let (o, calls) = sub("glm", &c, vec![]);
        assert_eq!((o["status"].clone(), calls.len()), (json!("unknown"), 0));
    }
    let (o, _) = sub("glm", &json!({"glm": {"apiKey": "K", "region": 5}}), vec![]);
    assert_eq!(o["note"], "unknown region");
}

fn railway_body(customer: Value, workspace: &str, extra: Option<(&str, Value)>) -> Value {
    let mut b = json!({"data": {"workspace": {"id": workspace, "customer": customer}}});
    if let Some((k, v)) = extra {
        b[k] = v;
    }
    b
}

#[test]
fn sub_railway() {
    let rw = json!({"railway": {"token": "FAKE-RAILWAY", "workspace_id": "workspace-test"}});
    let good = json!({"billingPeriod": {"end": ISO}, "subscriptions": []});
    let (o, calls) = sub(
        "railway",
        &rw,
        ok(railway_body(good.clone(), "workspace-test", None)),
    );
    assert_eq!(
        (o["event"].clone(), o["at"].clone(), o["note"].clone()),
        (json!("period_end"), json!(T), json!("billing period"))
    );
    assert_eq!(calls[0].url, RAILWAY_BILLING);
    let body = calls[0].body_json();
    assert_eq!(body["variables"], json!({"workspaceId": "workspace-test"}));
    assert!(
        body["query"]
            .as_str()
            .unwrap()
            .contains("workspace(workspaceId: $workspaceId)")
    );
    assert!(!body["query"].as_str().unwrap().contains("mutation"));
    for (s, ev, note) in [
        (json!({"cancelAt": ISO}), "ends", "scheduled cancellation"),
        (
            json!({"cancelAtPeriodEnd": true}),
            "ends",
            "scheduled cancellation",
        ),
        (
            json!({"nextInvoiceDate": ISO}),
            "period_end",
            "billing period",
        ),
    ] {
        let (o, _) = sub(
            "railway",
            &rw,
            ok(railway_body(
                json!({"billingPeriod": {"end": ISO}, "subscriptions": [s]}),
                "workspace-test",
                None,
            )),
        );
        assert_eq!(
            (o["event"].clone(), o["at"].clone(), o["note"].clone()),
            (json!(ev), json!(T), json!(note))
        );
    }
    let (o, _) = sub(
        "railway",
        &rw,
        ok(railway_body(
            json!({"subscriptions": [{"nextInvoiceDate": ISO}]}),
            "workspace-test",
            None,
        )),
    );
    assert_eq!(
        (o["event"].clone(), o["note"].clone()),
        (json!("period_end"), json!("next invoice"))
    );
    let mut past_due = good.clone();
    past_due["state"] = json!("PAST_DUE");
    for body in [
        railway_body(good.clone(), "other", None),
        railway_body(
            good.clone(),
            "workspace-test",
            Some(("errors", json!([{"message": "bad"}]))),
        ),
        railway_body(json!({"subscriptions": [{}, {}]}), "workspace-test", None),
        railway_body(
            json!({"subscriptions": [{"nextInvoiceDate": "2027-01-01"}]}),
            "workspace-test",
            None,
        ),
        railway_body(
            json!({"billingPeriod": {"end": "2027-01-01T00:00:00"}}),
            "workspace-test",
            None,
        ),
        railway_body(past_due, "workspace-test", None),
        json!({"data": {"workspace": null}}),
    ] {
        let (o, _) = sub("railway", &rw, ok(body.clone()));
        assert_eq!(o["status"], "unknown", "{body}");
    }
    let (o, calls) = sub(
        "railway",
        &json!({"railway": {"token": "FAKE-RAILWAY"}}),
        vec![],
    );
    assert_eq!((o["status"].clone(), calls.len()), (json!("unknown"), 0));
}

#[test]
fn sub_new_adapters_propagate_holds_without_retry() {
    let pairs = [
        ("glm", json!({"glm": {"apiKey": "FAKE-GLM"}})),
        (
            "railway",
            json!({"railway": {"token": "FAKE-RAILWAY", "workspace_id": "workspace-test"}}),
        ),
        ("windsurf", json!({"apiKey": "FAKE-IDE"})),
        ("devin", json!({"apiKey": "FAKE-IDE"})),
    ];
    for (pid, cred) in pairs {
        for (reply, flag) in [
            (
                HttpReply::text(429, "").with_header("Retry-After", "120"),
                "rate_limited",
            ),
            (HttpReply::text(403, "unsupported_country"), "geo_blocked"),
            (HttpReply::offline("network blocked"), "offline"),
            (HttpReply::offline("geo_blocked"), "transport_denied"),
        ] {
            let (o, calls) = sub(pid, &cred, vec![reply]);
            assert_eq!(o[flag], true, "{pid} {flag}");
            assert_eq!(calls.len(), 1);
        }
    }
}

// ===================================================================== secret hygiene

#[test]
fn no_secret_in_any_result() {
    let creds = [
        claude_cred(),
        codex_cred(),
        cred_for("cursor"),
        cred_for("copilot"),
        cred_for("cline"),
    ];
    let replies = [
        HttpReply::offline("URLError"),
        HttpReply::text(401, FAKE_ACCESS),
        HttpReply::text(403, &format!("<html>{FAKE_ACCESS}</html>")),
        HttpReply::text(500, FAKE_REFRESH),
        HttpReply::json(200, json!({"weird": FAKE_ACCESS})),
    ];
    for pid in ADAPTER_IDS {
        for c in &creds {
            for r in &replies {
                no_secret(&usage(pid, c, &FakeHttp::new(r.clone())));
                let (_, why) = refresh_cred_at(pid, c, &FakeHttp::new(r.clone()), NOW);
                assert!(!why.unwrap_or_default().contains("FAKE"));
            }
        }
    }
}
