//! The AI pane's command bookkeeping: which rows are busy, the one-line notice,
//! the sign-in stage. Port of `useAiCommands` (AiAccounts.jsx:218-456).
//!
//! React timers become deadlines: the shell calls [`Commands::tick`] with the
//! current time (one frame or a 100 ms timer is plenty) and re-renders.

use crate::{js_string, nn, str_of};
use serde_json::Value;
use std::collections::BTreeMap;

/// Backstop for an ordinary command (`PENDING_MS`).
pub const PENDING_MS: f64 = 12_000.0;
/// Backstop once a sign-in beat arrives: a human is in a browser.
pub const LOGIN_PENDING_MS: f64 = 300_000.0;
pub const NOTICE_HOLD_MS: f64 = 3_800.0;
pub const NOTICE_FADE_MS: f64 = 700.0;
/// Pending key for "add account" (a roster change, not a row change).
pub const ADD_KEY: &str = "nw:add";

/// `CMD_LABEL`.
pub fn cmd_label(cmd: &str) -> Option<&'static str> {
    Some(match cmd {
        "ai_account_add" => "Add account",
        "ai_account_remove" => "Remove account",
        "ai_account_rename" => "Rename",
        "ai_account_login" => "Sign-in",
        "ai_account_refresh" => "Refresh",
        "ai_accounts_list" => "Account list",
        "ai_providers" => "Provider list",
        _ => return None,
    })
}

/// `ERROR_LABEL`: sidecar `error.where` values this pane owns.
pub fn error_label(where_: &str) -> Option<&'static str> {
    Some(match where_ {
        "ai_accounts" => "Account poll failed",
        "ai_migrate" => "Adopting existing logins failed",
        "ai_login_teardown" => "Sign-in cleanup failed — a sandbox may be left on disk",
        _ => return None,
    })
}

/// `clip(text)`: whitespace collapsed, never truncated.
pub fn clip(text: &str) -> String {
    text.split_whitespace().collect::<Vec<_>>().join(" ")
}

/// `accountSig(a)`: what a command is expected to change on its row.
pub fn account_sig(a: Option<&Value>) -> String {
    let Some(a) = nn(a) else { return String::new() };
    let s = |k: &str| nn(a.get(k)).map(js_string).unwrap_or_default();
    let flag = |k: &str| if crate::truthy(a.get(k)) { "1" } else { "0" };
    let usage =
        serde_json::to_string(nn(a.get("usage")).unwrap_or(&Value::Null)).unwrap_or_default();
    [
        s("status"),
        s("error"),
        s("label"),
        flag("needs_login").into(),
        flag("held").into(),
        usage,
    ]
    .join("|")
}

/// `rosterSig(list)`.
pub fn roster_sig(list: &[Value]) -> String {
    list.iter()
        .map(|a| a.get("id").map(js_string).unwrap_or_default())
        .collect::<Vec<_>>()
        .join(",")
}

fn sig_for(key: &str, accounts: &[Value]) -> String {
    if key == ADD_KEY {
        roster_sig(accounts)
    } else {
        account_sig(
            accounts
                .iter()
                .find(|a| a.get("id").and_then(Value::as_str) == Some(key)),
        )
    }
}

#[derive(Clone, Debug, PartialEq)]
pub struct Pending {
    pub cmd: String,
    pub sig: String,
    pub deadline: f64,
}

#[derive(Clone, Debug, PartialEq)]
pub struct Notice {
    pub text: String,
    /// Failure (red) vs progress beat.
    pub bad: bool,
    pub fading: bool,
    fade_at: f64,
    drop_at: f64,
}

#[derive(Clone, Debug, Default, PartialEq)]
pub struct Commands {
    pub pending: BTreeMap<String, Pending>,
    pub notice: Option<Notice>,
    /// The sidecar's last login `stage`, or None when no sign-in runs.
    pub stage: Option<String>,
}

impl Commands {
    pub fn is_busy(&self, key: &str) -> bool {
        self.pending.contains_key(key)
    }

    fn forget<I: IntoIterator<Item = String>>(&mut self, keys: I) {
        for k in keys {
            self.pending.remove(&k);
        }
    }

    /// `announce(text, bad)`: long texts (>90 chars) hold four times longer.
    pub fn announce(&mut self, text: &str, bad: bool, now: f64) {
        let text = clip(text);
        let hold = NOTICE_HOLD_MS * if crate::js_len(&text) > 90 { 4.0 } else { 1.0 };
        self.notice = Some(Notice {
            text,
            bad,
            fading: false,
            fade_at: now + hold,
            drop_at: now + hold + NOTICE_FADE_MS,
        });
    }

    /// `begin(key, cmd, run)`: marks the row busy. The caller sends the command.
    pub fn begin(&mut self, key: &str, cmd: &str, accounts: &[Value], now: f64) {
        let sig = sig_for(key, accounts);
        self.pending.insert(
            key.into(),
            Pending {
                cmd: cmd.into(),
                sig,
                deadline: now + PENDING_MS,
            },
        );
    }

    /// Effect (1): a row whose signature changed has landed its command.
    pub fn on_accounts(&mut self, accounts: &[Value]) {
        self.pending.retain(|k, p| sig_for(k, accounts) == p.sig);
    }

    fn pending_with(&self, cmd: &str) -> Vec<String> {
        self.pending
            .iter()
            .filter(|(_, p)| p.cmd == cmd)
            .map(|(k, _)| k.clone())
            .collect()
    }

    /// Effect (2): a raw sidecar/main message (`ai_error`, `billing`,
    /// `ai_accounts`, `error`). Anything else is ignored.
    pub fn on_message(&mut self, msg: &Value, now: f64) {
        let get = |k: &str| msg.get(k);
        match str_of(get("t")).unwrap_or_default() {
            "ai_error" => {
                self.stage = None;
                let cmd = str_of(get("cmd")).unwrap_or_default();
                let hit = self.pending_with(cmd);
                let all: Vec<String> = self.pending.keys().cloned().collect();
                self.forget(if hit.is_empty() { all } else { hit });
                let why = nn(get("error"))
                    .map(js_string)
                    .unwrap_or_else(|| "invalid arguments".into());
                self.announce(
                    &format!("{} refused — {why}", cmd_label(cmd).unwrap_or("Command")),
                    true,
                    now,
                );
            }
            "billing" => {
                let status = nn(get("status"))
                    .map(js_string)
                    .unwrap_or_else(|| "unknown".into());
                let text = str_of(get("reason"))
                    .filter(|r| !r.is_empty())
                    .map(str::to_string)
                    .unwrap_or(status);
                let st = str_of(get("status"));
                let bad = st != Some("login_required") && st != Some("forgotten");
                self.announce(&format!("Billing: {text}"), bad, now);
            }
            "ai_accounts" => {
                let err = str_of(get("err")).filter(|e| !e.is_empty());
                let note = str_of(get("note")).filter(|e| !e.is_empty());
                if let Some(text) = err.or(note) {
                    self.announce(text, err.is_some(), now);
                }
                if str_of(get("status")) == Some("login") {
                    self.stage = str_of(get("stage")).map(str::to_string);
                    for p in self.pending.values_mut() {
                        p.deadline = now + LOGIN_PENDING_MS;
                    }
                    return;
                }
                self.stage = None;
                self.pending.clear();
            }
            "error" => {
                let where_ = str_of(get("where")).unwrap_or_default();
                if let Some(label) = error_label(where_) {
                    let err = nn(get("err"))
                        .map(js_string)
                        .unwrap_or_else(|| "failed".into());
                    self.announce(&format!("{label} — {err}"), true, now);
                    return;
                }
                if where_ == "stdin"
                    && let Some(name) =
                        str_of(get("err")).and_then(|e| e.strip_prefix("unknown command:"))
                    && let Some(label) = cmd_label(name.trim())
                {
                    let hit = self.pending_with(name.trim());
                    self.forget(hit);
                    self.announce(
                        &format!("{label} is not available in this sidecar build."),
                        true,
                        now,
                    );
                }
            }
            _ => {}
        }
    }

    /// Fire every timer due at `now`. Returns true when anything changed.
    pub fn tick(&mut self, now: f64) -> bool {
        let mut changed = false;
        let mut due: Vec<(f64, String, String)> = self
            .pending
            .iter()
            .filter(|(_, p)| p.deadline <= now)
            .map(|(k, p)| (p.deadline, k.clone(), p.cmd.clone()))
            .collect();
        due.sort_by(|a, b| a.0.total_cmp(&b.0));
        for (at, key, cmd) in due {
            self.pending.remove(&key);
            let label = cmd_label(&cmd).unwrap_or("Command");
            self.announce(
                &format!("{label} got no answer — nothing changed, try again."),
                true,
                at,
            );
            changed = true;
        }
        if let Some(n) = &mut self.notice {
            if now >= n.drop_at {
                self.notice = None;
                changed = true;
            } else if now >= n.fade_at && !n.fading {
                n.fading = true;
                changed = true;
            }
        }
        changed
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    fn accts() -> Vec<Value> {
        vec![json!({"id": "a1", "status": "ok", "usage": {"sess_pct": 3}})]
    }

    #[test]
    fn begin_lands_on_signature_change() {
        let mut c = Commands::default();
        c.begin("a1", "ai_account_refresh", &accts(), 0.0);
        c.begin(ADD_KEY, "ai_account_add", &accts(), 0.0);
        c.on_accounts(&accts());
        assert_eq!(c.pending.len(), 2, "nothing changed yet");
        c.on_accounts(&[json!({"id": "a1", "status": "ok", "usage": {"sess_pct": 4}})]);
        assert_eq!(c.pending.keys().collect::<Vec<_>>(), [ADD_KEY]);
        c.on_accounts(&[json!({"id": "a1"}), json!({"id": "b"})]);
        assert!(c.pending.is_empty());
    }

    #[test]
    fn timeout_and_notice_fade() {
        let mut c = Commands::default();
        c.begin("a1", "ai_account_rename", &accts(), 0.0);
        assert!(!c.tick(PENDING_MS - 1.0));
        assert!(c.tick(PENDING_MS));
        let n = c.notice.clone().unwrap();
        assert_eq!(
            (n.text.as_str(), n.bad),
            ("Rename got no answer — nothing changed, try again.", true)
        );
        assert!(c.tick(PENDING_MS + NOTICE_HOLD_MS));
        assert!(c.notice.as_ref().unwrap().fading);
        assert!(c.tick(PENDING_MS + NOTICE_HOLD_MS + NOTICE_FADE_MS));
        assert!(c.notice.is_none());
        c.announce(&"x ".repeat(50), false, 0.0);
        assert!(!c.tick(NOTICE_HOLD_MS * 4.0 - 1.0), "long notice holds 4x");
    }

    #[test]
    fn messages() {
        let mut c = Commands::default();
        c.begin("a1", "ai_account_login", &accts(), 0.0);
        c.begin("b", "ai_account_rename", &accts(), 0.0);
        c.on_message(
            &json!({"t": "ai_error", "cmd": "ai_account_rename", "error": "bad name"}),
            1.0,
        );
        assert_eq!(c.pending.keys().collect::<Vec<_>>(), ["a1"]);
        assert_eq!(c.notice.as_ref().unwrap().text, "Rename refused — bad name");
        c.on_message(&json!({"t": "ai_accounts", "status": "login", "stage": "console", "note": "a  sign-in\nwindow is open"}), 2.0);
        assert_eq!(
            (c.stage.as_deref(), c.pending["a1"].deadline),
            (Some("console"), 2.0 + LOGIN_PENDING_MS)
        );
        let n = c.notice.as_ref().unwrap();
        assert_eq!(
            (n.text.as_str(), n.bad),
            ("a sign-in window is open", false)
        );
        c.on_message(
            &json!({"t": "ai_accounts", "err": "sign-in cancelled", "note": "x"}),
            3.0,
        );
        assert!(c.pending.is_empty() && c.stage.is_none());
        assert_eq!(c.notice.as_ref().unwrap().text, "sign-in cancelled");
        c.begin("a1", "ai_account_login", &accts(), 0.0);
        c.on_message(&json!({"t": "ai_error", "cmd": "zzz"}), 4.0);
        assert!(
            c.pending.is_empty(),
            "unmatched refusal releases everything"
        );
        assert_eq!(
            c.notice.as_ref().unwrap().text,
            "Command refused — invalid arguments"
        );
        c.on_message(&json!({"t": "billing", "status": "login_required"}), 5.0);
        let n = c.notice.as_ref().unwrap();
        assert_eq!((n.text.as_str(), n.bad), ("Billing: login_required", false));
        c.on_message(&json!({"t": "error", "where": "ai_migrate"}), 6.0);
        assert_eq!(
            c.notice.as_ref().unwrap().text,
            "Adopting existing logins failed — failed"
        );
        c.begin("a1", "ai_providers", &accts(), 0.0);
        c.on_message(
            &json!({"t": "error", "where": "stdin", "err": "unknown command: ai_providers"}),
            7.0,
        );
        assert!(c.pending.is_empty());
        assert_eq!(
            c.notice.as_ref().unwrap().text,
            "Provider list is not available in this sidecar build."
        );
    }
}
