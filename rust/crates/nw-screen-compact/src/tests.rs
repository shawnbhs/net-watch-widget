//! Pure-helper tests (FAKE fixtures only).

use super::*;
use nw_ui_state::fixtures;
use serde_json::json;

const NOW: f64 = 1_800_000_000_000.0;

fn fx(name: &str) -> UiState {
    fixtures::by_name(name, NOW).expect("fixture")
}

#[test]
fn surface_table() {
    let mut s = fx("compact");
    assert_eq!(surface(&s), Surface::Rest);
    s.moving = true;
    assert_eq!(surface(&s), Surface::Flat);
    s.scale = 0.6;
    assert_eq!(surface(&s), Surface::Solo, "solo wins over flat");
    assert_eq!(surface(&fx("scale_60_solo")), Surface::Solo);
}

#[test]
fn rise_only_during_intro() {
    let s = fx("compact"); // booted 10 s ago
    assert_eq!(rise(&s, NOW, rise_ms::IP), None);
    let b = fx("booting_empty"); // booted now
    assert_eq!(rise(&b, NOW, rise_ms::AI), Some(Duration::from_millis(100)));
    assert_eq!(rise(&b, NOW + 900.0, rise_ms::AI), None);
}

#[test]
fn clock12_local() {
    // 2027-01-15 13:30:05 UTC
    let t = 1_768_483_805_000.0;
    assert_eq!(clock_text(t, 0), "01:30 pm");
    assert_eq!(clock_text(t, 3 * 3600 + 1800), "05:00 pm", "Tehran +03:30");
    assert_eq!(clock_text(t, -14 * 3600), "11:30 pm");
    assert_eq!(clock_text(0.0, 0), "12:00 am");
    assert_eq!(clock_text(43_200_000.0, 0), "12:00 pm");
    assert_eq!(clock_text(f64::NAN, 0), "12:00 am");
    // offset is whole seconds; the probe never panics
    let _ = local_offset_secs(t);
    let _ = local_offset_secs(f64::INFINITY);
}

#[test]
fn live_dot_and_tips() {
    assert_eq!(
        live_dot(&json!({"ip": "203.0.113.47"})),
        (true, "Receiving data")
    );
    for bad in [
        json!({}),
        json!({"ip": "?"}),
        json!({"ip": "Error"}),
        json!(null),
    ] {
        assert_eq!(live_dot(&bad), (false, "Waiting for data"), "{bad}");
    }
    assert_eq!(title_tip(false), "Drag to move");
    assert_eq!(title_tip(true), "Position locked");
    assert_eq!(drag_action(false), Some(Action::StartDrag));
    assert_eq!(drag_action(true), None);
    assert_eq!(drag_action(fx("locked").locked), None);
}

#[test]
fn tehran_and_vpn_chip() {
    assert_eq!(
        tehran_text(&json!("4:00 pm")).as_deref(),
        Some("THR 4:00 pm")
    );
    assert_eq!(tehran_text(&Value::Null), None);
    assert_eq!(tehran_text(&json!("")), None);
    assert_eq!(
        tehran_text(&fx("compact").sc.tehran).as_deref(),
        Some("THR 4:00 pm")
    );
    assert_eq!(vpn_chip(&json!({})), None, "hidden while unknown");
    assert_eq!(vpn_chip(&json!({"vpn": null})), None);
    assert_eq!(
        vpn_chip(&json!({"vpn": true})),
        Some((
            Vpn::Vpn,
            "VPN",
            "The two IP lookups disagree: a tunnel is rewriting one of them"
        ))
    );
    assert_eq!(
        vpn_chip(&json!({"vpn": false})),
        Some((Vpn::Direct, "DIRECT", "Both IP lookups agree"))
    );
}

#[test]
fn ip_card_texts() {
    let s = fx("compact");
    let net = &s.sc.net;
    assert_eq!(ip_head(net), "Germany");
    assert_eq!(ip_head(&Value::Null), "Net Watch");
    assert_eq!(net_text(net, "ip"), "203.0.113.47");
    assert_eq!(net_text(&Value::Null, "ip2"), "\u{2026}");
    assert_eq!(isp_text(net, true), "Example Transit GmbH");
    assert_eq!(isp_text(&json!({"isp": ""}), true), "looking up\u{2026}");
    assert_eq!(isp_text(&Value::Null, false), "starting\u{2026}");
    let b = fx("booting_empty");
    assert_eq!(isp_text(&b.sc.net, b.sc.ready), "looking up\u{2026}");
    // Runflare country is the whole name, never cut.
    assert_eq!(
        net_text(
            &json!({"country2": "United Kingdom of Great Britain"}),
            "country2"
        ),
        "United Kingdom of Great Britain"
    );
}

#[test]
fn ping_line_uses_pick_ping() {
    let (txt, tone) = pick_ping(Some(&fx("compact").sc.net));
    assert_eq!((txt.as_str(), tone), ("23ms", Tone::Good));
    let bad1 = json!({"ping1": "350ms", "ping2": "95ms"});
    assert_eq!(pick_ping(Some(&bad1)), ("95ms".into(), Tone::Warn));
    assert_eq!(pick_ping(None), ("\u{2026}".into(), Tone::Faint));
}

#[test]
fn copy_actions() {
    let net = fx("compact").sc.net;
    assert_eq!(copy_action(&net, "ip"), Action::Copy("203.0.113.47".into()));
    assert_eq!(
        copy_action(&net, "ip2"),
        Action::Copy("198.51.100.23".into())
    );
    assert_eq!(
        copy_action(&net, "local"),
        Action::Copy("192.168.1.34".into())
    );
    // Missing value: an empty copy the reducer drops.
    let a = copy_action(&Value::Null, "ip");
    assert_eq!(a, Action::Copy(String::new()));
    let mut s = UiState::default();
    assert_eq!(s.reduce_action(&a, 0.0), None);
}

#[test]
fn alert_props() {
    let s = fx("ip_changed");
    let (on, title) = alert(&s.ip_changed, "IP address", NOW + 1.0);
    assert!(on);
    assert_eq!(
        title.as_deref(),
        Some("IP address changed \u{2014} was 203.0.113.47")
    );
    let (on2, t2) = alert(&s.rf_changed, "Runflare exit", NOW + 1.0);
    assert!(!on2);
    assert_eq!(t2, None);
    assert!(!alert(&s.ip_changed, "IP address", NOW + 60_000.0).0);
}

#[test]
fn hw_values() {
    let hw = fx("compact").sc.hw;
    assert_eq!(hw_value(&hw, "cpu"), Some(37.0));
    assert_eq!(hw_value(&hw, "ram"), Some(71.5));
    assert_eq!(hw_value(&json!({"gpu": null}), "gpu"), None);
    assert_eq!(hw_value(&Value::Null, "gpu"), None);
}

#[test]
fn meter_fallbacks() {
    assert_eq!(meter_fallback("login expired"), "login");
    assert_eq!(meter_fallback("no reading yet"), "\u{2014}");
    assert_eq!(meter_fallback("offline (timeout)"), "err");
    assert_eq!(meter_fallback("awaiting refresh"), "err");
}

#[test]
fn ai_rows_compact_fixture() {
    let s = fx("compact");
    let rows = ai_rows(&s.sc.ai, &s.picks, NOW);
    assert_eq!(rows.len(), 2);
    let claude = &rows[0];
    assert_eq!(claude.id, "acc-claude-1");
    let labels: Vec<&str> = claude.meters.iter().map(|m| m.label.as_str()).collect();
    assert_eq!(labels, ["Claude work \u{b7} 5h", "Claude work \u{b7} week"]);
    assert_eq!(claude.meters[0].value, Some(34.0));
    assert_eq!(claude.meters[1].value, Some(74.0));
    assert_eq!(claude.meters[0].tone, 0xd97757ff);
    assert_eq!(
        claude.meters[1].tone, 0xd97757aa,
        "second meter = colour + aa"
    );
    assert_eq!(
        claude.meters[0].title,
        "Claude work \u{b7} 5h \u{b7} 34% \u{b7} resets in 2h 27m"
    );
    let codex = &rows[1];
    assert_eq!(codex.meters.len(), 1, "week off: one meter");
    assert_eq!(codex.meters[0].label, "ChatGPT home \u{b7} 5h");
    assert_eq!(codex.meters[0].value, Some(12.0));
}

#[test]
fn ai_rows_notes_and_empty() {
    let s = fx("compact");
    assert!(ai_rows(&s.sc.ai, &[], NOW).is_empty());
    let pick = |id: &str| Pick {
        id: id.into(),
        week: false,
        keys: None,
    };
    let rows = ai_rows(
        &s.sc.ai,
        &[pick("acc-claude-2"), pick("acc-copilot-1")],
        NOW,
    );
    assert_eq!(rows.len(), 2);
    let expired = &rows[0].meters[0];
    assert_eq!(expired.label, "Claude spare");
    assert_eq!(expired.value, None);
    assert_eq!(expired.fallback, "login");
    assert_eq!(expired.title, "Claude spare \u{b7} login expired");
    let off = &rows[1].meters[0];
    assert_eq!(off.fallback, "err");
    assert_eq!(off.title, "Copilot \u{b7} offline (timeout)");
    // AI off is merged into `ai` (useSidecar.js reduce), so the roster and the
    // last numbers stay on the compact meters, as in React.
    let o = fx("ai_off_iran");
    let r = ai_rows(&o.sc.ai, &[pick("acc-claude-1")], NOW);
    assert_eq!(r.len(), 1);
    assert_eq!(r[0].meters.len(), 1);
    assert_eq!(r[0].meters[0].value, Some(34.0));
    // No roster at all: the pick survives unmigrated and reads "no account added".
    let none = ai_rows(&json!({"off": true}), &[pick("acc-x")], NOW);
    assert_eq!(none[0].meters[0].label, "Removed account");
    assert_eq!(none[0].meters[0].fallback, "err");
    assert_eq!(
        none[0].meters[0].title,
        "Removed account \u{b7} no account added"
    );
}

#[test]
fn ai_rows_migrate_provider_pick() {
    let s = fx("compact");
    let rows = ai_rows(
        &s.sc.ai,
        &[Pick {
            id: "codex".into(),
            week: true,
            keys: None,
        }],
        NOW,
    );
    assert_eq!(rows.len(), 1);
    assert_eq!(rows[0].id, "acc-codex-1", "provider pick -> first account");
    assert_eq!(rows[0].meters.len(), 2, "week kept through migration");
    // A pick for a gone account drops once a roster exists.
    let gone = ai_rows(
        &s.sc.ai,
        &[Pick {
            id: "acc-deleted".into(),
            week: false,
            keys: None,
        }],
        NOW,
    );
    assert!(gone.is_empty());
}

#[test]
fn plus_button_actions() {
    assert_eq!(
        plus_button(false),
        (
            Action::OpenSheet(Sheet::Picker),
            "Choose which AI usage to show here"
        )
    );
    assert_eq!(
        plus_button(true),
        (Action::CloseSheet, "Close without saving")
    );
    // Through the reducer: + opens a draft copy, ✕ drops it unsaved.
    let mut s = fx("compact");
    s.reduce_action(&plus_button(false).0, NOW);
    assert_eq!(s.sheet, Sheet::Picker);
    assert_eq!(s.picks_draft.as_ref(), Some(&s.picks));
    s.reduce_action(&plus_button(s.sheet == Sheet::Picker).0, NOW);
    assert_eq!(s.sheet, Sheet::None);
    assert_eq!(s.picks_draft, None);
}

#[test]
fn tone_mapping() {
    let t = Theme::NET_WATCH;
    assert_eq!(tone_rgba(&t, Tone::Good), t.good);
    assert_eq!(tone_rgba(&t, Tone::Faint), t.faint);
    assert_eq!(tone_rgba(&t, Tone::Bad), t.bad);
    assert_eq!(tone_rgba(&t, Tone::Warn), t.warn);
}
