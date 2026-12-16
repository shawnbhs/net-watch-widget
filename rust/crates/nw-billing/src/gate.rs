//! The egress gate: `containmentOk` (billing.js:59-71) and the proof today's
//! Electron main hands it (main.js:1227-1231), which keeps billing BLOCKED.

use serde_json::{Value, json};

/// billing.js:215/237/252 `open`/`collect` blocked reason (also the gate's only text).
pub const BLOCKED_REASON: &str = "browser IPv4-only same-egress transport not verified";
/// billing.js:219 — `setProxy({mode:'direct'})` failed.
pub const DIRECT_UNAVAILABLE: &str = "direct browser transport unavailable";

/// Where the proof comes from. Today only [`BlockedContainment`] exists:
/// nothing in this build can prove the web view shares the sidecar's IPv4
/// egress (main.js:1227-1228 ponytail), so the gate stays closed.
pub trait Containment: Send + Sync {
    /// `verifyContainment()`; `last_net` is `lastNet` (`net` msg + `seenAt` ms).
    fn verify(&self, last_net: Option<&Value>) -> Value;
}

/// main.js:1229-1231: the hard-blocked proof, built from `lastNet`.
pub struct BlockedContainment;

impl Containment for BlockedContainment {
    fn verify(&self, last_net: Option<&Value>) -> Value {
        blocked_proof(last_net)
    }
}

/// main.js:1229-1231 verbatim. `cc`/`ip` are missing (JS `undefined`) when
/// `lastNet` lacks them.
pub fn blocked_proof(last_net: Option<&Value>) -> Value {
    let field = |k: &str| last_net.and_then(|n| n.get(k)).cloned();
    let seen = last_net
        .and_then(|n| n.get("seenAt"))
        .and_then(Value::as_f64)
        .unwrap_or(0.0);
    let mut p = json!({
        "ok": false, "ipv4Only": false, "sameEgress": false, "direct": false,
        "blocked": true, "iran": null, "expiresAt": seen + 5000.0,
    });
    if let Some(o) = p.as_object_mut() {
        for (to, from) in [("cc", "code"), ("ip", "ip")] {
            if let Some(v) = field(from).filter(|v| !v.is_null()) {
                o.insert(to.into(), v);
            }
        }
    }
    p
}

/// IPv4 dotted quad, each part `\d{1,3}` and <= 255 (billing.js:66-67).
fn ipv4(s: &str) -> bool {
    let parts: Vec<&str> = s.split('.').collect();
    parts.len() == 4
        && parts.iter().all(|p| {
            (1..=3).contains(&p.len())
                && p.bytes().all(|b| b.is_ascii_digit())
                && p.parse::<u16>().is_ok_and(|n| n <= 255)
        })
}

/// billing.js:59-71 `containmentOk`, pure: every field must be exactly right
/// and the proof must expire within 5 s of `now_ms`.
pub fn containment_ok(p: &Value, now_ms: f64) -> bool {
    let t = |k: &str| p.get(k) == Some(&Value::Bool(true));
    let f = |k: &str| p.get(k) == Some(&Value::Bool(false));
    let cc_ok = p.get("cc").and_then(Value::as_str).is_some_and(|cc| {
        cc.len() == 2 && cc.bytes().all(|b| b.is_ascii_uppercase()) && cc != "IR"
    });
    let ip_ok = p.get("ip").and_then(Value::as_str).is_some_and(ipv4);
    let exp_ok = p
        .get("expiresAt")
        .and_then(Value::as_f64)
        .is_some_and(|e| e.is_finite() && e > now_ms && e <= now_ms + 5000.0);
    p.is_object()
        && t("ok")
        && t("ipv4Only")
        && t("sameEgress")
        && t("direct")
        && f("blocked")
        && f("iran")
        && cc_ok
        && ip_ok
        && exp_ok
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: f64 = 1_794_830_400_000.0; // 2026-11-16T12:00:00Z

    fn good() -> Value {
        // billing_regression.mjs:69 permit proof
        json!({"ok":true,"ipv4Only":true,"sameEgress":true,"direct":true,"blocked":false,
               "iran":false,"cc":"DE","ip":"203.0.113.5","expiresAt": NOW + 1000.0})
    }

    #[test]
    fn good_proof_passes_and_each_field_fails_closed() {
        assert!(containment_ok(&good(), NOW));
        for (k, bad) in [
            ("ok", json!(1)),
            ("ipv4Only", json!(false)),
            ("sameEgress", Value::Null),
            ("direct", json!("true")),
            ("blocked", json!(true)),
            ("iran", Value::Null),
            ("cc", json!("IR")),
            ("cc", json!("de")),
            ("cc", json!("DEU")),
            ("ip", json!("256.1.1.1")),
            ("ip", json!("1.2.3")),
            ("ip", json!("2001:db8::1")),
            ("ip", json!("1.2.3.4444")),
            ("expiresAt", json!(NOW)),
            ("expiresAt", json!(NOW + 5001.0)),
            ("expiresAt", json!("9e99")),
        ] {
            let mut p = good();
            p[k] = bad.clone();
            assert!(!containment_ok(&p, NOW), "{k}={bad}");
        }
        // billing_regression.mjs:69 `{ geoOk: true }` and non-objects
        assert!(!containment_ok(&json!({"geoOk": true}), NOW));
        assert!(!containment_ok(&Value::Null, NOW));
        assert!(containment_ok(
            &{
                let mut p = good();
                p["expiresAt"] = json!(NOW + 5000.0);
                p
            },
            NOW
        ));
    }

    #[test]
    fn main_js_proof_is_always_blocked() {
        let net = json!({"t":"net","ip":"203.0.113.5","code":"DE","seenAt": NOW});
        let p = BlockedContainment.verify(Some(&net));
        assert_eq!(
            p,
            json!({"ok":false,"ipv4Only":false,"sameEgress":false,"direct":false,"blocked":true,
                   "iran":null,"cc":"DE","ip":"203.0.113.5","expiresAt": NOW + 5000.0})
        );
        assert!(!containment_ok(&p, NOW));
        let none = blocked_proof(None);
        assert_eq!(none.get("cc"), None);
        assert_eq!(none["expiresAt"], json!(5000.0));
        assert!(!containment_ok(&none, NOW));
    }
}
