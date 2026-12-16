//! nw-uilogic — the React app's side-effect-free UI logic, ported for the GPUI shell.
//!
//! No GPUI, no IO, no clock. Functions that need "now" take epoch milliseconds
//! (`f64`, like JS `Date.now()`); local-calendar maths takes a [`countdown::Local`]
//! offset. Sidecar payloads stay `serde_json::Value` with their wire field names
//! (F2-sidecar.md §4): the JS read them loosely, so the port does too.
//!
//! Module map (source → module):
//! - `app/src/usageWindows.js` → [`usage`]
//! - `app/src/resetText.js` → [`reset`]
//! - `app/src/subCountdown.js` → [`countdown`]
//! - `app/src/tabIp.js` → [`tabip`]
//! - `app/src/useSidecar.js` → [`sidecar`]
//! - `app/src/components/AiAccounts.jsx` → [`accounts`] (normalise/classify/rows),
//!   [`commands`] (the `useAiCommands` pending/notice state machine)
//! - `app/src/App.jsx` picker + readings → [`picker`]; formatting/tones → [`format`]
//! - `app/src/index.css` tokens, `Bar.jsx`, `ProviderIcons.jsx` → [`theme`]

pub mod accounts;
pub mod commands;
pub mod countdown;
pub mod format;
pub mod picker;
pub mod reset;
pub mod sidecar;
pub mod tabip;
pub mod theme;
pub mod usage;

use serde_json::Value;

/// `v ?? x`: a missing key and JSON `null` both count as absent.
pub(crate) fn nn(v: Option<&Value>) -> Option<&Value> {
    v.filter(|x| !x.is_null())
}

/// `typeof v === 'string' ? v : None`.
pub(crate) fn str_of(v: Option<&Value>) -> Option<&str> {
    v.and_then(Value::as_str)
}

/// JS truthiness; `None` is `undefined`.
pub fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(_) => true,
    }
}

/// JS `String(v)`.
pub fn js_string(v: &Value) -> String {
    match v {
        Value::Null => "null".into(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) if n.is_f64() => js_num(n.as_f64().unwrap_or(f64::NAN)),
        Value::Number(n) => n.to_string(),
        Value::String(s) => s.clone(),
        Value::Array(a) => a
            .iter()
            .map(|x| {
                if x.is_null() {
                    String::new()
                } else {
                    js_string(x)
                }
            })
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(_) => "[object Object]".into(),
    }
}

/// JS `Number#toString` for the magnitudes the UI meets (no exponent forms).
pub fn js_num(f: f64) -> String {
    if f.is_nan() {
        "NaN".into()
    } else if f.is_infinite() {
        if f > 0.0 { "Infinity" } else { "-Infinity" }.into()
    } else if f == 0.0 {
        "0".into()
    } else if f == f.trunc() && f.abs() < 1e21 {
        format!("{f:.0}")
    } else {
        format!("{f}")
    }
}

/// JS `Math.round`: halves round toward +infinity.
pub fn js_round(f: f64) -> f64 {
    (f + 0.5).floor()
}

/// Length in UTF-16 code units, which is what JS `String#length` counts.
pub(crate) fn js_len(s: &str) -> usize {
    s.encode_utf16().count()
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn js_shims() {
        assert!(!truthy(None));
        assert!(!truthy(Some(&json!(0))));
        assert!(!truthy(Some(&json!(""))));
        assert!(truthy(Some(&json!([]))));
        assert_eq!(js_string(&json!(32.0)), "32");
        assert_eq!(js_string(&json!(32.5)), "32.5");
        assert_eq!(js_string(&json!(-0.0)), "0");
        assert_eq!(js_string(&json!([1, null, "a"])), "1,,a");
        assert_eq!(js_round(32.5), 33.0);
        assert_eq!(js_round(-2.5), -2.0);
        assert_eq!(js_len("—"), 1);
    }
}
