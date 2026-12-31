use serde_json::{Value, json};

use super::*;
use crate::fixtures;

fn of(name: &str) -> View {
    view(&fixtures::by_name(name).expect("fixture")).expect("usable")
}

#[test]
fn hostile_json_never_panics() {
    for msg in [
        Value::Null,
        json!(1),
        json!("dns"),
        json!([]),
        json!({}),
        json!({"current": null}),
        json!({"current": 5}),
    ] {
        assert_eq!(view(&msg), None, "{msg}");
    }
    let v = view(&json!({
        "current": {"id": 1, "servers": "x", "auto": "yes"}, "previous": 3,
        "resolvers": [null, 4, {}, {"id": "a", "ms": "fast", "loss": -1}],
        "busy": 9, "notice": {"kind": 1}, "site": {"rows": 1}, "diagnosis": [],
        "rules": {"a": 1}, "network": 0, "suggest": "shecan", "caps": [], "vpn": "on"
    }))
    .expect("current is an object");
    assert_eq!(v.current_name, "Unknown DNS");
    assert_eq!(v.resolvers.len(), 1);
    assert_eq!(v.resolvers[0].speed(), "Not tested");
    assert!(v.busy.is_none() && v.site.is_none() && v.diagnosis.is_none() && !v.vpn);
}

#[test]
fn previous_and_automatic_say_why_they_are_off() {
    let v = of("automatic");
    assert_eq!(v.auto_blocked(), Some("DNS is already automatic"));
    assert_eq!(v.previous_blocked(), Some("No earlier DNS saved yet"));
    let v = of("active_speeds");
    assert_eq!((v.auto_blocked(), v.previous_blocked()), (None, None));
    let v = of("busy_apply");
    assert_eq!(v.auto_blocked(), Some("Changing DNS\u{2026}"));
    assert_eq!(v.previous_blocked(), Some("Changing DNS\u{2026}"));
}

#[test]
fn speed_wording() {
    let s: Vec<String> = of("active_speeds")
        .resolvers
        .iter()
        .map(Resolver::speed)
        .collect();
    assert_eq!(s[0], "24 ms");
    assert_eq!(s[1], "61 ms, 20% lost");
    assert_eq!(s[6], "No answer");
}

#[test]
fn site_check_has_one_plain_row_per_resolver() {
    let site = of("site_partial").site.expect("site");
    assert_eq!(site.rows.len(), 11);
    assert_eq!(site.progress, "3 of 11 checked");
    assert_eq!(site.rows[0].1, "Opens (HTTP 200)");
    assert_eq!(site.rows[5].1, "Likely blocked for Iran (HTTP 403)");
    assert_eq!(site.rows[6].1, "Likely filtered");
    assert_eq!(site.rows[1].1, "Checking\u{2026}");
}

#[test]
fn every_fixture_reads() {
    for name in fixtures::NAMES {
        let msg = fixtures::by_name(name).expect("fixture");
        assert_eq!(view(&msg).is_none(), name == "waiting", "{name}");
    }
    assert_eq!(
        of("filtered").diagnosis.expect("d").title,
        "github.com: Likely filtered"
    );
    assert!(of("blocked_vpn").vpn);
    assert!(of("unsupported").caps_note.is_some());
}

#[test]
fn typed_values_are_checked() {
    assert_eq!(
        host(" HTTPS://Console.Anthropic.com/login?x=1 ").as_deref(),
        Some("console.anthropic.com")
    );
    for bad in [
        "",
        "localhost",
        "a b.com",
        "-a.com",
        "a..com",
        "a.com:80",
        "سایت.ir",
    ] {
        assert_eq!(host(bad), None, "{bad}");
    }
    assert_eq!(
        server_list("1.1.1.1, 2001:db8::1").map(|v| v.len()),
        Some(2)
    );
    for bad in ["", "1.1.1", "1.1.1.1 2.2.2.2 3.3.3.3", "1.1.1.1;calc"] {
        assert_eq!(server_list(bad), None, "{bad}");
    }
}

#[test]
fn keys_type_paste_and_pass_escape_through() {
    let none = || None;
    assert_eq!(
        edit("a", "b", Some("b"), false, none),
        Key::Set("ab".into())
    );
    assert_eq!(
        edit("ab", "backspace", None, false, none),
        Key::Set("a".into())
    );
    assert_eq!(edit("a", "enter", None, false, none), Key::Enter);
    assert_eq!(edit("a", "escape", None, false, none), Key::Pass);
    assert_eq!(edit("a", "c", Some("c"), true, none), Key::Pass);
    assert_eq!(
        edit("", "v", None, true, || Some(" x.com\n".into())),
        Key::Set("x.com".into())
    );
    let Key::Set(s) = edit("", "v", None, true, || Some("a".repeat(999))) else {
        panic!("paste sets")
    };
    assert_eq!(s.len(), MAX_HOST);
}
