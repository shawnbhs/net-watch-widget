//! Small display formatters and tone picks from `app/src/App.jsx` and
//! `components/Ring.jsx`.

use crate::reset::reset_phrase;
use crate::theme::Tone;
use crate::{js_num, js_round, js_string, nn, str_of};
use serde_json::Value;

/// How long an IP / country change keeps its card alerting (`ALERT_MS`).
pub const ALERT_MS: f64 = 60_000.0;

pub const SCALE_MIN: f64 = 0.35;
pub const SCALE_MAX: f64 = 12.0;
pub const SCALE_MAX_UNFITTED: f64 = 2.0;
pub const SCALE_DEFAULT: f64 = 1.08;
/// Smallest scale the frosted card may use: DWM's 39 px window floor over a 43 px card.
pub const FROST_MIN_SCALE: f64 = 0.92;

/// `scaleCeiling(max)` (App.jsx:166-169). `None`/0/NaN mean "not measured yet".
pub fn scale_ceiling(max: Option<f64>) -> f64 {
    let m = max
        .filter(|m| *m != 0.0 && !m.is_nan())
        .unwrap_or(SCALE_MAX_UNFITTED);
    let fitted = SCALE_MAX.min(m);
    if fitted >= SCALE_MIN {
        fitted
    } else {
        SCALE_MAX_UNFITTED
    }
}

/// `clampScale(v, max)` (App.jsx:171-176): rounded to 0.01 inside the ceiling.
pub fn clamp_scale(v: Option<f64>, max: Option<f64>) -> f64 {
    let Some(n) = v.filter(|n| n.is_finite()) else {
        return SCALE_DEFAULT;
    };
    scale_ceiling(max.or(Some(SCALE_MAX))).min(SCALE_MIN.max(js_round(n * 100.0) / 100.0))
}

/// `ipLive(ip)` / `NOT_AN_ADDRESS`: placeholders are not addresses.
pub fn ip_live(ip: Option<&str>) -> bool {
    !matches!(ip, None | Some("" | "?" | "Error" | "…"))
}

/// The renderer's `clock12(d)` (App.jsx:860-865): `01:30 pm`, hour zero-padded.
/// (nw-core's `clock12` is the sidecar's unpadded form.)
pub fn clock12(h24: u32, m: u32) -> String {
    let h12 = if h24.is_multiple_of(12) { 12 } else { h24 % 12 };
    format!("{h12:02}:{m:02} {}", if h24 < 12 { "am" } else { "pm" })
}

/// `pingTone(text)` thresholds: good <90 ms, warn <200 ms, bad from 200 ms.
pub const PING_WARN_MS: f64 = 90.0;
pub const PING_BAD_MS: f64 = 200.0;

/// `pingTone(text)` (App.jsx:2392-2398): strips everything but digits and dots.
pub fn ping_tone(text: Option<&str>) -> Tone {
    let digits: String = text
        .unwrap_or_default()
        .chars()
        .filter(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    match parse_float(&digits) {
        None => Tone::Faint,
        Some(ms) if ms >= PING_BAD_MS => Tone::Bad,
        Some(ms) if ms >= PING_WARN_MS => Tone::Warn,
        Some(_) => Tone::Good,
    }
}

/// JS `parseFloat` over a digits-and-dots string: the longest valid prefix.
fn parse_float(s: &str) -> Option<f64> {
    let mut end = 0;
    let mut dot = false;
    for (i, c) in s.char_indices() {
        if c == '.' {
            if dot {
                break;
            }
            dot = true;
        }
        end = i + 1;
    }
    let p = &s[..end];
    if !p.bytes().any(|b| b.is_ascii_digit()) {
        return None;
    }
    p.trim_end_matches('.')
        .parse()
        .ok()
        .or_else(|| format!("0{p}").trim_end_matches('.').parse().ok())
}

/// `pickPing(net)` (App.jsx:2400-2407): the second target when the first is bad.
pub fn pick_ping(net: Option<&Value>) -> (String, Tone) {
    let Some(net) = nn(net) else {
        return ("…".into(), Tone::Faint);
    };
    let txt = |k: &str| nn(net.get(k)).map(js_string);
    let (p1, p2) = (txt("ping1"), txt("ping2"));
    let t1 = ping_tone(p1.as_deref());
    if t1 == Tone::Bad {
        let t2 = ping_tone(p2.as_deref());
        (p2.unwrap_or_default(), t2)
    } else {
        (p1.unwrap_or_default(), t1)
    }
}

/// `agoLabel(seconds)` (App.jsx:2409-2413): `5m`, `2h`, `2h 5m` (at least 1m).
pub fn ago_label(seconds: f64) -> String {
    let m = js_round(seconds / 60.0);
    if m < 60.0 {
        return format!("{}m", js_num(m.max(1.0)));
    }
    hm(m)
}

fn hm(m: f64) -> String {
    let rest = m % 60.0;
    format!(
        "{}h{}",
        js_num((m / 60.0).floor()),
        if rest != 0.0 {
            format!(" {}m", js_num(rest))
        } else {
            String::new()
        }
    )
}

/// `untilRetry(seconds)` (App.jsx:1165-1170): ` · retry in 1h 5m`, "" when 0/None.
pub fn until_retry(seconds: Option<f64>) -> String {
    let Some(s) = seconds.filter(|s| *s != 0.0 && !s.is_nan()) else {
        return String::new();
    };
    let m = js_round(s / 60.0);
    if m >= 60.0 {
        format!(" · retry in {}", hm(m))
    } else {
        format!(" · retry in {}m", js_num(m))
    }
}

/// `waitLabel(seconds)` (App.jsx:1181-1184).
pub fn wait_label(seconds: Option<f64>) -> String {
    let m = js_round(seconds.filter(|s| !s.is_nan()).unwrap_or(0.0) / 60.0);
    if m >= 1.0 {
        format!("{} min", js_num(m))
    } else {
        "under a minute".into()
    }
}

/// `scoreTone(score)` (App.jsx:2415-2420): IP reputation score.
pub fn score_tone(score: Option<f64>) -> Tone {
    match score {
        None => Tone::Faint,
        Some(s) if s >= 55.0 => Tone::Good,
        Some(s) if s >= 35.0 => Tone::Warn,
        Some(_) => Tone::Bad,
    }
}

/// `tzMatch(tz, net)` (App.jsx:2422-2428): does the system time zone's country
/// match the exit IP's (`tz.tz`, `tz.tz_code`, `net.code`).
pub fn tz_match(tz: Option<&Value>, net: Option<&Value>) -> (String, Tone) {
    let ip_cc = net
        .and_then(|n| nn(n.get("code")))
        .filter(|v| crate::truthy(Some(v)))
        .map(js_string);
    let tz_set = tz.is_some_and(|t| crate::truthy(t.get("tz")));
    let Some(ip_cc) = ip_cc.filter(|c| c != "?" && tz_set) else {
        return ("…".into(), Tone::Faint);
    };
    let code = tz
        .and_then(|t| t.get("tz_code"))
        .filter(|v| crate::truthy(Some(v)));
    match code {
        None => ("TZ: region unknown".into(), Tone::Faint),
        Some(c) if str_of(Some(c)) == Some(&ip_cc) => {
            (format!("TZ matches IP ({ip_cc})"), Tone::Muted)
        }
        Some(c) => (format!("⚠ TZ={} ≠ IP={ip_cc}", js_string(c)), Tone::Warn),
    }
}

/// The ring's tooltip (Ring.jsx:50-53). `pct` is shown rounded.
pub fn ring_title(
    has: bool,
    label: &str,
    pct: f64,
    reset: &str,
    stale: bool,
    note: Option<&str>,
) -> String {
    if !has {
        return format!("{label} · {}", note.unwrap_or("no reading yet"));
    }
    let reset = if reset.is_empty() {
        String::new()
    } else {
        format!(" · {}", reset_phrase(reset))
    };
    let stale = match (stale, note) {
        (false, _) => String::new(),
        (true, Some(n)) if n != "no reading yet" => format!(" · last known ({n})"),
        (true, _) => " · last known".into(),
    };
    format!("{label} · {}%{reset}{stale}", js_num(js_round(pct)))
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn ping() {
        assert_eq!(ping_tone(Some("89 ms")), Tone::Good);
        assert_eq!(ping_tone(Some("90ms")), Tone::Warn);
        assert_eq!(ping_tone(Some("199.9")), Tone::Warn);
        assert_eq!(ping_tone(Some("200 ms")), Tone::Bad);
        assert_eq!(ping_tone(Some("timeout")), Tone::Faint);
        assert_eq!(ping_tone(None), Tone::Faint);
        assert_eq!(
            ping_tone(Some("1.2.3")),
            Tone::Good,
            "parseFloat stops at the second dot"
        );
        assert_eq!(ping_tone(Some(".")), Tone::Faint);
        assert_eq!(pick_ping(None), ("…".into(), Tone::Faint));
        assert_eq!(
            pick_ping(Some(&json!({"ping1": "250 ms", "ping2": "40 ms"}))),
            ("40 ms".into(), Tone::Good)
        );
        assert_eq!(
            pick_ping(Some(&json!({"ping1": "95 ms", "ping2": "40 ms"}))),
            ("95 ms".into(), Tone::Warn)
        );
    }

    #[test]
    fn labels() {
        assert_eq!(ago_label(10.0), "1m");
        assert_eq!(ago_label(3600.0), "1h");
        assert_eq!(ago_label(3900.0), "1h 5m");
        assert_eq!(until_retry(None), "");
        assert_eq!(until_retry(Some(300.0)), " · retry in 5m");
        assert_eq!(until_retry(Some(3900.0)), " · retry in 1h 5m");
        assert_eq!(wait_label(Some(20.0)), "under a minute");
        assert_eq!(wait_label(Some(300.0)), "5 min");
        assert_eq!(clock12(0, 5), "12:05 am");
        assert_eq!(clock12(13, 30), "01:30 pm");
        assert!(ip_live(Some("1.2.3.4")) && !ip_live(Some("…")) && !ip_live(None));
        assert_eq!(score_tone(Some(55.0)), Tone::Good);
        assert_eq!(score_tone(Some(35.0)), Tone::Warn);
        assert_eq!(score_tone(Some(34.0)), Tone::Bad);
    }

    #[test]
    fn tz() {
        let net = json!({"code": "DE"});
        assert_eq!(tz_match(None, Some(&net)).0, "…");
        assert_eq!(
            tz_match(Some(&json!({"tz": "Europe/Berlin"})), Some(&net)).0,
            "TZ: region unknown"
        );
        assert_eq!(
            tz_match(Some(&json!({"tz": "x", "tz_code": "DE"})), Some(&net)),
            ("TZ matches IP (DE)".into(), Tone::Muted)
        );
        assert_eq!(
            tz_match(Some(&json!({"tz": "x", "tz_code": "IR"})), Some(&net)),
            ("⚠ TZ=IR ≠ IP=DE".into(), Tone::Warn)
        );
        assert_eq!(
            tz_match(
                Some(&json!({"tz": "x", "tz_code": "IR"})),
                Some(&json!({"code": "?"}))
            )
            .0,
            "…"
        );
    }

    #[test]
    fn scale() {
        assert_eq!(clamp_scale(None, None), SCALE_DEFAULT);
        assert_eq!(clamp_scale(Some(f64::NAN), None), SCALE_DEFAULT);
        assert_eq!(clamp_scale(Some(0.1), None), SCALE_MIN);
        assert_eq!(clamp_scale(Some(1.234), None), 1.23);
        assert_eq!(clamp_scale(Some(50.0), None), SCALE_MAX);
        assert_eq!(clamp_scale(Some(5.0), Some(3.0)), 3.0);
        assert_eq!(
            clamp_scale(Some(5.0), Some(0.0)),
            SCALE_MAX_UNFITTED,
            "unmeasured"
        );
        assert_eq!(
            clamp_scale(Some(5.0), Some(0.2)),
            SCALE_MAX_UNFITTED,
            "nonsense fit"
        );
        assert_eq!(
            FROST_MIN_SCALE,
            ((39.0f64 / 43.0 * 100.0).ceil() + 1.0) / 100.0
        );
    }

    /// The Ring title rows of tests/sub_countdown_regression.mjs (4).
    #[test]
    fn ring_title_regression() {
        assert_eq!(
            ring_title(true, "Test", 25.0, "", true, Some("no reading yet")),
            "Test · 25% · last known"
        );
        assert_eq!(
            ring_title(true, "Test", 25.0, "", true, None),
            "Test · 25% · last known"
        );
        assert_eq!(
            ring_title(true, "Test", 25.0, "", true, Some("offline")),
            "Test · 25% · last known (offline)"
        );
        assert_eq!(
            ring_title(false, "Test", 0.0, "", false, None),
            "Test · no reading yet"
        );
        assert_eq!(
            ring_title(true, "T", 32.4, "now", false, None),
            "T · 32% · resetting now"
        );
    }
}
