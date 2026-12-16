//! Usage windows and which of them a pick shows. Port of `app/src/usageWindows.js`.

use crate::reset::reset_of;
use crate::{js_string, nn, truthy};
use serde_json::Value;

const ORDER: [&str; 5] = [
    "session_pct",
    "sess_pct",
    "week_pct",
    "model_pct",
    "month_pct",
];

fn rank(k: &str) -> usize {
    ORDER.iter().position(|o| *o == k).unwrap_or(ORDER.len())
}

fn short_label(k: &str) -> Option<&'static str> {
    match k {
        "session_pct" | "sess_pct" => Some("5h"),
        "week_pct" => Some("week"),
        "model_pct" => Some("model"),
        "month_pct" => Some("month"),
        _ => None,
    }
}

/// One window a reading reports.
#[derive(Clone, Debug, PartialEq)]
pub struct Window {
    pub key: String,
    pub label: String,
    pub value: f64,
    pub reset: String,
}

/// `usageWindows(u)` (usageWindows.js:24-37): every finite numeric `<stem>_pct`,
/// known stems first in fixed order, then the rest in key order (stable sort).
pub fn usage_windows(u: Option<&Value>, now_ms: f64) -> Vec<Window> {
    let Some(obj) = nn(u).and_then(Value::as_object) else {
        return Vec::new();
    };
    let mut keys: Vec<(&String, f64)> = obj
        .iter()
        .filter(|(k, _)| k.ends_with("_pct") && k.len() > 4)
        .filter_map(|(k, v)| v.as_f64().filter(|f| f.is_finite()).map(|f| (k, f)))
        .collect();
    keys.sort_by_key(|(k, _)| rank(k));
    let model_name = obj.get("model_name").filter(|v| truthy(Some(v)));
    keys.into_iter()
        .map(|(key, value)| Window {
            label: match model_name {
                Some(n) if key == "model_pct" => js_string(n),
                _ => short_label(key)
                    .map(str::to_string)
                    .unwrap_or_else(|| key[..key.len() - 4].replace('_', " ")),
            },
            reset: reset_of(Some(&Value::Object(obj.clone())), key, now_ms),
            key: key.clone(),
            value,
        })
        .collect()
}

/// A saved pick (`nw.miniAi.v1` entry): `keys: None` is an old pick that only
/// knows the `week` tick.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Pick {
    pub id: String,
    pub week: bool,
    pub keys: Option<Vec<String>>,
}

/// `shownWindows(pick, wins)` (usageWindows.js:47-57): never empty while any window exists.
pub fn shown_windows<'a>(pick: &Pick, wins: &'a [Window]) -> Vec<&'a Window> {
    let Some(first) = wins.first() else {
        return Vec::new();
    };
    let out: Vec<&Window> = match &pick.keys {
        Some(keys) => wins.iter().filter(|w| keys.contains(&w.key)).collect(),
        None => {
            let mut out = vec![first];
            if pick.week
                && let Some(week) = wins.iter().find(|w| w.key == "week_pct")
                && !std::ptr::eq(week, first)
            {
                out.push(week);
            }
            out
        }
    };
    if out.is_empty() { vec![first] } else { out }
}

/// `toggleWindow(pick, wins, key)` (usageWindows.js:64-68): materialises an old
/// pick's shown windows first, keeps keys absent today.
pub fn toggle_window(pick: &Pick, wins: &[Window], key: &str) -> Pick {
    let cur: Vec<String> = match &pick.keys {
        Some(k) => k.clone(),
        None => shown_windows(pick, wins)
            .iter()
            .map(|w| w.key.clone())
            .collect(),
    };
    let keys = if cur.iter().any(|k| k == key) {
        cur.into_iter().filter(|k| k != key).collect()
    } else {
        let mut c = cur;
        c.push(key.to_string());
        c
    };
    Pick {
        keys: Some(keys),
        ..pick.clone()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn uw(v: Value) -> Vec<Window> {
        usage_windows(Some(&v), 0.0)
    }
    fn keys(ws: &[Window]) -> Vec<&str> {
        ws.iter().map(|w| w.key.as_str()).collect()
    }
    fn skeys(ws: Vec<&Window>) -> Vec<&str> {
        ws.into_iter().map(|w| w.key.as_str()).collect()
    }
    fn pick(week: bool, k: Option<&[&str]>) -> Pick {
        Pick {
            id: "a".into(),
            week,
            keys: k.map(|k| k.iter().map(|s| s.to_string()).collect()),
        }
    }

    /// tests/usage_windows_regression.mjs, all 20 rows.
    #[test]
    fn usage_windows_regression() {
        let claude = json!({"session_pct": 1, "session_reset": "4h 53m", "week_pct": 32, "week_reset": "4d 12h", "model_pct": 5, "model_name": "Opus"});
        let no_five = json!({"week_pct": 32, "week_reset": "4d 12h", "model_pct": 5});
        let codex = json!({"sess_pct": 10, "sess_reset_ts": "1h", "week_pct": 51});
        let w = uw(claude);
        assert_eq!(keys(&w), ["session_pct", "week_pct", "model_pct"]);
        assert_eq!(
            w.iter().map(|w| w.label.as_str()).collect::<Vec<_>>(),
            ["5h", "week", "Opus"]
        );
        assert_eq!(w[0].reset, "4h 53m");
        let w5 = uw(no_five);
        assert_eq!(keys(&w5), ["week_pct", "model_pct"]);
        assert_eq!(keys(&uw(codex)), ["sess_pct", "week_pct"]);
        let unk = uw(json!({"month_pct": 7, "daily_tokens_pct": 3}));
        assert_eq!(
            unk.iter().map(|w| w.label.as_str()).collect::<Vec<_>>(),
            ["month", "daily tokens"]
        );
        // NaN cannot be JSON; null and string stand for the non-numbers.
        assert!(
            uw(json!({"week_pct": null, "session_pct": null, "x_pct": "3", "model_name": "a"}))
                .is_empty()
        );
        assert!(usage_windows(None, 0.0).is_empty());
        assert!(uw(json!({"_pct": 4})).is_empty());

        assert_eq!(
            skeys(shown_windows(&pick(false, None), &w)),
            ["session_pct"]
        );
        assert_eq!(
            skeys(shown_windows(&pick(true, None), &w)),
            ["session_pct", "week_pct"]
        );
        assert_eq!(skeys(shown_windows(&pick(true, None), &w5)), ["week_pct"]);
        assert_eq!(
            skeys(shown_windows(
                &pick(false, Some(&["session_pct", "model_pct"])),
                &w
            )),
            ["session_pct", "model_pct"]
        );
        assert_eq!(
            skeys(shown_windows(&pick(false, Some(&["session_pct"])), &w5)),
            ["week_pct"]
        );
        assert_eq!(
            skeys(shown_windows(
                &pick(false, Some(&["session_pct", "week_pct"])),
                &w5
            )),
            ["week_pct"]
        );
        assert_eq!(
            skeys(shown_windows(
                &pick(false, Some(&["session_pct", "week_pct"])),
                &w
            )),
            ["session_pct", "week_pct"]
        );
        assert!(shown_windows(&pick(false, Some(&["week_pct"])), &[]).is_empty());

        let p1 = toggle_window(&pick(false, None), &w, "week_pct");
        assert_eq!(
            p1.keys.as_deref(),
            Some(&["session_pct".to_string(), "week_pct".into()][..])
        );
        let p2 = toggle_window(
            &pick(false, Some(&["session_pct", "week_pct"])),
            &w5,
            "model_pct",
        );
        assert_eq!(
            p2.keys,
            Some(vec![
                "session_pct".into(),
                "week_pct".into(),
                "model_pct".into()
            ])
        );
        assert_eq!(
            toggle_window(&p2, &w5, "week_pct").keys,
            Some(vec!["session_pct".into(), "model_pct".into()])
        );
    }
}
