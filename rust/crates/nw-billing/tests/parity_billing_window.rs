//! Parity: billing_regression.mjs rows (partition, allowlist, parse edge rows).
use nw_billing::parse::{BillingInput, parse_billing};
use nw_billing::providers::{allowed_url, partition_for};
use serde_json::{Value, json};

const NOW: f64 = 1_794_830_400_000.0;

fn parse(provider: &str, p: Value) -> Value {
    parse_billing(&BillingInput {
        provider,
        account_id: "a",
        payload: Some(&p),
        identity: Some("p@example.test"),
        expected_identity: Some("p@example.test"),
        observed_at: NOW,
        now: NOW,
    })
}

#[test]
fn partition_is_stable_and_distinct() {
    assert_eq!(partition_for("claude", "a"), partition_for("claude", "a"));
    assert_ne!(partition_for("claude", "a"), partition_for("claude", "b"));
    assert_ne!(partition_for("claude", "a"), partition_for("cursor", "a"));
}

#[test]
fn allowlist_accepts_provider_hosts_and_rejects_others() {
    assert!(allowed_url("claude", "https://claude.ai/settings/billing"));
    assert!(allowed_url("claude", "https://accounts.google.com/signin"));
    assert!(!allowed_url("claude", "https://evil.test/"));
    assert!(!allowed_url("claude", "http://claude.ai/"));
}

#[test]
fn quota_reset_date_is_never_a_billing_date() {
    assert_eq!(
        parse("claude", json!({"quota_reset_date": "2026-12-16"}))["status"],
        "unknown"
    );
}

#[test]
fn impossible_date_is_unknown() {
    assert_eq!(
        parse("claude", json!({"next_charge_at": "2026-02-30T00:00:00Z"}))["status"],
        "unknown"
    );
}

#[test]
fn cursor_instant_is_period_end_and_date_only_is_unknown() {
    let r = parse(
        "cursor",
        json!({"planInfo": {"billingCycleEnd": "2026-12-16T12:00:00Z"}}),
    );
    assert_eq!(r["event"], "period_end");
    assert_eq!(
        parse("cursor", json!({"billingCycleEnd": "2026-12-16"}))["status"],
        "unknown"
    );
}
