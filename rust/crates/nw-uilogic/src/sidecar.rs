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
/// Clones the whole state; hot paths should call [`reduce_in_place`].
pub fn reduce(s: &SidecarState, msg: &Value) -> SidecarState {
    let mut n = s.clone();
    reduce_in_place(&mut n, msg);
    n
}

/// Same as [`reduce`] but mutates `s`, so a message costs only its own slice
/// (no copy of `hist`, `ai` rows or the error list).
pub fn reduce_in_place(s: &mut SidecarState, msg: &Value) {
    let mut rest = obj(msg);
    let t = rest.remove("t");
    match t.as_ref().and_then(Value::as_str).unwrap_or_default() {
        "hello" => s.hello = Value::Object(rest),
        "ready" => s.ready = true,
        "net" => s.net = Value::Object(rest),
        "hw" => s.hw = Value::Object(rest),
        "tz" => s.tz = Value::Object(rest),
        "tehran" => s.tehran = rest.remove("time").unwrap_or(Value::Null),
        "netstate" => s.netstate = Value::Object(rest),
        "hist" => s.hist = nn(rest.get("items")).cloned().unwrap_or_else(|| json!([])),
        "ai" => {
            let fresh = rest.get("stale") == Some(&Value::Bool(false))
                || rest.get("accounts").is_some_and(Value::is_array);
            let mut ai = match std::mem::take(&mut s.ai) {
                Value::Object(m) => m,
                _ => Map::new(),
            };
            let status = nn(rest.get("status")).cloned().unwrap_or(Value::Null);
            let new_claude = rest.remove("claude");
            let new_codex = rest.remove("codex");
            for (k, next) in [("claude", new_claude), ("codex", new_codex)] {
                match keep(ai.get(k), next.as_ref()) {
                    Some(v) => ai.insert(k.into(), v),
                    None => ai.remove(k),
                };
            }
            ai.extend(
                rest.into_iter()
                    .filter(|(k, _)| k != "claude" && k != "codex"),
            );
            if fresh {
                ai.insert("fault".into(), Value::Null);
            }
            ai.insert("status".into(), status);
            s.ai = Value::Object(ai);
        }
        "ai_accounts" => relabel_in_place(s, rest.get("accounts")),
        "checks" => {
            if truthy(rest.get("loading")) {
                let mut c = match std::mem::take(&mut s.checks) {
                    Value::Object(m) => m,
                    _ => Map::new(),
                };
                c.insert("loading".into(), Value::Bool(true));
                s.checks = Value::Object(c);
            } else {
                rest.insert("loading".into(), Value::Bool(false));
                s.checks = Value::Object(rest);
            }
        }
        "ai_providers" => {
            s.ai_providers = nn(rest.get("providers"))
                .cloned()
                .unwrap_or_else(|| json!([]))
        }
        "error" => {
            if s.errors.len() >= 10 {
                s.errors.drain(..s.errors.len() - 9);
            }
            let is_ai = rest.get("where").and_then(Value::as_str) == Some("ai");
            let fault = nn(rest.get("err"))
                .map(js_string)
                .unwrap_or_else(|| "unknown error".into());
            s.errors.push(Value::Object(rest));
            if is_ai {
                let mut ai = match std::mem::take(&mut s.ai) {
                    Value::Object(m) => m,
                    _ => Map::new(),
                };
                if let Some(Value::Array(rows)) = ai.get_mut("accounts") {
                    for r in rows.iter_mut() {
                        if let Some(o) = r.as_object_mut() {
                            o.insert("stale".into(), Value::Bool(true));
                        }
                    }
                }
                ai.insert("stale".into(), Value::Bool(true));
                ai.insert("fault".into(), Value::String(fault));
                s.ai = Value::Object(ai);
            }
        }
        _ => {}
    }
}

/// `relabel(s, snapshot)` (useSidecar.js:118-131): renames rows from an
/// `ai_accounts` snapshot without waiting for the next poll.
pub fn relabel(s: &SidecarState, snapshot: Option<&Value>) -> SidecarState {
    let mut n = s.clone();
    relabel_in_place(&mut n, snapshot);
    n
}

fn relabel_in_place(s: &mut SidecarState, snapshot: Option<&Value>) {
    let (Some(Value::Array(rows)), Some(Value::Array(snap))) = (s.ai.get_mut("accounts"), snapshot)
    else {
        return;
    };
    let names: std::collections::HashMap<&str, &str> = snap
        .iter()
        .filter_map(|r| Some((r.get("id")?.as_str()?, r.get("label")?.as_str()?)))
        .collect();
    for r in rows.iter_mut() {
        let Some(label) = r
            .get("id")
            .and_then(Value::as_str)
            .and_then(|i| names.get(i))
        else {
            continue;
        };
        if r.get("label").and_then(Value::as_str) != Some(label)
            && let Some(o) = r.as_object_mut()
        {
            o.insert("label".into(), Value::String((*label).into()));
        }
    }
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
