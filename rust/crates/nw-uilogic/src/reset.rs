//! Reset-time text for usage windows. Port of `app/src/resetText.js`.

use crate::countdown::{DAY_MS, days_from_civil, days_in_month};
use crate::{js_num, js_round, js_string, nn};
use serde_json::Value;

/// `resetLabel(v, now)` (resetText.js:16-33). Epoch seconds (number or 9+ digit
/// string) and ISO timestamps become `"2d 3h"` / `"2h 30m"` / `"5m"` / `"now"`;
/// any other text passes through with a leading `in ` dropped; null/empty → "".
pub fn reset_label(v: Option<&Value>, now_ms: f64) -> String {
    let Some(v) = nn(v) else { return String::new() };
    let raw = js_string(v);
    let s = strip_in(raw.trim());
    let ms = match v {
        Value::Number(n) => n.as_f64().map(|f| f * 1000.0),
        // `Number(v)` reads the untrimmed original, so "in 1234567890" stays text.
        _ if s.len() >= 9 && s.bytes().all(|b| b.is_ascii_digit()) && raw.trim() == s => {
            s.parse::<f64>().ok().map(|f| f * 1000.0)
        }
        _ if is_iso_head(s) => parse_iso(s),
        _ => None,
    };
    let Some(ms) = ms.filter(|m| m.is_finite()) else {
        // ponytail: non-finite numbers print as text here; JS printed "Infinityd NaNh".
        return s.to_string();
    };
    let left = ms - now_ms;
    if left <= 0.0 {
        return "now".into();
    }
    let mins = (left / 60_000.0).floor();
    let d = (mins / 1440.0).floor();
    let h = ((mins % 1440.0) / 60.0).floor();
    let m = mins % 60.0;
    if d != 0.0 {
        format!("{}d {}h", js_num(d), js_num(h))
    } else if h != 0.0 {
        format!("{}h {}m", js_num(h), js_num(m))
    } else {
        format!("{}m", js_num(m))
    }
}

/// `resetOf(obj, pctKey)` (resetText.js:41-45): `<stem>_reset ?? <stem>_reset_ts`.
pub fn reset_of(obj: Option<&Value>, pct_key: &str, now_ms: f64) -> String {
    let (Some(obj), Some(stem)) = (nn(obj), pct_key.strip_suffix("_pct")) else {
        return String::new();
    };
    let v = nn(obj.get(format!("{stem}_reset"))).or_else(|| obj.get(format!("{stem}_reset_ts")));
    reset_label(v, now_ms)
}

/// `resetPhrase(reset)` (resetText.js:48-51).
pub fn reset_phrase(reset: &str) -> String {
    match reset {
        "" => String::new(),
        "now" => "resetting now".into(),
        r => format!("resets in {r}"),
    }
}

/// `usageTip(label, pct, reset)` (resetText.js:54-60): `label · 32% · resets in 2h`.
pub fn usage_tip(label: &str, pct: Option<f64>, reset: &str) -> String {
    let mut parts = vec![label.to_string()];
    if let Some(p) = pct.filter(|p| p.is_finite()) {
        parts.push(format!("{}%", js_num(js_round(p))));
    }
    let r = reset_phrase(reset);
    if !r.is_empty() {
        parts.push(r);
    }
    parts.join(" · ")
}

/// `.replace(/^in\s+/, '')`.
fn strip_in(s: &str) -> &str {
    if let Some(r) = s.strip_prefix("in") {
        let t = r.trim_start();
        if t.len() < r.len() {
            return t;
        }
    }
    s
}

/// `/^\d{4}-\d{2}-\d{2}T/`.
fn is_iso_head(s: &str) -> bool {
    let b = s.as_bytes();
    b.len() >= 11
        && b[..4].iter().all(u8::is_ascii_digit)
        && b[4] == b'-'
        && b[5..7].iter().all(u8::is_ascii_digit)
        && b[7] == b'-'
        && b[8..10].iter().all(u8::is_ascii_digit)
        && b[10] == b'T'
}

/// `Date.parse` for `YYYY-MM-DDTHH:mm[:ss[.fff]][Z|±HH:mm]`, else None.
/// ponytail: an offset-less form is read as UTC; JS reads it as local time.
/// The sidecar sends epoch numbers or `Z`/offset ISO, so the gap is theoretical.
fn parse_iso(s: &str) -> Option<f64> {
    let b = s.as_bytes();
    let num = |i: usize, n: usize| -> Option<i64> {
        let t = b.get(i..i + n)?;
        t.iter()
            .all(u8::is_ascii_digit)
            .then(|| t.iter().fold(0i64, |a, d| a * 10 + i64::from(d - b'0')))
    };
    let (y, mo, d) = (num(0, 4)?, num(5, 2)?, num(8, 2)?);
    let h = num(11, 2)?;
    if b.get(13) != Some(&b':') {
        return None;
    }
    let mi = num(14, 2)?;
    let (mut i, mut sec, mut frac) = (16, 0, 0.0);
    if b.get(i) == Some(&b':') {
        sec = num(i + 1, 2)?;
        i += 3;
        if b.get(i) == Some(&b'.') {
            let start = i + 1;
            let mut j = start;
            while b.get(j).is_some_and(u8::is_ascii_digit) {
                j += 1;
            }
            if j == start {
                return None;
            }
            frac = (format!("0.{}", &s[start..j]).parse::<f64>().ok()? * 1000.0).floor();
            i = j;
        }
    }
    let off_min = match &s[i..] {
        "" | "Z" => 0,
        t if t.len() == 6 && (t.starts_with('+') || t.starts_with('-')) && &t[3..4] == ":" => {
            let oh = t[1..3].parse::<i64>().ok()?;
            let om = t[4..6].parse::<i64>().ok()?;
            let o = oh * 60 + om;
            if t.starts_with('-') { -o } else { o }
        }
        _ => return None,
    };
    let valid = (1..=12).contains(&mo)
        && d >= 1
        && d <= days_in_month(y, mo)
        && mi <= 59
        && sec <= 59
        && (h < 24 || (h == 24 && mi == 0 && sec == 0 && frac == 0.0));
    if !valid {
        return None;
    }
    let base = days_from_civil(y, mo, d) * DAY_MS + h * 3_600_000 + mi * 60_000 + sec * 1000;
    Some(base as f64 + frac - (off_min * 60_000) as f64)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // Date.parse('2026-10-26T12:00:00Z')
    const NOW: f64 = 1_793_016_000_000.0;

    fn rl(v: Value) -> String {
        reset_label(Some(&v), NOW)
    }

    /// tests/reset_text_regression.mjs, all 20 rows.
    #[test]
    fn reset_text_regression() {
        assert_eq!(parse_iso("2026-10-26T12:00:00Z"), Some(NOW));
        assert_eq!(rl(json!("2h 27m")), "2h 27m", "sidecar text passes through");
        assert_eq!(rl(json!("in 42m")), "42m", "leading in dropped");
        assert_eq!(rl(json!(NOW / 1000.0 + 9000.0)), "2h 30m", "epoch seconds");
        assert_eq!(
            rl(json!(js_num(NOW / 1000.0 + 9000.0))),
            "2h 30m",
            "epoch string"
        );
        assert_eq!(rl(json!("2026-10-28T15:00:00Z")), "2d 3h", "ISO -> days");
        assert_eq!(rl(json!("2026-10-26T12:05:00Z")), "5m", "ISO -> minutes");
        assert_eq!(rl(json!(NOW / 1000.0 - 5.0)), "now", "past -> now");
        assert_eq!(rl(json!("")), "", "empty");
        assert_eq!(reset_label(Some(&Value::Null), NOW), "", "null");
        assert_eq!(rl(json!("tomorrow")), "tomorrow", "phrase left alone");
        let ro = |o: Value, k: &str| reset_of(Some(&o), k, NOW);
        assert_eq!(
            ro(
                json!({"session_pct": 18, "session_reset": "2h 14m"}),
                "session_pct"
            ),
            "2h 14m"
        );
        assert_eq!(
            ro(json!({"sess_pct": 3, "sess_reset_ts": "1h 2m"}), "sess_pct"),
            "1h 2m"
        );
        assert_eq!(
            ro(
                json!({"week_pct": 32, "week_reset_ts": "4d 6h"}),
                "week_pct"
            ),
            "4d 6h"
        );
        assert_eq!(
            ro(json!({"week_pct": 32}), "week_pct"),
            "",
            "no reset field"
        );
        assert_eq!(reset_of(None, "week_pct", NOW), "", "no object");
        assert_eq!(reset_phrase("2h 30m"), "resets in 2h 30m");
        assert_eq!(reset_phrase("now"), "resetting now");
        assert_eq!(
            usage_tip("Claude Code · week", Some(32.0), "2h 30m"),
            "Claude Code · week · 32% · resets in 2h 30m"
        );
        assert_eq!(
            usage_tip("Claude Code · week", Some(32.6), ""),
            "Claude Code · week · 33%"
        );
        assert_eq!(
            usage_tip("Codex · 5h", None, "1h"),
            "Codex · 5h · resets in 1h"
        );
    }

    #[test]
    fn reset_edges() {
        assert_eq!(
            rl(json!("in 1234567890")),
            "1234567890",
            "Number() of the original is NaN"
        );
        assert_eq!(
            rl(json!("2026-02-30T00:00:00Z")),
            "2026-02-30T00:00:00Z",
            "invalid ISO stays text"
        );
        assert_eq!(
            rl(json!("2026-10-26T13:00:00+01:00")),
            "now",
            "offset honoured"
        );
        assert_eq!(rl(json!("2026-10-26T12:30:00.999Z")), "30m");
        assert_eq!(rl(json!(true)), "true");
    }
}
