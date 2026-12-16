//! Sidecar message reducer. Port of `reduce`/`relabel` in `app/src/useSidecar.js`.
//!
//! Messages are the sidecar's NDJSON objects (F2-sidecar.md §4) as `Value`; `t`
//! picks the branch and the remaining fields ("rest") are stored as-is. The
//! React hook's rAF batching is a UI concern and stays in the shell.

use crate::{js_string, nn, truthy};
use serde_json::{Map, Value, json};

/// `EMPTY` (useSidecar.js:8-21). `Value::Null` stands for JS `null`.
#[derive(Clone, Debug, PartialEq)]
pub struct SidecarState {
    pub hello: Value,
    pub ready: bool,
    pub net: Value,
    pub hw: Value,
    pub ai: Value,
    pub ai_providers: Value,
    pub checks: Value,
    pub tz: Value,
    pub netstate: Value,
    pub tehran: Value,
    pub hist: Value,
    /// Last 10 `error` messages (without `t`).
    pub errors: Vec<Value>,
}

impl Default for SidecarState {
    fn default() -> Self {
        Self {
            hello: Value::Null,
            ready: false,
            net: Value::Null,
            hw: Value::Null,
            ai: Value::Null,
            ai_providers: Value::Null,
            checks: Value::Null,
            tz: Value::Null,
            netstate: json!({"up": true, "busy": false}),
            tehran: Value::Null,
            hist: json!([]),
            errors: Vec::new(),
        }
    }
}

fn obj(v: &Value) -> Map<String, Value> {
    v.as_object().cloned().unwrap_or_default()
}

/// `keep(prev, next)`: an error frame keeps the last numbers and marks them `held`
/// only when there was a successful (or already held) reading before it.
fn keep(prev: Option<&Value>, next: Option<&Value>) -> Option<Value> {
    let Some(next) = next.filter(|v| truthy(Some(v))) else {
        return prev.cloned();
    };
    if !truthy(next.get("err")) {
        return Some(next.clone());
    }
    let prev = prev.filter(|v| truthy(Some(v)));
    let held = prev.is_some_and(|p| !truthy(p.get("err")) || truthy(p.get("held")));
    let mut m = prev.map(obj).unwrap_or_default();
    m.extend(obj(next));
    m.insert("held".into(), Value::Bool(held));
    Some(Value::Object(m))
}

/// `reduce(s, msg)` (useSidecar.js:55-110). Unknown `t` returns the state unchanged.
pub fn reduce(s: &SidecarState, msg: &Value) -> SidecarState {
    let mut rest = obj(msg);
    let t = rest.remove("t");
    let rest_v = || Value::Object(rest.clone());
    let mut n = s.clone();
    match t.as_ref().and_then(Value::as_str).unwrap_or_default() {
        "hello" => n.hello = rest_v(),
        "ready" => n.ready = true,
        "net" => n.net = rest_v(),
        "hw" => n.hw = rest_v(),
        "tz" => n.tz = rest_v(),
        "tehran" => n.tehran = rest.get("time").cloned().unwrap_or(Value::Null),
        "netstate" => n.netstate = rest_v(),
        "hist" => n.hist = nn(rest.get("items")).cloned().unwrap_or_else(|| json!([])),
        "ai" => {
            let fresh = rest.get("stale") == Some(&Value::Bool(false))
                || rest.get("accounts").is_some_and(Value::is_array);
            let mut ai = obj(&s.ai);
            ai.extend(rest.clone());
            if fresh {
                ai.insert("fault".into(), Value::Null);
            }
            ai.insert(
                "status".into(),
                nn(rest.get("status")).cloned().unwrap_or(Value::Null),
            );
            for k in ["claude", "codex"] {
                match keep(s.ai.get(k), rest.get(k)) {
                    Some(v) => ai.insert(k.into(), v),
                    None => ai.remove(k),
                };
            }
            n.ai = Value::Object(ai);
        }
        "ai_accounts" => return relabel(s, rest.get("accounts")),
        "checks" => {
            n.checks = if truthy(rest.get("loading")) {
                let mut c = obj(&s.checks);
                c.insert("loading".into(), Value::Bool(true));
                Value::Object(c)
            } else {
                let mut c = rest.clone();
                c.insert("loading".into(), Value::Bool(false));
                Value::Object(c)
            }
        }
        "ai_providers" => {
            n.ai_providers = nn(rest.get("providers"))
                .cloned()
                .unwrap_or_else(|| json!([]))
        }
        "error" => {
            let skip = s.errors.len().saturating_sub(9);
            n.errors = s.errors[skip..].to_vec();
            n.errors.push(rest_v());
            if rest.get("where").and_then(Value::as_str) == Some("ai") {
                let mut ai = obj(&s.ai);
                if let Some(Value::Array(rows)) = ai.get("accounts") {
                    let rows = rows
                        .iter()
                        .map(|r| match r.as_object() {
                            Some(o) if truthy(Some(r)) => {
                                let mut o = o.clone();
                                o.insert("stale".into(), Value::Bool(true));
                                Value::Object(o)
                            }
                            _ => r.clone(),
                        })
                        .collect();
                    ai.insert("accounts".into(), Value::Array(rows));
                }
                ai.insert("stale".into(), Value::Bool(true));
                let fault = nn(rest.get("err"))
                    .map(js_string)
                    .unwrap_or_else(|| "unknown error".into());
                ai.insert("fault".into(), Value::String(fault));
                n.ai = Value::Object(ai);
            }
        }
        _ => return s.clone(),
    }
    n
}

/// `relabel(s, snapshot)` (useSidecar.js:118-131): renames rows from an
/// `ai_accounts` snapshot without waiting for the next poll.
pub fn relabel(s: &SidecarState, snapshot: Option<&Value>) -> SidecarState {
    let (Some(Value::Array(rows)), Some(Value::Array(snap))) = (s.ai.get("accounts"), snapshot)
    else {
        return s.clone();
    };
    let names: std::collections::HashMap<&str, &str> = snap
        .iter()
        .filter_map(|r| Some((r.get("id")?.as_str()?, r.get("label")?.as_str()?)))
        .collect();
    let mut changed = false;
    let next: Vec<Value> = rows
        .iter()
        .map(|r| {
            let id = r.get("id").and_then(Value::as_str);
            match id.and_then(|i| names.get(i)) {
                Some(label) if r.get("label").and_then(Value::as_str) != Some(label) => {
                    changed = true;
                    let mut o = obj(r);
                    o.insert("label".into(), Value::String((*label).into()));
                    Value::Object(o)
                }
                _ => r.clone(),
            }
        })
        .collect();
    if !changed {
        return s.clone();
    }
    let mut n = s.clone();
    n.ai["accounts"] = Value::Array(next);
    n
}

#[cfg(test)]
mod tests {
    use super::*;

    pub(crate) fn run(s: &SidecarState, msgs: &[Value]) -> SidecarState {
        msgs.iter().fold(s.clone(), |a, m| reduce(&a, m))
    }

    /// tests/ai_error_display_regression.mjs, reducer rows (F3 ×3, F1 crash rows).
    #[test]
    fn ai_error_reducer_regression() {
        let s = SidecarState::default();
        let s0 = run(
            &s,
            &[json!({"t": "ai", "codex": {"sess_pct": 20, "err": ""}})],
        );
        let s1 = run(&s0, &[json!({"t": "ai", "codex": {"err": "offline"}})]);
        let s2 = run(&s1, &[json!({"t": "ai", "codex": {"err": "offline"}})]);
        assert_eq!(
            (
                &s1.ai["codex"]["held"],
                &s2.ai["codex"]["held"],
                &s2.ai["codex"]["sess_pct"]
            ),
            (&json!(true), &json!(true), &json!(20)),
            "F3 held survives repeated errors"
        );
        let s3 = run(
            &s2,
            &[json!({"t": "ai", "codex": {"sess_pct": 30, "err": ""}})],
        );
        assert_eq!(
            (s3.ai["codex"].get("held"), &s3.ai["codex"]["sess_pct"]),
            (None, &json!(30)),
            "F3 success clears held"
        );
        let n = run(
            &s,
            &[
                json!({"t": "ai", "codex": {"err": "offline"}}),
                json!({"t": "ai", "codex": {"err": "offline"}}),
            ],
        );
        assert_eq!(
            n.ai["codex"]["held"],
            json!(false),
            "F3 never-read error is not held"
        );

        let row =
            json!({"id": "c1", "provider": "codex", "usage": {"sess_pct": 20}, "error": null});
        let s0 = run(&s, &[json!({"t": "ai", "stale": false, "accounts": [row]})]);
        let s1 = run(
            &s0,
            &[
                json!({"t": "error", "where": "ai", "err": "name 'x' is not defined"}),
                json!({"t": "ai", "status": "wait", "seconds": 300, "reason": "error"}),
            ],
        );
        assert_eq!(
            s1.ai["fault"],
            json!("name 'x' is not defined"),
            "F1 crash text kept on ai"
        );
        assert_eq!(
            (
                &s1.ai["stale"],
                &s1.ai["accounts"][0]["stale"],
                &s1.ai["accounts"][0]["usage"]["sess_pct"]
            ),
            (&json!(true), &json!(true), &json!(20)),
            "F1 crash marks rows stale, keeps numbers"
        );
        assert_eq!(s1.errors.len(), 1, "F1 error still logged");
        let s2 = run(
            &s1,
            &[json!({"t": "ai", "stale": false, "age": 0, "accounts": [row]})],
        );
        assert_eq!(
            (&s2.ai["fault"], &s2.ai["stale"]),
            (&Value::Null, &json!(false)),
            "F1 fresh poll clears fault"
        );
        let cold = run(&s, &[json!({"t": "error", "where": "ai", "err": "boom"})]);
        assert_eq!(
            cold.ai["fault"],
            json!("boom"),
            "F1 first-start crash visible"
        );
        let other = run(&s0, &[json!({"t": "error", "where": "net", "err": "x"})]);
        assert_eq!(other.ai, s0.ai, "F1 non-ai error leaves ai untouched");
    }

    #[test]
    fn reducer_branches() {
        let s = SidecarState::default();
        let r = run(
            &s,
            &[
                json!({"t": "hello", "v": 1}),
                json!({"t": "ready"}),
                json!({"t": "tehran", "time": "12:00"}),
                json!({"t": "hist", "items": null}),
                json!({"t": "checks", "loading": true}),
                json!({"t": "ai_providers", "providers": ["claude"]}),
                json!({"t": "nope"}),
            ],
        );
        assert_eq!(
            (r.hello.clone(), r.ready, r.tehran.clone()),
            (json!({"v": 1}), true, json!("12:00"))
        );
        assert_eq!(
            (r.hist.clone(), r.checks.clone()),
            (json!([]), json!({"loading": true}))
        );
        assert_eq!(r.ai_providers, json!(["claude"]));
        let c = run(&r, &[json!({"t": "checks", "x": 1, "loading": false})]);
        assert_eq!(c.checks, json!({"x": 1, "loading": false}));
        let errs = run(
            &s,
            &(0..12)
                .map(|i| json!({"t": "error", "where": "net", "err": i}))
                .collect::<Vec<_>>(),
        );
        assert_eq!((errs.errors.len(), &errs.errors[0]["err"]), (10, &json!(2)));
        let ai = run(&s, &[json!({"t": "ai", "status": "wait"})]);
        assert_eq!(
            ai.ai,
            json!({"status": "wait"}),
            "absent claude/codex stay absent"
        );
        assert_eq!(
            run(&ai, &[json!({"t": "ai"})]).ai["status"],
            Value::Null,
            "status resets"
        );
    }

    #[test]
    fn relabel_snapshot() {
        let s = run(
            &SidecarState::default(),
            &[
                json!({"t": "ai", "accounts": [{"id": "a", "label": "x"}, {"id": "b", "label": "y"}]}),
            ],
        );
        let r = run(
            &s,
            &[
                json!({"t": "ai_accounts", "accounts": [{"id": "a", "label": "Work"}, {"id": "b", "label": "y"}, {"id": 3}]}),
            ],
        );
        assert_eq!(
            r.ai["accounts"],
            json!([{"id": "a", "label": "Work"}, {"id": "b", "label": "y"}])
        );
        assert_eq!(
            run(
                &s,
                &[json!({"t": "ai_accounts", "accounts": [{"id": "b", "label": "y"}]})]
            ),
            s
        );
        assert_eq!(run(&s, &[json!({"t": "ai_accounts"})]), s);
    }
}
