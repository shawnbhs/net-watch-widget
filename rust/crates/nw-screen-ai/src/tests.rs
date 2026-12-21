use super::*;
use nw_ui_state::fixtures;

const NOW: f64 = 1_000_000.0;

fn fx(name: &str) -> UiState {
    fixtures::by_name(name, NOW).expect(name)
}

fn pick(id: &str, week: bool, keys: Option<&[&str]>) -> Pick {
    Pick {
        id: id.into(),
        week,
        keys: keys.map(|k| k.iter().map(|s| s.to_string()).collect()),
    }
}

#[test]
fn head_texts_and_actions() {
    let full = fx("full");
    assert_eq!(polled_text(&full.sc.ai), "\u{25F7} 1:29 pm");
    assert_eq!(polled_text(&fx("booting_empty").sc.ai), "\u{2026}");
    assert!(!refresh_spinning(&full.sc.ai));
    assert!(refresh_spinning(&json!({"status": "polling"})));
    assert_eq!(refresh_action(), Action::Send(json!({"cmd": "ai_refresh"})));
    assert_eq!(
        login_action("claude"),
        Action::Send(json!({"cmd": "ai_login", "which": "claude"}))
    );
}

#[test]
fn body_choice() {
    assert_eq!(
        body_kind(&fx("ai_off_iran").sc.ai, true),
        Body::Off("VPN required".into()),
        "off wins over the accounts body"
    );
    assert_eq!(body_kind(&fx("full").sc.ai, true), Body::Accounts);
    assert_eq!(body_kind(&fx("full").sc.ai, false), Body::Legacy);
    assert_eq!(body_kind(&Value::Null, false), Body::Legacy);
}

#[test]
fn legacy_rows_from_full() {
    let rows = legacy_rows(&fx("full").sc.ai, NOW);
    let labels: Vec<_> = rows.iter().map(|r| r.label.as_str()).collect();
    assert_eq!(
        labels,
        [
            "Claude · 5h",
            "Claude · week",
            "Claude · Opus",
            "GPT · 5h",
            "GPT · week"
        ]
    );
    assert_eq!(rows[0].pct, Some(34.0));
    assert_eq!(rows[0].reset, "2h 27m");
    assert_eq!(reset_text(&rows[0].reset), "resets 2h 27m");
    assert_eq!(rows[0].tip, "Claude · 5h · 34% · resets in 2h 27m");
    assert_eq!(usage_tone(&rows[0]), Tone::Ink);
    assert_eq!(usage_tone(&rows[1]), Tone::Warn, "74% is amber");
    assert_eq!(usage_tone(&rows[2]), Tone::Bad, "91% is red");
    assert!(rows.iter().all(|r| !r.held));
}

#[test]
fn legacy_rows_hide_held_and_errors() {
    // A window the provider stopped reporting is not drawn.
    let ai = json!({"claude": {"err": "", "session_pct": 10.0}, "codex": null});
    let rows = legacy_rows(&ai, NOW);
    assert_eq!(rows.len(), 3, "claude week/model hidden; codex rows stay");
    assert_eq!(rows[0].label, "Claude · 5h");
    assert_eq!(rows[1].pct, None, "no codex block: a dash row");
    assert_eq!(rows[1].tip, "GPT · 5h");
    assert_eq!(usage_tone(&rows[1]), Tone::Faint);
    // Held: last number shown dimmed, muted, reset hidden.
    let ai = json!({"claude": {"err": "timeout", "held": true, "session_pct": 50.0,
        "session_reset": "1h"}});
    let r = &legacy_rows(&ai, NOW)[0];
    assert!(r.held);
    assert_eq!(r.pct, Some(50.0));
    assert_eq!(r.reset, "");
    assert_eq!(usage_tone(r), Tone::Muted);
    // Error without hold: every window drawn as a dash.
    let ai = json!({"claude": {"err": "timeout", "session_pct": 50.0}});
    let rows = legacy_rows(&ai, NOW);
    assert_eq!(rows.len(), 5);
    assert!(rows.iter().all(|r| r.pct.is_none() && !r.held));
}

#[test]
fn note_plans_and_wait() {
    let n = ai_note_line(&fx("full").sc.ai).unwrap();
    assert_eq!(n.text, "Claude MAX · GPT PLUS", "age 0 adds no 'as of'");
    assert_eq!(n.tone, Tone::Muted);
    let ai = json!({"age": 300, "claude": {"err": "", "plan": "PRO"}});
    assert_eq!(ai_note_line(&ai).unwrap().text, "as of 5m ago · Claude PRO");
    assert_eq!(ai_note_line(&json!({})), None);

    let w = ai_note_line(&fx("ai_wait_checks_loading_net_busy").sc.ai).unwrap();
    assert_eq!(w.text, "rate limited \u{2014} 9 min left");
    assert_eq!(w.tone, Tone::Faint, "only a wait: no failure");
    let w = ai_note_line(&json!({"status": "wait", "seconds": 20})).unwrap();
    assert_eq!(w.text, "next poll in under a minute");
}

#[test]
fn note_failures() {
    let ai = json!({
        "retry": 3900,
        "claude": {"err": "LOGIN_EXPIRED:claude"},
        "codex": {"err": "rate limited", "limit_reached": true},
    });
    let n = ai_note_line(&ai).unwrap();
    assert_eq!(
        n.text,
        "Claude: login expired \u{2014} click to sign in  |  GPT: rate limited \u{b7} retry in 1h 5m  |  GPT limit reached!"
    );
    assert_eq!(n.tone, Tone::Warn);
    assert_eq!(n.login.as_deref(), Some("claude"));
    // A setup hint alone is faint and not clickable.
    let n = ai_note_line(&json!({"claude": {"err": "not logged in", "setup": true}})).unwrap();
    assert_eq!(n.text, "Claude: not logged in");
    assert_eq!(n.tone, Tone::Faint);
    assert_eq!(n.login, None);
    assert_eq!(
        login_expired_which("x LOGIN_EXPIRED:codex_1 y"),
        Some("codex_1".into())
    );
    assert_eq!(login_expired_which("LOGIN_EXPIRED:"), None);
}

#[test]
fn fault_line_source() {
    let mut s = fx("full");
    s.apply(&json!({"t": "error", "where": "ai", "err": "boom"}), NOW);
    assert_eq!(
        ai_fault_note(Some(&s.sc.ai)).as_deref(),
        Some("AI poll failed \u{2014} boom")
    );
}

#[test]
fn picker_rows_from_fixture() {
    let s = fx("picker_open");
    let rows = picker_rows(&s, NOW);
    let ids: Vec<_> = rows.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(
        ids,
        [
            "acc-claude-1",
            "acc-codex-1",
            "acc-claude-2",
            "acc-copilot-1",
            "acc-windsurf-1"
        ]
    );
    let c = &rows[0];
    assert!(c.on);
    assert_eq!(c.name, "Claude work");
    assert_eq!(c.color, 0xd97757ff);
    let labels: Vec<_> = c.wins.iter().map(|w| w.label.as_str()).collect();
    assert_eq!(labels, ["5h", "week", "Opus"]);
    assert_eq!(
        c.shown,
        ["session_pct", "week_pct"],
        "old pick: first + week"
    );
    assert_eq!(rows[1].shown, ["sess_pct"]);
    assert!(!rows[2].on && rows[2].wins.is_empty() && rows[2].shown.is_empty());
    assert!(!is_dirty(&s));
    assert_eq!(picker_rows(&fx("booting_empty"), NOW), vec![]);
}

#[test]
fn picker_draft_edits() {
    let d = vec![pick("a", true, None)];
    assert_eq!(toggle_pick(&d, "a"), vec![]);
    assert_eq!(
        toggle_pick(&d, "b"),
        vec![pick("a", true, None), pick("b", false, None)]
    );
    let s = fx("picker_open");
    let rows = picker_rows(&s, NOW);
    let draft = draft_of(&s);
    let next = toggle_pick_window(&draft, "acc-claude-1", &rows[0].wins, "model_pct");
    assert_eq!(
        next[0],
        pick(
            "acc-claude-1",
            true,
            Some(&["session_pct", "week_pct", "model_pct"])
        )
    );
    assert_eq!(next[1], draft[1], "other picks untouched");
    let mut s2 = s.clone();
    s2.reduce_action(&Action::SetPicksDraft(Some(next.clone())), NOW);
    assert!(is_dirty(&s2));
    assert_eq!(picker_rows(&s2, NOW)[0].shown.len(), 3);
    s2.reduce_action(&Action::SavePicks(next.clone()), NOW);
    assert_eq!(s2.picks, next);
    assert!(!is_dirty(&s2));
}

#[test]
fn picker_texts_and_keys() {
    assert_eq!(
        pick_title("Claude work", true),
        "Hide Claude work from the tab"
    );
    assert_eq!(pick_title("Copilot", false), "Show Copilot on the tab");
    assert_eq!(save_title(true), "Save and show these on the tab");
    assert_eq!(save_title(false), "Nothing changed");
    assert_eq!(picker_key_action("escape"), Some(Action::CloseSheet));
    assert_eq!(picker_key_action("enter"), None);
}

#[test]
fn surface_and_rise() {
    let mut s = fx("full");
    assert_eq!(surface(&s), Surface::Rest);
    s.moving = true;
    assert_eq!(surface(&s), Surface::Flat);
    assert_eq!(surface(&fx("scale_60_solo")), Surface::Solo);
    assert_eq!(rise(&fx("full"), NOW), None);
    assert_eq!(
        rise(&fx("booting_empty"), NOW),
        Some(Duration::from_millis(130))
    );
}

#[test]
fn picker_pins_every_account_incl_expired_and_persists() {
    let mut s = fx("picker_open");
    s.sc.ai = serde_json::json!({"accounts": [
        {"id": "a1", "provider": "claude", "label": "Work", "usage": {"session_pct": 10.0, "week_pct": 20.0}},
        {"id": "a2", "provider": "claude", "label": "Old", "error": "LOGIN_EXPIRED:claude", "needs_login": true},
        {"id": "a3", "provider": "copilot", "label": "Off", "error": "offline (timeout)"}
    ]});
    s.picks = vec![];
    s.picks_draft = None;
    let rows = picker_rows(&s, NOW);
    let ids: Vec<_> = rows.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(ids, ["a1", "a2", "a3"], "every account is pinnable");
    let mut d = draft_of(&s);
    for r in &rows {
        d = toggle_pick(&d, &r.id);
    }
    assert_eq!(d.len(), 3);
    let dir = tempfile::tempdir().unwrap();
    let p = dir.path().join("mini-ai.json");
    let json = nw_uilogic::picker::save_mini_ai(&d);
    std::fs::write(&p, &json).unwrap();
    let back = nw_uilogic::picker::load_mini_ai(std::fs::read_to_string(&p).ok().as_deref());
    assert_eq!(back, d);
}
