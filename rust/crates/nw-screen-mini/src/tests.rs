//! Pure-helper tests (FAKE fixtures only).

use super::*;
use nw_ui_state::fixtures;
use serde_json::json;

const NOW: f64 = 1_800_000_000_000.0;

fn fx(name: &str) -> UiState {
    fixtures::by_name(name, NOW).expect("fixture")
}

#[test]
fn direction_and_padding_per_edge() {
    for (e, col, pad) in [
        (Edge::Top, false, (20.0, 10.0, 10.0, 10.0)),
        (Edge::Bottom, false, (10.0, 10.0, 20.0, 10.0)),
        (Edge::Left, true, (10.0, 10.0, 10.0, 20.0)),
        (Edge::Right, true, (10.0, 20.0, 10.0, 10.0)),
    ] {
        assert_eq!(is_column(e), col, "{e:?}");
        assert_eq!(tab_pad(e), pad, "{e:?}");
    }
}

#[test]
fn rings_start_with_cpu_ram_gpu_then_picks() {
    let s = fx("mini_top");
    let r = ring_specs(&s, NOW);
    let ids: Vec<&str> = r.iter().map(|x| x.id.as_str()).collect();
    assert_eq!(&ids[..3], ["tab-cpu", "tab-ram", "tab-gpu"]);
    assert!(r[0].color.is_none() && !r[0].thin);
    assert!(r.len() > 3, "fixture has picks");
    for x in &r[3..] {
        assert!(x.id.starts_with("tab-ai-"), "{}", x.id);
        assert!(x.color.is_some(), "provider accent on {}", x.id);
    }
}

#[test]
fn booting_has_only_system_rings_or_empty_picks() {
    let r = ring_specs(&fx("booting_empty"), NOW);
    assert!(r.len() >= 3);
}

#[test]
fn ip_label_live_and_dead() {
    let (live, lines, sep) = ip_lines(Some("203.0.113.47"));
    assert!(live);
    assert_eq!(lines.join(sep), "203.0.113.47");
    let (live, lines, _) = ip_lines(None);
    assert!(!live);
    assert_eq!(lines, vec!["\u{2026}".to_string()]);
    let (_, lines, _) = ip_lines(Some("2001:db8:85a3::8a2e:370:7334"));
    assert!(lines.len() > 1, "ipv6 splits for the column");
}

#[test]
fn ip_tooltip_and_copy_flash() {
    assert_eq!(
        ip_tip(Some("203.0.113.47"), false),
        "203.0.113.47 \u{b7} click to copy"
    );
    assert_eq!(ip_tip(Some("203.0.113.47"), true), "Copied");
    assert_eq!(ip_tip(None, false), "Exit address");
    let mut s = fx("mini_top");
    s.copy_flash_until_ms = NOW + 500.0;
    assert!(copied(&s, NOW));
    assert!(!copied(&s, NOW + 500.0));
}

#[test]
fn click_routing() {
    assert_eq!(
        tab_click_action(Some("203.0.113.47"), true),
        Action::CopyTabIp("203.0.113.47".into())
    );
    assert_eq!(
        tab_click_action(Some("203.0.113.47"), false),
        Action::SwapMode
    );
    assert_eq!(tab_click_action(None, true), Action::SwapMode);
    assert_eq!(drag_action(false), Some(Action::StartDrag));
    assert_eq!(drag_action(true), None);
    assert_eq!(plus_action(false).0, Action::OpenSheet(Sheet::Picker));
    assert_eq!(plus_action(true).0, Action::CloseSheet);
}

#[test]
fn vpn_chip_states() {
    assert_eq!(vpn_chip(&json!({})).0, Vpn::Unknown);
    assert_eq!(vpn_chip(&json!({"vpn": null})).0, Vpn::Unknown);
    assert_eq!(vpn_chip(&json!({"vpn": true})).1, "VPN");
    assert_eq!(vpn_chip(&json!({"vpn": false})).1, "DIRECT");
}

#[test]
fn ping_before_and_after_first_reading() {
    let (t, _) = ping(&json!(null));
    assert_eq!(t, "\u{2026}");
    let (t, _) = ping(&fx("mini_top").sc.net);
    assert!(!t.is_empty());
}
