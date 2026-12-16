//! Credential shape readers, expiry and staleness (aiproviders.py:406-533,
//! 1035-1101). Credentials stay `serde_json::Value`, are only ever read
//! here, and never formatted into any string this crate returns.

use crate::py::{
    Dict, b64_lenient, num, parse_iso_datetime, py_float, truthy, truthy_opt, unix_of,
};
use serde_json::Value;

/// aiproviders.py:57 — Claude refresh-token lifetime (~1363194 s) rounded up.
pub const CRED_MAX_STALE: f64 = 16.0 * 86400.0;

/// aiproviders.py:1065 — long-lived keys with no expiry at all.
pub const NEVER_EXPIRES: [&str; 4] = ["copilot", "windsurf", "devin", "cline"];

/// aiproviders.py:407-417 `_dict`: the credential as a dict, or None.
pub(crate) fn as_dict(cred: &Value) -> Option<&Dict> {
    cred.as_object()
}

/// aiproviders.py:420-422
pub fn claude_oauth(cred: &Value) -> Option<&Dict> {
    as_dict(cred)?.get("claudeAiOauth")?.as_object()
}

/// aiproviders.py:425-427
pub fn codex_tokens(cred: &Value) -> Option<&Dict> {
    as_dict(cred)?.get("tokens")?.as_object()
}

/// aiproviders.py:1068-1083 `_vendor_cred`: first wrapper that is a dict,
/// else the flat credential; None when the credential is not a dict.
pub fn vendor_cred<'a>(cred: &'a Value, wrappers: &[&str]) -> Option<&'a Dict> {
    let c = as_dict(cred)?;
    for w in wrappers {
        if let Some(Value::Object(o)) = c.get(*w) {
            return Some(o);
        }
    }
    Some(c)
}

/// aiproviders.py:1086-1090 `_kimi_cred`: wrapper, then nested `credentials`.
pub fn kimi_cred(cred: &Value) -> Option<&Dict> {
    let k = vendor_cred(cred, &["kimi", "kimiAuth"]);
    match k.and_then(|k| k.get("credentials")) {
        Some(Value::Object(n)) => Some(n),
        _ => k,
    }
}

/// aiproviders.py:1093-1101 `_token`: first non-blank string, stripped.
pub fn token<'a>(obj: Option<&'a Dict>, names: &[&str]) -> Option<&'a str> {
    let o = obj?;
    names.iter().find_map(|n| match o.get(*n) {
        Some(Value::String(s)) if !s.trim().is_empty() => Some(s.trim()),
        _ => None,
    })
}

/// Payload JSON of a JWT, unverified (aiproviders.py:437-441, 1186-1189).
/// Only a token string has a payload; anything else is None.
pub(crate) fn jwt_payload(tok: Option<&Value>) -> Option<Value> {
    let s = match tok {
        Some(Value::String(s)) => s.as_str(),
        _ => return None,
    };
    let seg = s.split('.').nth(1)?;
    let bytes = b64_lenient(seg)?;
    serde_json::from_slice::<Value>(&bytes).ok()
}

/// aiproviders.py:430-443 `_jwt_exp`: the `exp` claim, unverified. Not a
/// security decision: the token is ours and about to be sent back; we only
/// want to avoid a pointless round trip.
pub fn jwt_exp(tok: Option<&Value>) -> Option<f64> {
    let p = jwt_payload(tok)?;
    let exp = p.as_object()?.get("exp")?;
    if !truthy(exp) {
        return None;
    }
    py_float(exp)
}

fn jwt_exp_str(tok: Option<&str>) -> Option<f64> {
    jwt_exp(tok.map(|t| Value::String(t.to_string())).as_ref())
}

/// aiproviders.py:446-491 `cred_expiry`: access-token expiry (UNIX s) or
/// None when unknown. None is "cannot tell", never "expired".
pub fn cred_expiry(provider_id: &str, cred: &Value) -> Option<f64> {
    match provider_id {
        "claude" => {
            let v = py_float(claude_oauth(cred)?.get("expiresAt")?)?;
            (v != 0.0).then_some(v / 1000.0)
        }
        // The usage request sends the access token; id_token expiry is unrelated.
        "codex" => jwt_exp(codex_tokens(cred)?.get("access_token")),
        "cursor" => jwt_exp_str(token(
            vendor_cred(cred, &["cursor", "cursorAuth"]),
            &["accessToken", "access_token", "token"],
        )),
        "kimi" => {
            let k = kimi_cred(cred);
            for key in ["expires_at", "expiresAt", "expiry"] {
                if let Some(v) = num(k.and_then(|k| k.get(key))).filter(|v| *v != 0.0) {
                    // seconds that large would be year 33658: only milliseconds.
                    return Some(if v > 1e11 { v / 1000.0 } else { v });
                }
            }
            jwt_exp_str(token(k, &["access_token", "accessToken", "token"]))
        }
        _ => None,
    }
}

/// aiproviders.py:494-533 `is_unrecoverable` against the system clock.
pub fn is_unrecoverable(provider_id: &str, cred: &Value) -> bool {
    is_unrecoverable_at(provider_id, cred, nw_core::now_epoch())
}

/// aiproviders.py:494-533 `is_unrecoverable`: only a re-login can help.
/// Never-expiring vendors and unknown expiry are never unrecoverable.
pub fn is_unrecoverable_at(provider_id: &str, cred: &Value, now: f64) -> bool {
    if NEVER_EXPIRES.contains(&provider_id) {
        return false;
    }
    // `if not o: return False` — an empty object is falsy too.
    let shell = |o: &Dict, refresh: &str, access: &str| -> Option<bool> {
        if truthy_opt(o.get(refresh)) {
            return None; // fall through to the staleness rule
        }
        let exp = cred_expiry(provider_id, cred);
        Some(!(token(Some(o), &[access]).is_some() && exp.is_some_and(|e| e > now)))
    };
    let inner = match provider_id {
        "claude" => Some((claude_oauth(cred), "refreshToken", "accessToken")),
        "codex" => Some((codex_tokens(cred), "refresh_token", "access_token")),
        _ => None,
    };
    if let Some((o, refresh, access)) = inner {
        match o.filter(|o| !o.is_empty()) {
            None => return false,
            Some(o) => {
                if let Some(v) = shell(o, refresh, access) {
                    return v;
                }
            }
        }
    }
    match cred_expiry(provider_id, cred) {
        None => false,
        Some(exp) => exp < now - CRED_MAX_STALE,
    }
}

/// Local UTC offset for a naive datetime, like Python `.timestamp()`.
fn local_offset_for(dt: time::PrimitiveDateTime) -> time::UtcOffset {
    time::UtcOffset::local_offset_at(dt.assume_utc()).unwrap_or(time::UtcOffset::UTC)
}

/// aiproviders.py:1035-1050 `_parse_ts`: epoch seconds or ISO 8601; a naive
/// ISO string is local time (Python semantics).
pub fn parse_ts(v: Option<&Value>) -> Option<f64> {
    match v? {
        Value::Null => None,
        Value::Bool(b) => Some(if *b { 1.0 } else { 0.0 }),
        Value::Number(n) => n.as_f64(),
        other => {
            let s = crate::py::py_str(other).replace('Z', "+00:00");
            let p = parse_iso_datetime(&s)?;
            let off = p.offset.unwrap_or_else(|| local_offset_for(p.dt));
            Some(unix_of(p.dt, off))
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use base64::Engine;
    use serde_json::json;

    const NOW: f64 = 2_000_000_000.0;
    const FAKE: &str = "FAKE-ACCESS-DO-NOT-USE";

    pub(crate) fn jwt(payload: Value) -> String {
        let p = base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(payload.to_string());
        format!("synthetic.{p}.signature")
    }

    fn credential(pid: &str, exp: f64, access: bool, refresh: bool) -> Value {
        if pid == "claude" {
            let mut inner = json!({"expiresAt": exp * 1000.0});
            if access {
                inner["accessToken"] = json!(FAKE);
            }
            if refresh {
                inner["refreshToken"] = json!("FAKE-REFRESH-DO-NOT-USE");
            }
            return json!({"claudeAiOauth": inner});
        }
        let mut inner = json!({"id_token": jwt(json!({"exp": NOW - 100.0}))});
        if access {
            inner["access_token"] = json!(jwt(json!({"exp": exp})));
        }
        if refresh {
            inner["refresh_token"] = json!("FAKE-REFRESH-DO-NOT-USE");
        }
        json!({"tokens": inner})
    }

    // codex_expiry_regression.py (3)
    #[test]
    fn codex_expiry_uses_access_not_identity() {
        let c = json!({"tokens": {"id_token": jwt(json!({"exp": 100})), "access_token": jwt(json!({"exp": 200}))}});
        assert_eq!(cred_expiry("codex", &c), Some(200.0));
        let c = json!({"tokens": {"id_token": jwt(json!({"exp": 200})), "access_token": jwt(json!({"exp": 100}))}});
        assert_eq!(cred_expiry("codex", &c), Some(100.0));
        let c = json!({"tokens": {"id_token": jwt(json!({"exp": 200})), "access_token": "opaque"}});
        assert_eq!(cred_expiry("codex", &c), None);
    }

    // provider_credential_join_regression.py: is_unrecoverable cases
    #[test]
    fn future_access_without_refresh_not_dead() {
        for pid in ["claude", "codex"] {
            assert!(!is_unrecoverable_at(
                pid,
                &credential(pid, NOW + 7200.0, true, false),
                NOW
            ));
            assert!(!is_unrecoverable_at(
                pid,
                &credential(pid, NOW + 30.0, true, false),
                NOW
            ));
        }
    }

    #[test]
    fn expired_access_without_refresh_still_dead() {
        for pid in ["claude", "codex"] {
            for exp in [NOW, NOW - 1.0, NOW - CRED_MAX_STALE - 1.0] {
                assert!(
                    is_unrecoverable_at(pid, &credential(pid, exp, true, false), NOW),
                    "{pid} {exp}"
                );
            }
            // future metadata without an access token does not revive a shell
            assert!(is_unrecoverable_at(
                pid,
                &credential(pid, NOW + 7200.0, false, false),
                NOW
            ));
        }
    }

    #[test]
    fn refreshable_and_gutted_semantics() {
        for pid in ["claude", "codex"] {
            assert!(!is_unrecoverable_at(
                pid,
                &credential(pid, NOW - 60.0, true, true),
                NOW
            ));
            assert!(is_unrecoverable_at(
                pid,
                &credential(pid, 0.0, true, false),
                NOW
            ));
            assert!(is_unrecoverable_at(
                pid,
                &credential(pid, NOW - CRED_MAX_STALE - 1.0, true, true),
                NOW
            ));
            assert!(!is_unrecoverable_at(
                pid,
                &json!({"unrecognized": true}),
                NOW
            ));
        }
    }

    // ai_accounts t15 is_unrecoverable window
    #[test]
    fn unrecoverable_window() {
        let c = |s: f64, refresh: bool| {
            let mut o = json!({"accessToken": FAKE, "expiresAt": (s * 1000.0) as i64, "subscriptionType": "max"});
            if refresh {
                o["refreshToken"] = json!("R");
            }
            json!({"claudeAiOauth": o})
        };
        let mx = CRED_MAX_STALE;
        assert!(is_unrecoverable_at(
            "claude",
            &c(NOW - mx - 86400.0, true),
            NOW
        ));
        assert!(!is_unrecoverable_at("claude", &c(NOW - 60.0, true), NOW));
        assert!(!is_unrecoverable_at("claude", &c(NOW + 3600.0, true), NOW));
        assert!(!is_unrecoverable_at(
            "claude",
            &c(NOW - mx / 2.0, true),
            NOW
        ));
        assert!(is_unrecoverable_at("claude", &c(0.0, false), NOW));
        assert!(!is_unrecoverable_at("claude", &json!({"nonsense": 1}), NOW));
        assert_eq!(CRED_MAX_STALE, 1_382_400.0);
    }

    // provider_credential_join: kimi wrappers + nested JWT expiry
    #[test]
    fn kimi_expiry_shapes() {
        let inner = json!({"access_token": FAKE, "expires_at": NOW + 7200.0});
        for c in [
            inner.clone(),
            json!({"kimi": inner}),
            json!({"kimiAuth": inner}),
            json!({"kimiAuth": {"credentials": inner, "device_id": "FAKE-DEVICE"}}),
        ] {
            assert_eq!(cred_expiry("kimi", &c), Some(NOW + 7200.0));
        }
        let c = json!({"kimiAuth": {"credentials": {"access_token": jwt(json!({"exp": NOW + 7200.0}))}}});
        assert_eq!(cred_expiry("kimi", &c), Some(NOW + 7200.0));
        assert_eq!(
            cred_expiry("kimi", &json!({"expiresAt": 1_900_000_000_000_i64})),
            Some(1_900_000_000.0)
        );
    }

    // ai_provider_adapters t20: no expiry in the shape -> None; never unrecoverable
    #[test]
    fn expiry_none_when_unknown() {
        let shapes = [
            json!({}),
            Value::Null,
            json!("string"),
            json!(7),
            json!({"accessToken": FAKE}),
            json!({"apiKey": FAKE}),
            json!({"token": FAKE}),
            json!({"oauth_token": FAKE}),
            json!({"access_token": FAKE}),
        ];
        for pid in ["cursor", "copilot", "windsurf", "devin", "kimi", "cline"] {
            for c in &shapes {
                assert_eq!(cred_expiry(pid, c), None, "{pid} {c}");
                assert!(!is_unrecoverable_at(pid, c, NOW));
            }
        }
        // a stale-looking jwt on a never-expires vendor is still not dead
        let c = json!({"token": jwt(json!({"exp": 1}))});
        assert!(!is_unrecoverable_at("cline", &c, NOW));
        // cursor with a long-past JWT is dead
        let c = json!({"cursor": {"accessToken": jwt(json!({"exp": 1}))}});
        assert_eq!(cred_expiry("cursor", &c), Some(1.0));
        assert!(is_unrecoverable_at("cursor", &c, NOW));
    }

    #[test]
    fn jwt_edge_cases() {
        for t in ["", "a", "a.b", "a.!!!.c", "a.e30.c"] {
            assert_eq!(jwt_exp(Some(&json!(t))), None, "{t}");
        }
        assert_eq!(jwt_exp(Some(&json!(5))), None);
        assert_eq!(
            jwt_exp(Some(&json!(jwt(json!({"exp": "123"}))))),
            Some(123.0)
        );
        assert_eq!(jwt_exp(Some(&json!(jwt(json!({"exp": 0}))))), None);
        assert_eq!(jwt_exp(Some(&json!(jwt(json!([1, 2]))))), None);
        // padded payload also decodes
        let p = base64::engine::general_purpose::URL_SAFE.encode(r#"{"exp":42}"#);
        assert_eq!(jwt_exp(Some(&json!(format!("h.{p}.s")))), Some(42.0));
    }

    #[test]
    fn shape_readers() {
        let c = json!({"cursor": {"accessToken": " T "}, "accessToken": "X"});
        assert_eq!(
            token(vendor_cred(&c, &["cursor", "cursorAuth"]), &["accessToken"]),
            Some("T")
        );
        assert_eq!(vendor_cred(&json!(3), &["a"]), None);
        assert_eq!(
            token(
                vendor_cred(&json!({"cursor": 5, "token": "F"}), &["cursor"]),
                &["token"]
            ),
            Some("F")
        );
        assert_eq!(
            token(Some(json!({"a": "  "}).as_object().unwrap()), &["a"]),
            None
        );
        assert!(
            kimi_cred(&json!({"kimiAuth": {"credentials": null}}))
                .unwrap()
                .contains_key("credentials")
        );
    }

    #[test]
    fn parse_ts_shapes() {
        assert_eq!(parse_ts(Some(&json!(5))), Some(5.0));
        assert_eq!(
            parse_ts(Some(&json!("2027-01-01T00:00:00Z"))),
            Some(1798761600.0)
        );
        assert_eq!(parse_ts(Some(&json!("garbage"))), None);
        assert_eq!(parse_ts(Some(&Value::Null)), None);
        assert_eq!(parse_ts(None), None);
    }
}
