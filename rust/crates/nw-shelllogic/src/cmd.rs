//! The renderer → main `cmd` channel (main.js:1291-1435, 1482-1536): a
//! CLOSED verb table. Every forwarded message is rebuilt from validated
//! fields; extra fields are dropped; unknown verbs never reach the sidecar.
//! Rejected payloads are never echoed into a decision, a log or a Debug
//! string — only the verb name (an id typed into the wrong box is exactly
//! the shape a pasted credential arrives in).

use serde_json::{Map, Value, json};

use crate::validate::{MAX_COPY, MAX_KEY, MAX_LABEL, js_number_to_string, safe_key, safe_text};

/// main.js:1292 — fixed lookup destinations only.
pub const OPEN_HOSTS: [&str; 5] = [
    "bgpview.io",
    "ipqualityscore.com",
    "scamalytics.com",
    "bgp.he.net",
    "ping.pe",
];

/// main.js:1240
pub const BILLING_VERBS: [(&str, BillingAction); 3] = [
    ("billing_open", BillingAction::Open),
    ("billing_collect", BillingAction::Collect),
    ("billing_forget", BillingAction::Forget),
];

/// main.js:1350-1386 `AI_COMMANDS` keys (refusal answers `ai_error`).
pub const AI_VERBS: [&str; 9] = [
    "ai_refresh",
    "ai_accounts_list",
    "ai_providers",
    "ai_login",
    "ai_account_add",
    "ai_account_remove",
    "ai_account_rename",
    "ai_account_login",
    "ai_account_refresh",
];

/// main.js:1407-1421 `RENDERER_COMMANDS` keys (refusal is silent).
pub const RENDERER_VERBS: [&str; 4] = ["refresh", "checks", "net_toggle", "copy"];

/// DNS tools (nw-engine-dns). A refusal is silent, like `RENDERER_VERBS`.
pub const DNS_VERBS: [&str; 13] = [
    "dns_refresh",
    "dns_apply",
    "dns_auto",
    "dns_previous",
    "dns_add",
    "dns_remove",
    "dns_bench",
    "dns_site",
    "dns_diagnose",
    "dns_rule_add",
    "dns_rule_remove",
    "dns_profile_set",
    "dns_encrypt",
];

/// Longest DNS name.
const MAX_HOST: usize = 253;

/// Verbs the sidecar understands that the UI must NOT be able to reach
/// (main.js:1398-1405). Listed for tests; never consulted to allow anything.
pub const NOT_FORWARDED: [&str; 6] = [
    "ai_cred_scan",
    "ai_cred_import",
    "ai_windsurf_cached",
    "ai_login_cancel",
    "open_log",
    "style_pane",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BillingAction {
    Open,
    Collect,
    Forget,
}

/// What the shell must do with one `cmd` message.
#[derive(Debug, Clone, PartialEq)]
pub enum CmdDecision {
    /// main.js:1483 `app.quit()`.
    Quit,
    /// main.js:1492 `shell.openExternal(href)` — already validated.
    Open(String),
    /// Refused `open`; trace `cmd refused open` (no URL).
    RefusedOpen,
    /// main.js:1504-1508 → `billingCommand(action, id)`.
    Billing { action: BillingAction, id: String },
    /// main.js:1535 — write this object (one NDJSON line) to the sidecar.
    Sidecar(Value),
    /// main.js:1506/1531 — answer the renderer with [`ai_refuse_message`].
    RefuseAi(String),
    /// main.js:1532 — silent refusal; trace `cmd refused <verb>`.
    RefuseSilent(String),
    /// main.js:1517-1523 — unknown verb; trace `cmd dropped unknown verb <verb|null>`.
    DropUnknown(Option<String>),
}

/// main.js:1432-1435 `aiRefuse`: fixed reason, never the offending value.
pub fn ai_refuse_message(verb: &str) -> Value {
    json!({ "t": "ai_error", "cmd": verb, "error": "invalid arguments" })
}

/// main.js:1484-1494: https only, host exactly one of `OPEN_HOSTS`, no
/// userinfo, no port other than the default. Returns the href to open.
///
/// A deliberately strict subset of the WHATWG parser the JS used: inputs the
/// browser would *repair* (tabs/newlines inside, `\` separators, `https:host`
/// without slashes, percent-escapes or IDN in the host, non-ASCII in the
/// path) are refused rather than repaired. Every URL the UI builds is plain
/// ASCII `https://host/...`, so nothing legitimate is lost; see report.
pub fn validate_open_url(raw: &str) -> Option<String> {
    // WHATWG strips leading/trailing C0 controls and spaces.
    let s = raw.trim_matches(|c: char| c <= ' ');
    let scheme_end = s.find(':')?;
    if !s[..scheme_end].eq_ignore_ascii_case("https") {
        return None;
    }
    let rest = s[scheme_end + 1..].strip_prefix("//")?;
    let auth_end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(auth_end);
    if authority.is_empty() || authority.contains(['@', '\\', '%', '[', ']']) {
        return None;
    }
    let (host, port) = match authority.split_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (authority, None),
    };
    if let Some(p) = port {
        // `:` alone and `:443` (any zero padding) normalise to no port.
        let default = p.is_empty()
            || (p.bytes().all(|b| b.is_ascii_digit()) && p.trim_start_matches('0') == "443");
        if !default {
            return None;
        }
    }
    let host = host.to_ascii_lowercase();
    if !host.is_ascii() || !OPEN_HOSTS.contains(&host.as_str()) {
        return None;
    }
    if tail
        .chars()
        .any(|c| !c.is_ascii() || c <= ' ' || c == '\u{7f}' || c == '\\')
    {
        return None;
    }
    let tail = if tail.starts_with('/') {
        tail.to_string()
    } else {
        format!("/{tail}")
    };
    Some(format!("https://{host}{tail}"))
}

fn field<'a>(c: &'a Map<String, Value>, k: &str) -> Option<&'a Value> {
    c.get(k)
}

/// One AI builder (main.js:1350-1386). `None` = an argument did not pass.
fn build_ai(name: &str, c: &Map<String, Value>) -> Option<Map<String, Value>> {
    let mut out = Map::new();
    match name {
        "ai_refresh" | "ai_accounts_list" | "ai_providers" => {}
        "ai_login" => {
            out.insert("which".into(), safe_key(field(c, "which"), MAX_KEY)?.into());
        }
        "ai_account_add" => {
            out.insert(
                "provider".into(),
                safe_key(field(c, "provider"), MAX_KEY)?.into(),
            );
            // A blank label lets the vault name the account after its provider.
            match field(c, "label") {
                None | Some(Value::Null) => {}
                Some(Value::String(s)) if s.is_empty() => {}
                l => {
                    out.insert("label".into(), safe_text(l, MAX_LABEL)?.into());
                }
            }
        }
        "ai_account_remove" | "ai_account_login" | "ai_account_refresh" => {
            out.insert("id".into(), safe_key(field(c, "id"), MAX_KEY)?.into());
        }
        "ai_account_rename" => {
            let id = safe_key(field(c, "id"), MAX_KEY)?;
            let label = safe_text(field(c, "label"), MAX_LABEL)?;
            out.insert("id".into(), id.into());
            out.insert("label".into(), label.into());
        }
        _ => return None,
    }
    Some(out)
}

/// One renderer builder (main.js:1407-1421).
fn build_renderer(name: &str, c: &Map<String, Value>) -> Option<Map<String, Value>> {
    let mut out = Map::new();
    match name {
        "refresh" | "checks" | "net_toggle" => {}
        "copy" => {
            // A finite number is stringified: the sidecar's clipboard write
            // calls .strip() on whatever arrives.
            let raw = match field(c, "text") {
                Some(Value::Number(n)) => n
                    .as_f64()
                    .filter(|f| f.is_finite())
                    .map(|f| Value::String(js_number_to_string(f))),
                other => other.cloned(),
            };
            out.insert("text".into(), safe_text(raw.as_ref(), MAX_COPY)?.into());
        }
        _ => return None,
    }
    Some(out)
}

/// One DNS builder. The engine validates again (known id, real address).
fn build_dns(name: &str, c: &Map<String, Value>) -> Option<Map<String, Value>> {
    let mut out = Map::new();
    let mut key = |k: &str, max: usize| -> Option<()> {
        out.insert(k.into(), safe_key(field(c, k), max)?.into());
        Some(())
    };
    match name {
        "dns_refresh" | "dns_auto" | "dns_previous" | "dns_bench" => {}
        "dns_apply" | "dns_remove" => key("id", MAX_KEY)?,
        "dns_site" => key("host", MAX_HOST)?,
        "dns_rule_remove" => key("domain", MAX_HOST)?,
        "dns_rule_add" => {
            key("domain", MAX_HOST)?;
            key("id", MAX_KEY)?;
        }
        "dns_diagnose" => {
            if field(c, "host").is_some_and(|v| !v.is_null()) {
                key("host", MAX_HOST)?;
            }
        }
        // `null` forgets the saved profile.
        "dns_profile_set" => match field(c, "id") {
            Some(Value::Null) => {
                out.insert("id".into(), Value::Null);
            }
            _ => key("id", MAX_KEY)?,
        },
        "dns_add" => {
            for k in ["name", "servers"] {
                out.insert(k.into(), safe_text(field(c, k), MAX_KEY)?.into());
            }
        }
        "dns_encrypt" => {
            out.insert("on".into(), field(c, "on")?.as_bool()?.into());
        }
        _ => return None,
    }
    Some(out)
}

/// main.js:1482-1536: decide what one `cmd` message does.
pub fn dispatch(msg: &Value) -> CmdDecision {
    let obj = msg.as_object();
    let verb = obj.and_then(|o| o.get("cmd")).and_then(Value::as_str);
    if verb == Some("quit") {
        return CmdDecision::Quit;
    }
    if verb == Some("open") {
        let url = obj.and_then(|o| o.get("url")).and_then(Value::as_str);
        return match url.and_then(validate_open_url) {
            Some(href) => CmdDecision::Open(href),
            None => CmdDecision::RefusedOpen,
        };
    }
    let (Some(name), Some(c)) = (verb, obj) else {
        // Non-object message or non-string verb: `name` is null in JS.
        return CmdDecision::DropUnknown(verb.map(str::to_string));
    };
    if let Some((_, action)) = BILLING_VERBS.iter().find(|(v, _)| *v == name) {
        return match safe_key(c.get("id"), MAX_KEY) {
            Some(id) => CmdDecision::Billing {
                action: *action,
                id,
            },
            None => CmdDecision::RefuseAi(name.to_string()),
        };
    }
    let is_ai = AI_VERBS.contains(&name);
    let fields = if is_ai {
        build_ai(name, c)
    } else if RENDERER_VERBS.contains(&name) {
        build_renderer(name, c)
    } else if DNS_VERBS.contains(&name) {
        build_dns(name, c)
    } else {
        return CmdDecision::DropUnknown(Some(name.to_string()));
    };
    match fields {
        Some(f) => {
            let mut out = Map::new();
            out.insert("cmd".into(), name.into());
            out.extend(f);
            CmdDecision::Sidecar(Value::Object(out))
        }
        None if is_ai => CmdDecision::RefuseAi(name.to_string()),
        None => CmdDecision::RefuseSilent(name.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn dns_commands_are_rebuilt_or_refused() {
        let sent = |v: Value| match dispatch(&v) {
            CmdDecision::Sidecar(v) => Some(v),
            _ => None,
        };
        for ok in [
            json!({"cmd": "dns_refresh"}),
            json!({"cmd": "dns_apply", "id": "403"}),
            json!({"cmd": "dns_add", "name": "My DNS", "servers": "9.9.9.9,1.1.1.1"}),
            json!({"cmd": "dns_site", "host": "github.com"}),
            json!({"cmd": "dns_diagnose"}),
            json!({"cmd": "dns_diagnose", "host": "github.com"}),
            json!({"cmd": "dns_rule_add", "domain": "openai.com", "id": "shecan"}),
            json!({"cmd": "dns_profile_set", "id": null}),
            json!({"cmd": "dns_encrypt", "on": true}),
        ] {
            assert_eq!(sent(ok.clone()), Some(ok.clone()), "{ok}");
        }
        let extra = json!({"cmd": "dns_auto", "x": "DO_NOT_FORWARD"});
        assert_eq!(sent(extra), Some(json!({"cmd": "dns_auto"})));
        for bad in [
            json!({"cmd": "dns_apply"}),
            json!({"cmd": "dns_apply", "id": "a; calc"}),
            json!({"cmd": "dns_site", "host": "a.com'; calc"}),
            json!({"cmd": "dns_rule_add", "domain": "a.com"}),
            json!({"cmd": "dns_profile_set"}),
            json!({"cmd": "dns_encrypt", "on": "yes"}),
            json!({"cmd": "dns_add", "name": "x", "servers": ["1.1.1.1"]}),
        ] {
            assert_eq!(sent(bad.clone()), None, "{bad}");
        }
    }

    // ---- port of tests/k1_open_regression.mjs (6 assertions)

    fn open(v: Value) -> CmdDecision {
        dispatch(&json!({ "cmd": "open", "url": v }))
    }

    #[test]
    fn k1_open_policy() {
        let mut opened = vec![];
        for host in OPEN_HOSTS {
            for u in [
                format!("https://{host}/ip/1.1.1.1#map"),
                format!("https://{host}:443/ip/1.1.1.1"),
            ] {
                if let CmdDecision::Open(h) = open(json!(u)) {
                    opened.push(h);
                }
            }
        }
        assert_eq!(opened.len(), 10, "lookup HTTPS + default 443 accepted");
        assert_eq!(
            opened[1], "https://bgpview.io/ip/1.1.1.1",
            "default port normalised away"
        );
        let rejected = [
            json!("https://claude.ai/?token=DO_NOT_LOG"),
            json!("https://bgpview.io.evil.test/"),
            json!("https://evilbgpview.io/"),
            json!("https://sub.bgpview.io/"),
            json!("http://bgpview.io/"),
            json!("https://bgpview.io:444/"),
            json!("https://user:DO_NOT_LOG@bgpview.io/"),
            json!("https://***@evil.test/"),
            json!("https://bgpview.io./"),
            json!("file:///etc/passwd"),
            json!("javascript:alert(1)"),
            json!("ms-msdt:DO_NOT_LOG"),
            json!("//bgpview.io/"),
            json!(""),
            json!(null),
            Value::Null, // undefined → absent field below
            json!(7),
            json!({ "toString": "throws" }),
            json!("https://[::1]/"),
            json!("https://127.0.0.1/"),
            json!("not a URL DO_NOT_LOG"),
        ];
        assert_eq!(rejected.len(), 21);
        for (i, u) in rejected.iter().enumerate() {
            let d = if i == 15 {
                dispatch(&json!({ "cmd": "open" }))
            } else {
                open(u.clone())
            };
            assert_eq!(d, CmdDecision::RefusedOpen, "refuse {u}");
            // open never falls through to the sidecar, and no decision carries the payload
            assert!(!format!("{d:?}").contains("DO_NOT_LOG"));
        }
    }

    #[test]
    fn open_url_edge_cases() {
        let ok = |s: &str| validate_open_url(s);
        assert_eq!(
            ok("HTTPS://BGPVIEW.IO/x"),
            Some("https://bgpview.io/x".into())
        );
        assert_eq!(ok("  https://ping.pe  "), Some("https://ping.pe/".into()));
        assert_eq!(
            ok("https://ping.pe?q=1"),
            Some("https://ping.pe/?q=1".into())
        );
        assert_eq!(ok("https://ping.pe:/a"), Some("https://ping.pe/a".into()));
        assert_eq!(
            ok("https://ping.pe:0443/a"),
            Some("https://ping.pe/a".into())
        );
        for bad in [
            "https://ping.pe:80/",
            "https://ping.pe:44a/",
            "https:ping.pe/",
            "https:\\\\ping.pe/",
            "https://ping%2Epe/",
            "https://ping.pe/a b",
            "https://ping.pe/\u{e9}",
            "https://ping.pe/a\\b",
            "https://",
            "https://@ping.pe/",
        ] {
            assert_eq!(ok(bad), None, "{bad}");
        }
    }

    // ---- verb table

    #[test]
    fn quit_and_unknown() {
        assert_eq!(dispatch(&json!({"cmd":"quit"})), CmdDecision::Quit);
        assert_eq!(
            dispatch(&json!({"cmd":"constructor"})),
            CmdDecision::DropUnknown(Some("constructor".into()))
        );
        assert_eq!(
            dispatch(&json!({"cmd":"__proto__"})),
            CmdDecision::DropUnknown(Some("__proto__".into()))
        );
        assert_eq!(dispatch(&json!({"cmd":5})), CmdDecision::DropUnknown(None));
        assert_eq!(dispatch(&json!("refresh")), CmdDecision::DropUnknown(None));
        assert_eq!(dispatch(&json!(null)), CmdDecision::DropUnknown(None));
        for v in NOT_FORWARDED {
            assert_eq!(
                dispatch(&json!({"cmd": v, "hwnd": 1})),
                CmdDecision::DropUnknown(Some(v.into())),
                "{v}"
            );
        }
    }

    #[test]
    fn simple_verbs_rebuilt_without_extra_fields() {
        for v in [
            "refresh",
            "checks",
            "net_toggle",
            "ai_refresh",
            "ai_accounts_list",
            "ai_providers",
        ] {
            assert_eq!(
                dispatch(&json!({"cmd": v, "evil": "x"})),
                CmdDecision::Sidecar(json!({"cmd": v})),
                "{v}"
            );
        }
    }

    #[test]
    fn copy_builder() {
        assert_eq!(
            dispatch(&json!({"cmd":"copy","text":" 1.1.1.1 "})),
            CmdDecision::Sidecar(json!({"cmd":"copy","text":"1.1.1.1"}))
        );
        assert_eq!(
            dispatch(&json!({"cmd":"copy","text":12.5})),
            CmdDecision::Sidecar(json!({"cmd":"copy","text":"12.5"}))
        );
        assert_eq!(
            dispatch(&json!({"cmd":"copy","text":0})),
            CmdDecision::Sidecar(json!({"cmd":"copy","text":"0"}))
        );
        assert_eq!(
            dispatch(&json!({"cmd":"copy","text":"a\nb"})),
            CmdDecision::RefuseSilent("copy".into())
        );
        assert_eq!(
            dispatch(&json!({"cmd":"copy","text":"x".repeat(257)})),
            CmdDecision::RefuseSilent("copy".into())
        );
        assert_eq!(
            dispatch(&json!({"cmd":"copy"})),
            CmdDecision::RefuseSilent("copy".into())
        );
        assert_eq!(
            dispatch(&json!({"cmd":"copy","text":true})),
            CmdDecision::RefuseSilent("copy".into())
        );
    }

    #[test]
    fn ai_builders() {
        let d = |v: Value| dispatch(&v);
        assert_eq!(
            d(json!({"cmd":"ai_login","which":"claude"})),
            CmdDecision::Sidecar(json!({"cmd":"ai_login","which":"claude"}))
        );
        assert_eq!(
            d(json!({"cmd":"ai_login","which":"../x"})),
            CmdDecision::RefuseAi("ai_login".into())
        );
        assert_eq!(
            d(json!({"cmd":"ai_account_add","provider":"codex"})),
            CmdDecision::Sidecar(json!({"cmd":"ai_account_add","provider":"codex"}))
        );
        assert_eq!(
            d(json!({"cmd":"ai_account_add","provider":"codex","label":""})),
            CmdDecision::Sidecar(json!({"cmd":"ai_account_add","provider":"codex"}))
        );
        assert_eq!(
            d(json!({"cmd":"ai_account_add","provider":"codex","label":null})),
            CmdDecision::Sidecar(json!({"cmd":"ai_account_add","provider":"codex"}))
        );
        assert_eq!(
            d(json!({"cmd":"ai_account_add","provider":"codex","label":" Work "})),
            CmdDecision::Sidecar(json!({"cmd":"ai_account_add","provider":"codex","label":"Work"}))
        );
        assert_eq!(
            d(json!({"cmd":"ai_account_add","provider":"codex","label":"   "})),
            CmdDecision::RefuseAi("ai_account_add".into())
        );
        assert_eq!(
            d(json!({"cmd":"ai_account_add","provider":"codex","label":5})),
            CmdDecision::RefuseAi("ai_account_add".into())
        );
        assert_eq!(
            d(json!({"cmd":"ai_account_add"})),
            CmdDecision::RefuseAi("ai_account_add".into())
        );
        for v in [
            "ai_account_remove",
            "ai_account_login",
            "ai_account_refresh",
        ] {
            assert_eq!(
                d(json!({"cmd": v, "id": "a-1", "x": 1})),
                CmdDecision::Sidecar(json!({"cmd": v, "id": "a-1"}))
            );
            assert_eq!(
                d(json!({"cmd": v, "id": "a/1"})),
                CmdDecision::RefuseAi(v.into())
            );
        }
        assert_eq!(
            d(json!({"cmd":"ai_account_rename","id":"a1","label":"New"})),
            CmdDecision::Sidecar(json!({"cmd":"ai_account_rename","id":"a1","label":"New"}))
        );
        assert_eq!(
            d(json!({"cmd":"ai_account_rename","id":"a1"})),
            CmdDecision::RefuseAi("ai_account_rename".into())
        );
        // key order: cmd first (NDJSON line matches JS spread order)
        let CmdDecision::Sidecar(v) = d(json!({"label":"L","cmd":"ai_account_rename","id":"a1"}))
        else {
            panic!()
        };
        assert_eq!(
            serde_json::to_string(&v).unwrap(),
            r#"{"cmd":"ai_account_rename","id":"a1","label":"L"}"#
        );
    }

    #[test]
    fn billing_verbs() {
        assert_eq!(
            dispatch(&json!({"cmd":"billing_collect","id":"acc.1"})),
            CmdDecision::Billing {
                action: BillingAction::Collect,
                id: "acc.1".into()
            }
        );
        assert_eq!(
            dispatch(&json!({"cmd":"billing_open","id":"..x"})),
            CmdDecision::RefuseAi("billing_open".into())
        );
        assert_eq!(
            dispatch(&json!({"cmd":"billing_forget"})),
            CmdDecision::RefuseAi("billing_forget".into())
        );
        assert_eq!(
            ai_refuse_message("billing_open"),
            json!({"t":"ai_error","cmd":"billing_open","error":"invalid arguments"})
        );
    }

    #[test]
    fn refusals_never_carry_payload() {
        let secret = "sk-ant-DO_NOT_LOG";
        for m in [
            json!({"cmd":"ai_account_remove","id": format!("{secret}/x")}),
            json!({"cmd":"copy","text": format!("{secret}\nx")}),
            json!({"cmd":"billing_open","id": format!("..{secret}")}),
            json!({"cmd":"open","url": format!("https://evil.test/{secret}")}),
        ] {
            let d = dispatch(&m);
            assert!(!format!("{d:?}").contains("DO_NOT_LOG"), "{d:?}");
        }
    }
}
