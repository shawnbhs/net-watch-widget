//! Parity: tab IP wrapping, usage windows, day-precision countdown (public API).
use nw_uilogic::countdown::{Kind, Local, sub_countdown};
use nw_uilogic::tabip::tab_ip_parts;
use nw_uilogic::usage::usage_windows;
use serde_json::json;

#[test]
fn tab_ip_long_v6_is_ellipsised() {
    let t = tab_ip_parts(Some("2a02:4540:a1:3790:cd15:7f7b:26be:bcd7"));
    assert_eq!(t.parts, ["2a02", "4540", "…", "bcd7"]);
    assert_eq!(t.sep, ":");
}

#[test]
fn tab_ip_v4_mapped_is_dotted() {
    let t = tab_ip_parts(Some("::ffff:10.0.0.1"));
    assert_eq!((t.parts.join("."), t.sep), ("10.0.0.1".to_string(), "."));
}

#[test]
fn usage_windows_order_and_labels() {
    let u = json!({"week_pct": 32, "session_pct": 1, "model_pct": 5, "model_name": "Opus"});
    let w = usage_windows(Some(&u), 0.0);
    let labels: Vec<_> = w.iter().map(|w| w.label.as_str()).collect();
    assert_eq!(labels, ["5h", "week", "Opus"]);
}

#[test]
fn day_precision_renewal_text() {
    let s = json!({"status":"unknown","day":{"date":"2026-12-16","event":"renews"},"checked_at":1_794_830_400});
    let v = sub_countdown(Some(&s), 1_794_830_400_000.0, Local::UTC);
    assert_eq!(v.kind, Kind::Day);
    assert_eq!(v.text, "Renews on 2026-12-16 (day precision)");
}

#[test]
fn impossible_day_is_unknown() {
    let s = json!({"status":"unknown","day":{"date":"2026-02-30","event":"renews"}});
    assert_eq!(sub_countdown(Some(&s), 0.0, Local::UTC).kind, Kind::Unknown);
}
