//! The mini/tab AI picker: persisted choice (`nw.miniAi.v1`), migration to
//! vault accounts, picker options and per-pick readings. Port of App.jsx:1334-1603.

use crate::theme::{UNKNOWN_PROVIDER, provider_label};
use crate::usage::{Pick, Window, usage_windows};
use crate::{js_string, nn, str_of, truthy};
use serde_json::{Value, json};
use std::collections::HashMap;

/// The localStorage key the React build used; keep the name for the store.
pub const MINI_AI_KEY: &str = "nw.miniAi.v1";
const LEGACY_PROVIDERS: [&str; 2] = ["claude", "codex"];

/// `loadMiniAi()` (App.jsx:1426-1445) over the stored text. Anything malformed
/// is dropped entry by entry; a non-array or unparsable store is empty.
pub fn load_mini_ai(stored: Option<&str>) -> Vec<Pick> {
    let Ok(Value::Array(v)) = serde_json::from_str::<Value>(stored.unwrap_or("[]")) else {
        return Vec::new();
    };
    let mut out: Vec<Pick> = Vec::new();
    for x in &v {
        let Some(id) = str_of(x.get("id")) else {
            continue;
        };
        if out.iter().any(|p| p.id == id) {
            continue;
        }
        out.push(Pick {
            id: id.into(),
            week: truthy(x.get("week")),
            keys: x.get("keys").and_then(Value::as_array).map(|k| {
                k.iter()
                    .filter_map(Value::as_str)
                    .map(str::to_string)
                    .collect()
            }),
        });
    }
    out
}

/// `JSON.stringify(list)` in the shape `loadMiniAi` reads: `[{id, week, keys}]`.
pub fn save_mini_ai(list: &[Pick]) -> String {
    Value::Array(
        list.iter()
            .map(|p| json!({"id": p.id, "week": p.week, "keys": p.keys}))
            .collect(),
    )
    .to_string()
}

/// `aiAccounts(ai)`: rows with a non-empty string id.
fn ai_accounts(ai: Option<&Value>) -> Vec<&Value> {
    ai.and_then(|a| a.get("accounts"))
        .and_then(Value::as_array)
        .map(|a| {
            a.iter()
                .filter(|r| str_of(r.get("id")).is_some_and(|i| !i.is_empty()))
                .collect()
        })
        .unwrap_or_default()
}

fn id_of(r: &Value) -> &str {
    str_of(r.get("id")).unwrap_or_default()
}

fn provider_of(r: &Value) -> Option<&str> {
    str_of(r.get("provider"))
}

/// `legacyLive(ai, provider)`: the sidecar's old two-key reading exists and is set up.
pub fn legacy_live(ai: Option<&Value>, provider: &str) -> bool {
    LEGACY_PROVIDERS.contains(&provider)
        && ai
            .and_then(|a| a.get(provider))
            .is_some_and(|d| truthy(Some(d)) && !truthy(d.get("setup")))
}

/// `accountNames(accounts)`: own label (unless it is just the provider id) or
/// the provider label, with ` (2)`, ` (3)` on repeats.
pub fn account_names(accounts: &[&Value]) -> HashMap<String, String> {
    let mut names = HashMap::new();
    let mut count: HashMap<String, usize> = HashMap::new();
    for r in accounts {
        let own = str_of(r.get("label")).map(str::trim).unwrap_or_default();
        let base = if !own.is_empty() && Some(own) != provider_of(r) {
            own.to_string()
        } else {
            provider_label(provider_of(r)).to_string()
        };
        let n = count.entry(base.clone()).or_default();
        *n += 1;
        names.insert(
            id_of(r).to_string(),
            if *n > 1 {
                format!("{base} ({n})")
            } else {
                base
            },
        );
    }
    names
}

/// `migrateMiniAi(chosen, ai)` (App.jsx:1515-1535): provider-id picks move to the
/// provider's first account; picks for gone accounts drop once a roster exists.
pub fn migrate_mini_ai(chosen: &[Pick], ai: Option<&Value>) -> Vec<Pick> {
    let accounts = ai_accounts(ai);
    if accounts.is_empty() {
        return chosen.to_vec();
    }
    let mut out: Vec<Pick> = Vec::new();
    let mut add = |id: &str, c: &Pick| {
        if !out.iter().any(|o| o.id == id) {
            out.push(Pick {
                id: id.into(),
                ..c.clone()
            });
        }
    };
    for c in chosen {
        if accounts.iter().any(|r| id_of(r) == c.id) {
            add(&c.id, c);
        } else if let Some(first) = accounts.iter().find(|r| provider_of(r) == Some(&c.id)) {
            add(id_of(first), c);
        } else if legacy_live(ai, &c.id) {
            add(&c.id, c);
        }
    }
    out
}

/// What a pick points at (`miniAiTarget`).
#[derive(Clone, Debug, PartialEq)]
pub struct Target {
    pub row: Option<Value>,
    pub provider: String,
    pub name: String,
    pub siblings: usize,
}

/// `miniAiTarget(ai, id)` (App.jsx:1537-1555).
pub fn mini_ai_target(ai: Option<&Value>, id: &str) -> Target {
    let accounts = ai_accounts(ai);
    let row = accounts
        .iter()
        .find(|r| id_of(r) == id)
        .or_else(|| accounts.iter().find(|r| provider_of(r) == Some(id)));
    if let Some(row) = row {
        let provider = provider_of(row).unwrap_or_default().to_string();
        return Target {
            name: account_names(&accounts)
                .remove(id_of(row))
                .unwrap_or_default(),
            siblings: accounts
                .iter()
                .filter(|r| provider_of(r) == Some(&provider))
                .count(),
            row: Some((*row).clone()),
            provider,
        };
    }
    let known = provider_label(Some(id)) != UNKNOWN_PROVIDER;
    Target {
        row: None,
        provider: if known { id.into() } else { String::new() },
        name: if known {
            provider_label(Some(id)).into()
        } else {
            "Removed account".into()
        },
        siblings: 0,
    }
}

/// A picker row.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PickOption {
    pub id: String,
    pub provider: String,
    pub name: String,
}

/// `miniAiOptions(ai, chosen)` (App.jsx:1557-1582): every account, then live
/// legacy providers with no account, then chosen picks that resolve to nothing.
pub fn mini_ai_options(ai: Option<&Value>, chosen: &[Pick]) -> Vec<PickOption> {
    let accounts = ai_accounts(ai);
    let names = account_names(&accounts);
    let mut out: Vec<PickOption> = accounts
        .iter()
        .map(|r| PickOption {
            id: id_of(r).into(),
            provider: provider_of(r).unwrap_or_default().into(),
            name: names.get(id_of(r)).cloned().unwrap_or_default(),
        })
        .collect();
    let mut add = |id: &str| {
        if out.iter().any(|o| o.id == id) {
            return;
        }
        let t = mini_ai_target(ai, id);
        out.push(PickOption {
            id: id.into(),
            provider: t.provider,
            name: t.name,
        });
    };
    let has_provider = |p: &str| accounts.iter().any(|r| provider_of(r) == Some(p));
    for p in LEGACY_PROVIDERS {
        if legacy_live(ai, p) && !has_provider(p) {
            add(p);
        }
    }
    for c in chosen {
        if !has_provider(&c.id) {
            add(&c.id);
        }
    }
    out
}

/// What one pick shows.
#[derive(Clone, Debug, PartialEq)]
pub struct Reading {
    pub windows: Vec<Window>,
    /// Last known numbers, drawn dimmed.
    pub held: bool,
    pub note: String,
}

/// `aiNote(a)` (App.jsx:1346-1352) for a legacy reading.
pub fn ai_note(a: Option<&Value>) -> String {
    let Some(a) = a.filter(|a| truthy(Some(a))) else {
        return "no reading yet".into();
    };
    if truthy(a.get("setup")) {
        return "not set up".into();
    }
    match a.get("err").filter(|e| truthy(Some(e))) {
        None => "no reading yet".into(),
        Some(e) => error_note(e),
    }
}

fn error_note(e: &Value) -> String {
    let s = js_string(e);
    if s.starts_with("LOGIN_EXPIRED") {
        "login expired".into()
    } else {
        s
    }
}

/// `aiFaultNote(ai)` (App.jsx:1334-1336): a crashed poll, never a login claim.
pub fn ai_fault_note(ai: Option<&Value>) -> Option<String> {
    ai.and_then(|a| a.get("fault"))
        .filter(|f| truthy(Some(f)))
        .map(|f| format!("AI poll failed — {}", js_string(f)))
}

/// `miniAiReading(ai, target)` (App.jsx:1584-1603).
pub fn mini_ai_reading(ai: Option<&Value>, target: &Target, now_ms: f64) -> Reading {
    let row = target.row.as_ref();
    let get = |k: &str| row.and_then(|r| r.get(k));
    let u = nn(get("usage")).filter(|u| u.is_object() || u.is_array());
    if u.is_none() && target.siblings <= 1 && legacy_live(ai, &target.provider) {
        let legacy = ai.and_then(|a| a.get(&target.provider));
        let err = legacy.is_some_and(|l| truthy(l.get("err")));
        let held = err && legacy.is_some_and(|l| truthy(l.get("held")));
        let usable = legacy.is_some_and(|l| truthy(Some(l))) && (!err || held);
        return Reading {
            windows: if usable {
                usage_windows(legacy, now_ms)
            } else {
                Vec::new()
            },
            held,
            note: ai_note(legacy),
        };
    }
    let error = get("error").filter(|e| truthy(Some(e)));
    let held = truthy(get("stale")) || (error.is_some() && truthy(get("held")));
    let usable = u.is_some() && (error.is_none() || held);
    let windows = if usable {
        usage_windows(u, now_ms)
    } else {
        Vec::new()
    };
    let note = if row.is_none() {
        "no account added".into()
    } else if truthy(get("needs_login")) {
        "login expired".into()
    } else if let Some(e) = error {
        error_note(e)
    } else if windows.is_empty() {
        "no reading yet".into()
    } else {
        "awaiting refresh".into()
    };
    Reading {
        windows,
        held,
        note,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::sidecar::{SidecarState, reduce};

    fn read(row: Value) -> Reading {
        let t = Target {
            row: Some(row),
            provider: "codex".into(),
            name: String::new(),
            siblings: 2,
        };
        mini_ai_reading(Some(&json!({})), &t, 0.0)
    }

    /// miniAiReading rows of tests/sub_countdown_regression.mjs (5).
    #[test]
    fn reading_notes_regression() {
        assert_eq!(
            read(json!({"usage": {"sess_pct": 0}, "stale": true})).note,
            "awaiting refresh"
        );
        assert_eq!(read(json!({"usage": {}})).note, "no reading yet");
        assert_eq!(read(json!({})).note, "no reading yet");
        assert_eq!(
            read(json!({"usage": {"sess_pct": 20}, "stale": true, "error": "offline"})).note,
            "offline"
        );
        assert_eq!(
            read(json!({"usage": {"sess_pct": 20}, "needs_login": true})).note,
            "login expired"
        );
    }

    /// tests/ai_error_display_regression.mjs: fault-note rows and F2 rows.
    #[test]
    fn ai_error_display_regression() {
        let s = SidecarState::default();
        let row =
            json!({"id": "c1", "provider": "codex", "usage": {"sess_pct": 20}, "error": null});
        let s0 = reduce(&s, &json!({"t": "ai", "stale": false, "accounts": [row]}));
        let s1 = reduce(
            &reduce(
                &s0,
                &json!({"t": "error", "where": "ai", "err": "name 'x' is not defined"}),
            ),
            &json!({"t": "ai", "status": "wait", "seconds": 300, "reason": "error"}),
        );
        let note = ai_fault_note(Some(&s1.ai)).unwrap();
        assert_eq!(note, "AI poll failed — name 'x' is not defined");
        assert!(!note.to_lowercase().contains("login") && !note.to_lowercase().contains("sign in"));
        let s2 = reduce(
            &s1,
            &json!({"t": "ai", "stale": false, "age": 0, "accounts": [row]}),
        );
        assert_eq!(ai_fault_note(Some(&s2.ai)), None);
        let cold = reduce(&s, &json!({"t": "error", "where": "ai", "err": "boom"}));
        assert_eq!(
            ai_fault_note(Some(&cold.ai)).as_deref(),
            Some("AI poll failed — boom")
        );

        let t = |row: Value| Target {
            row: Some(row),
            provider: "codex".into(),
            name: String::new(),
            siblings: 1,
        };
        let r = |row| mini_ai_reading(Some(&json!({})), &t(row), 0.0);
        let a = r(json!({"stale": true, "usage": {"sess_pct": 20}, "error": "offline"}));
        assert_eq!(
            (a.windows.len(), a.held),
            (1, true),
            "F2 stale+error keeps quota, dimmed"
        );
        assert!(r(json!({"stale": true, "usage": {"sess_pct": 20}, "error": null})).held);
        let c = r(json!({"usage": {"sess_pct": 20}, "error": null}));
        assert_eq!((c.windows.len(), c.held), (1, false));
        let d = r(json!({"usage": {"sess_pct": 20}, "error": "offline"}));
        assert_eq!(
            (d.windows.len(), d.held),
            (0, false),
            "F2 error without stale/held discarded"
        );
    }

    #[test]
    fn persisted_shape() {
        let stored = r#"[{"id":"claude","week":1},{"id":"claude"},{"id":5},null,{"id":"a1","keys":["week_pct",3,"model_pct"]}]"#;
        let list = load_mini_ai(Some(stored));
        assert_eq!(
            list,
            vec![
                Pick {
                    id: "claude".into(),
                    week: true,
                    keys: None
                },
                Pick {
                    id: "a1".into(),
                    week: false,
                    keys: Some(vec!["week_pct".into(), "model_pct".into()])
                },
            ]
        );
        assert_eq!(
            save_mini_ai(&list),
            r#"[{"id":"claude","week":true,"keys":null},{"id":"a1","week":false,"keys":["week_pct","model_pct"]}]"#
        );
        assert_eq!(load_mini_ai(Some(&save_mini_ai(&list))), list, "round trip");
        assert!(load_mini_ai(Some("{}")).is_empty());
        assert!(load_mini_ai(Some("not json")).is_empty());
        assert!(load_mini_ai(None).is_empty());
    }

    #[test]
    fn migrate_target_options() {
        let ai = json!({
            "accounts": [
                {"id": "c1", "provider": "claude", "label": "claude"},
                {"id": "c2", "provider": "claude", "label": " "},
                {"id": "x1", "provider": "codex", "label": "Work"},
                {"id": "", "provider": "codex"}
            ],
            "codex": {"sess_pct": 3},
            "claude": {"setup": true}
        });
        let p = |id: &str| Pick {
            id: id.into(),
            week: true,
            keys: None,
        };
        let m = migrate_mini_ai(&[p("claude"), p("c1"), p("gone"), p("codex")], Some(&ai));
        assert_eq!(
            m.iter().map(|x| x.id.as_str()).collect::<Vec<_>>(),
            ["c1", "x1"]
        );
        assert!(m.iter().all(|x| x.week));
        assert_eq!(
            migrate_mini_ai(&[p("gone")], Some(&json!({}))),
            vec![p("gone")],
            "no roster, no migration"
        );

        let t = mini_ai_target(Some(&ai), "claude");
        assert_eq!(
            (t.name.as_str(), t.siblings, t.provider.as_str()),
            ("Claude Code", 2, "claude")
        );
        assert_eq!(mini_ai_target(Some(&ai), "c2").name, "Claude Code (2)");
        assert_eq!(mini_ai_target(Some(&ai), "x1").name, "Work");
        let gone = mini_ai_target(Some(&ai), "zz");
        assert_eq!(
            (gone.name.as_str(), gone.provider.as_str(), &gone.row),
            ("Removed account", "", &None)
        );
        assert_eq!(mini_ai_target(None, "cursor").name, "Cursor");

        let legacy = json!({"codex": {"sess_pct": 3}, "claude": {"setup": true}});
        let opts = mini_ai_options(Some(&legacy), &[p("glm"), p("codex")]);
        assert_eq!(
            opts.iter()
                .map(|o| (o.id.as_str(), o.name.as_str()))
                .collect::<Vec<_>>(),
            [("codex", "OpenAI Codex"), ("glm", "GLM Coding Plan")]
        );
        let reading = mini_ai_reading(Some(&legacy), &mini_ai_target(Some(&legacy), "codex"), 0.0);
        assert_eq!(
            (reading.windows.len(), reading.note.as_str()),
            (1, "no reading yet")
        );
        assert_eq!(
            ai_note(Some(&json!({"err": "LOGIN_EXPIRED:x"}))),
            "login expired"
        );
        assert_eq!(ai_note(Some(&json!({"setup": true}))), "not set up");
        assert_eq!(mini_ai_reading(None, &gone, 0.0).note, "no account added");
    }
}
