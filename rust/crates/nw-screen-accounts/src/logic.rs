//! Pure helpers of the AiAccounts panel (AiAccounts.jsx :769-1596): filters,
//! which detail rows show, fault/chip texts, and the Action each control sends.
//! The data rules themselves live in `nw_uilogic::accounts`.

use nw_ui_state::{Action, Sheet};
use nw_uilogic::accounts::{self as ac, Fault, FaultKind, QuotaRow};
use nw_uilogic::countdown::{Kind, SubView, Tier};
use serde_json::{Value, json};

/// Longest text the single-line inputs accept.
/// ponytail: fixed cap, the React inputs had none; raise if labels get longer.
pub const MAX_INPUT: usize = 80;

pub fn str_at<'a>(v: &'a Value, k: &str) -> &'a str {
    v.get(k).and_then(Value::as_str).unwrap_or("")
}

/// Provider display name of an account.
pub fn prov_name(a: &Value, providers: &[Value]) -> String {
    ac::provider_name(providers, a.get("provider").and_then(Value::as_str))
}

/// `account.label || providerName(...)`.
pub fn display_name(a: &Value, providers: &[Value]) -> String {
    match str_at(a, "label").trim() {
        "" => prov_name(a, providers),
        l => l.to_string(),
    }
}

/// Roster filter (:1440-1444): label, provider name or provider id contain
/// the trimmed, lower-cased query.
pub fn filter_accounts<'a>(
    accounts: &'a [Value],
    providers: &[Value],
    query: &str,
) -> Vec<&'a Value> {
    let needle = query.trim().to_lowercase();
    accounts
        .iter()
        .filter(|a| {
            needle.is_empty()
                || str_at(a, "label").to_lowercase().contains(&needle)
                || prov_name(a, providers).to_lowercase().contains(&needle)
                || str_at(a, "provider").to_lowercase().contains(&needle)
        })
        .collect()
}

/// The account the right pane shows: the selected id, else the first shown row.
pub fn pick_selected<'a>(
    all: &'a [Value],
    shown: &[&'a Value],
    id: Option<&str>,
) -> Option<&'a Value> {
    id.and_then(|id| all.iter().find(|a| str_at(a, "id") == id))
        .or_else(|| shown.first().copied())
}

/// Provider sheet filter (:909-912): name or id.
pub fn filter_providers<'a>(providers: &'a [Value], query: &str) -> Vec<&'a Value> {
    let needle = query.trim().to_lowercase();
    providers
        .iter()
        .filter(|p| {
            needle.is_empty()
                || str_at(p, "name").to_lowercase().contains(&needle)
                || str_at(p, "id").to_lowercase().contains(&needle)
        })
        .collect()
}

/// A provider row of the add sheet: can it be picked, and why not.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ProvRow {
    pub live: bool,
    pub chip: Option<&'static str>,
}

pub fn provider_row(p: &Value) -> ProvRow {
    let status_live = str_at(p, "status") == "live";
    let no_login = p.get("login") == Some(&Value::Bool(false));
    let live = status_live && !no_login;
    let chip = match (live, status_live) {
        (true, _) => None,
        (false, true) => Some("sign-in not available yet"),
        (false, false) => Some("not wired up yet"),
    };
    ProvRow { live, chip }
}

/// One key press in a single-line input.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Edit {
    Set(String),
    Escape,
    Enter,
    Ignored,
}

/// `key` / `key_char` are GPUI's `Keystroke` fields; `command` = Ctrl or Win
/// held without AltGr (shortcuts are not text).
pub fn edit(buf: &str, key: &str, key_char: Option<&str>, command: bool) -> Edit {
    match key {
        "escape" => return Edit::Escape,
        "enter" => return Edit::Enter,
        "backspace" => {
            let mut s = buf.to_string();
            return match s.pop() {
                Some(_) => Edit::Set(s),
                None => Edit::Ignored,
            };
        }
        _ => {}
    }
    match key_char {
        Some(c) if !command && !c.is_empty() && !c.chars().any(char::is_control) => {
            if buf.chars().count() + c.chars().count() > MAX_INPUT {
                return Edit::Ignored;
            }
            Edit::Set(format!("{buf}{c}"))
        }
        _ => Edit::Ignored,
    }
}

/// Enter in the rename box: save only a real change, always close.
pub fn rename_actions(id: &str, original: &str, draft: &str) -> Vec<Action> {
    let d = draft.trim();
    let mut out = Vec::new();
    if !d.is_empty() && d != original.trim() {
        out.push(Action::cmd(
            "ai_account_rename",
            json!({"id": id, "label": d}),
        ));
    }
    out.push(Action::CloseSheet);
    out
}

/// The sign-in warning's confirm: add a new account, or sign an existing one in again.
pub fn signin_confirm(provider: &str, name: &str, account_id: Option<&str>) -> Action {
    match account_id {
        Some(id) => Action::cmd("ai_account_login", json!({"id": id})),
        None => Action::cmd(
            "ai_account_add",
            json!({"provider": provider, "label": name}),
        ),
    }
}

/// "Login expired — click to sign in" opens the same warning for that account.
pub fn sign_in_again(a: &Value) -> Action {
    Action::OpenSheet(Sheet::SignInWarning {
        provider: str_at(a, "provider").into(),
        account_id: Some(str_at(a, "id").into()),
    })
}

pub fn refresh_action(id: &str) -> Action {
    Action::cmd("ai_account_refresh", json!({"id": id}))
}

pub fn remove_action(id: &str) -> Action {
    Action::cmd("ai_account_remove", json!({"id": id}))
}

/// What the detail body shows under the header.
#[derive(Clone, Debug, PartialEq)]
pub enum Body {
    Planned,
    Rows(Vec<QuotaRow>),
    Empty(&'static str),
}

pub const PLANNED_TEXT: &str = "Not wired up yet — this provider is registered so accounts can be kept, but it has no usage endpoint to read.";

pub fn body(a: &Value, planned: bool, fault: Option<&Fault>, now_ms: f64) -> Body {
    if planned {
        return Body::Planned;
    }
    let rows = ac::usage_rows(Some(a), now_ms);
    if !rows.is_empty() {
        return Body::Rows(rows);
    }
    Body::Empty(if fault.is_some() {
        "No usage figures from the last poll."
    } else {
        "No usage figures reported yet."
    })
}

/// The fault line under the body (planned accounts already say it in the body).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum FaultLine {
    /// Clickable, warn tone: sign in again.
    SignIn(String),
    Muted(String),
    Bad(String),
}

pub fn fault_line(f: Option<&Fault>) -> Option<FaultLine> {
    let f = f?;
    Some(match f.kind {
        FaultKind::Planned => return None,
        FaultKind::Expired => FaultLine::SignIn(f.full.clone()),
        FaultKind::Offline => FaultLine::Muted(f.full.clone()),
        FaultKind::Http => FaultLine::Bad(f.full.clone()),
    })
}

/// `${Math.round(pct)}%`.
pub fn pct_text(p: Option<f64>) -> String {
    match p {
        Some(p) if p.is_finite() => format!("{}%", p.round() as i64),
        _ => "—".into(),
    }
}

/// `resets 2h 27m`, empty when no reset is known.
pub fn reset_text(r: &str) -> String {
    if r.is_empty() {
        String::new()
    } else {
        format!("resets {r}")
    }
}

/// PlanCountdown text.
pub fn countdown_text(v: &SubView) -> String {
    match v.kind {
        Kind::Live => format!("{} {}", v.label, v.text),
        _ => v.text.clone(),
    }
}

/// PlanCountdown colour (rgb), `None` = ink-2.
pub fn tier_rgb(t: Tier) -> Option<u32> {
    match t {
        Tier::Red => Some(0xef4444),
        Tier::Amber => Some(0xf59e0b),
        Tier::Neutral => None,
    }
}

pub fn add_pending_text(stage: Option<&str>) -> &'static str {
    if stage == Some("console") {
        "Waiting for you to finish signing in — the sign-in window is open."
    } else {
        "Adding the account…"
    }
}

pub fn remove_prompt(name: &str) -> String {
    format!(
        "Remove {name} from the vault? This deletes its stored credential, and nothing in this app puts it back: the only way to return this account is to sign in to it again."
    )
}

pub fn signin_detail(provider: &str) -> String {
    format!(
        "If your browser is already signed in to {provider} as an account you do not want to add, this will connect that account again instead of asking. To add a different one, sign out on {provider}'s own site first, or open the sign-in in a private / incognito window."
    )
}

#[cfg(test)]
mod tests {
    use super::*;
    use nw_uilogic::accounts::{classify, fallback_providers, is_planned};

    fn accts() -> Vec<Value> {
        vec![
            json!({"id": "a", "provider": "claude", "label": "Work"}),
            json!({"id": "b", "provider": "codex", "label": ""}),
            json!({"id": "c", "provider": "copilot", "label": "Spare"}),
        ]
    }

    fn ids(v: &[&Value]) -> Vec<String> {
        v.iter().map(|a| str_at(a, "id").to_string()).collect()
    }

    #[test]
    fn filter_by_label_provider_name_and_id() {
        let (a, p) = (accts(), fallback_providers());
        assert_eq!(ids(&filter_accounts(&a, &p, "")), ["a", "b", "c"]);
        assert_eq!(ids(&filter_accounts(&a, &p, "  WORK ")), ["a"]);
        assert_eq!(ids(&filter_accounts(&a, &p, "chatgpt")), ["b"]);
        assert_eq!(ids(&filter_accounts(&a, &p, "copilot")), ["c"]);
        assert!(filter_accounts(&a, &p, "zzz").is_empty());
    }

    #[test]
    fn selected_falls_back_to_first_shown() {
        let a = accts();
        let shown: Vec<&Value> = a.iter().skip(1).collect();
        assert_eq!(
            str_at(pick_selected(&a, &shown, Some("c")).unwrap(), "id"),
            "c"
        );
        assert_eq!(str_at(pick_selected(&a, &shown, None).unwrap(), "id"), "b");
        assert_eq!(
            str_at(pick_selected(&a, &shown, Some("gone")).unwrap(), "id"),
            "b"
        );
        assert!(pick_selected(&[], &[], None).is_none());
    }

    #[test]
    fn display_name_prefers_label() {
        let p = fallback_providers();
        assert_eq!(display_name(&accts()[0], &p), "Work");
        assert_eq!(display_name(&accts()[1], &p), "OpenAI Codex / ChatGPT");
    }

    #[test]
    fn provider_rows() {
        let p = fallback_providers();
        let row = |id: &str| provider_row(p.iter().find(|x| str_at(x, "id") == id).unwrap());
        assert_eq!(
            row("claude"),
            ProvRow {
                live: true,
                chip: None
            }
        );
        assert_eq!(row("cursor").chip, Some("sign-in not available yet"));
        assert_eq!(
            row("replit"),
            ProvRow {
                live: false,
                chip: Some("not wired up yet")
            }
        );
        assert_eq!(ids(&filter_providers(&p, "open")), ["codex"]);
        assert_eq!(filter_providers(&p, "").len(), p.len());
    }

    #[test]
    fn edits() {
        assert_eq!(edit("ab", "c", Some("c"), false), Edit::Set("abc".into()));
        assert_eq!(
            edit("ab", "space", Some(" "), false),
            Edit::Set("ab ".into())
        );
        assert_eq!(edit("ab", "backspace", None, false), Edit::Set("a".into()));
        assert_eq!(edit("", "backspace", None, false), Edit::Ignored);
        assert_eq!(edit("ab", "escape", None, false), Edit::Escape);
        assert_eq!(edit("ab", "enter", None, false), Edit::Enter);
        assert_eq!(edit("ab", "c", Some("c"), true), Edit::Ignored);
        assert_eq!(edit("ab", "tab", Some("\t"), false), Edit::Ignored);
        assert_eq!(
            edit(&"x".repeat(MAX_INPUT), "a", Some("a"), false),
            Edit::Ignored
        );
    }

    fn dbg(a: &[Action]) -> String {
        format!("{a:?}")
    }

    #[test]
    fn control_actions() {
        assert_eq!(
            dbg(&rename_actions("a", "Work", " Work ")),
            dbg(&[Action::CloseSheet])
        );
        assert_eq!(
            dbg(&rename_actions("a", "Work", "  ")),
            dbg(&[Action::CloseSheet])
        );
        assert_eq!(
            dbg(&rename_actions("a", "Work", " Home ")),
            dbg(&[
                Action::cmd("ai_account_rename", json!({"id": "a", "label": "Home"})),
                Action::CloseSheet
            ])
        );
        assert_eq!(
            dbg(&[signin_confirm("claude", "Claude Code", None)]),
            dbg(&[Action::cmd(
                "ai_account_add",
                json!({"provider": "claude", "label": "Claude Code"})
            )])
        );
        assert_eq!(
            dbg(&[signin_confirm("claude", "x", Some("a"))]),
            dbg(&[Action::cmd("ai_account_login", json!({"id": "a"}))])
        );
        assert_eq!(
            dbg(&[sign_in_again(&accts()[0])]),
            dbg(&[Action::OpenSheet(Sheet::SignInWarning {
                provider: "claude".into(),
                account_id: Some("a".into())
            })])
        );
        assert_eq!(
            dbg(&[refresh_action("a"), remove_action("a")]),
            dbg(&[
                Action::cmd("ai_account_refresh", json!({"id": "a"})),
                Action::cmd("ai_account_remove", json!({"id": "a"}))
            ])
        );
    }

    #[test]
    fn bodies_and_faults() {
        let p = fallback_providers();
        let ok = json!({"id": "a", "provider": "claude", "usage": {"session_pct": 34.0, "session_reset": "2h"}});
        assert!(matches!(body(&ok, false, None, 0.0), Body::Rows(r) if r.len() == 1));
        let expired = json!({"id": "b", "provider": "claude", "error": "LOGIN_EXPIRED:claude", "needs_login": true});
        let f = classify(Some(&expired), is_planned(Some(&expired), &p));
        assert_eq!(
            body(&expired, false, f.as_ref(), 0.0),
            Body::Empty("No usage figures from the last poll.")
        );
        assert!(
            matches!(fault_line(f.as_ref()), Some(FaultLine::SignIn(t)) if t.starts_with("Login expired"))
        );
        let off = json!({"provider": "copilot", "error": "offline (timeout)"});
        assert!(matches!(
            fault_line(classify(Some(&off), false).as_ref()),
            Some(FaultLine::Muted(_))
        ));
        let http = json!({"provider": "claude", "error": "HTTP 503 upstream"});
        assert!(
            matches!(fault_line(classify(Some(&http), false).as_ref()), Some(FaultLine::Bad(t)) if t.contains("503"))
        );
        let planned = json!({"provider": "replit"});
        assert!(is_planned(Some(&planned), &p));
        assert_eq!(body(&planned, true, None, 0.0), Body::Planned);
        assert_eq!(fault_line(classify(Some(&planned), true).as_ref()), None);
        assert_eq!(
            body(&json!({}), false, None, 0.0),
            Body::Empty("No usage figures reported yet.")
        );
    }

    #[test]
    fn texts() {
        assert_eq!(pct_text(Some(73.6)), "74%");
        assert_eq!(pct_text(None), "—");
        assert_eq!(reset_text(""), "");
        assert_eq!(reset_text("3d 4h"), "resets 3d 4h");
        assert_eq!(tier_rgb(Tier::Red), Some(0xef4444));
        assert_eq!(tier_rgb(Tier::Neutral), None);
        assert!(add_pending_text(Some("console")).starts_with("Waiting"));
        assert_eq!(add_pending_text(None), "Adding the account…");
        assert!(remove_prompt("Work").starts_with("Remove Work from the vault?"));
        assert!(signin_detail("Claude").contains("on Claude's own site"));
    }
}
