//! Wave 6 W18 GEO-E2E: Iranian egress stops every vendor request at once;
//! back to OK resumes polling, honouring per-key holds. Fakes only.

use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::time::{Duration, Instant};

use nw_providers::HttpReply;
use serde_json::json;

use crate::core::AI_REFRESH_LEAD;
use crate::tests::{H, T0, TraceRef, claude_cred, claude_usage, codex_cred, open_egress};

fn setup_three(h: &H) -> (String, String) {
    let c = h.add("claude", "c", claude_cred(T0 + 7200.0, "SECRET-R1"), None);
    let x = h.add(
        "codex",
        "x",
        codex_cred("acct-1", T0 + 7200.0, "SECRET-R2"),
        None,
    );
    h.add("glm", "g", json!({}), None);
    h.http
        .route(nw_providers::CLAUDE_USAGE, vec![claude_usage(1, 2)]);
    h.http.route(
        nw_providers::CODEX_USAGE,
        vec![HttpReply::json(200, json!({"plan_type": "plus"}))],
    );
    (c, x)
}

#[test]
fn a_ir_flip_mid_round_stops_all_further_requests() {
    let h = H::new();
    setup_three(&h);
    open_egress(&h);
    let geo = h.ai.shared.geo.clone();
    let armed = Arc::new(AtomicBool::new(true));
    let a2 = armed.clone();
    *h.http.on_call.lock() = Some(Arc::new(move |_| {
        if a2.swap(false, Ordering::SeqCst) {
            geo.set_egress("2.57.3.1", "IR");
        }
    }));
    let (_rows, _) = h.core.poll_accounts_due(false, AI_REFRESH_LEAD);
    assert_eq!(h.http.count(""), 1, "only the call that saw the flip");
    // every later entry point stays silent
    let _ = h.core.poll_accounts_due(true, AI_REFRESH_LEAD);
    let _ = h.core.poll_legacy(true);
    let _ = h.ai.tick(0.0, true);
    assert_eq!(h.http.count(""), 1);
}

#[test]
fn b_keepalive_vault_and_token_refresh_silent_while_ir() {
    let h = H::new();
    // expired creds: a keepalive would refresh them if egress were open.
    h.add("claude", "c", claude_cred(T0 - 60.0, "SECRET-R1"), None);
    h.add(
        "codex",
        "x",
        codex_cred("acct-1", T0 - 60.0, "SECRET-R2"),
        None,
    );
    h.ai.shared.geo.set_egress("2.57.3.1", "IR");
    h.core.keepalive_once(Some("2.57.3.1"), Some("IR"));
    let _ = h.core.vault_keepalive(AI_REFRESH_LEAD);
    let _ = h.core.claude_token(AI_REFRESH_LEAD);
    let _ = h.core.codex_token(AI_REFRESH_LEAD);
    let _ = h.ai.tick(0.0, true);
    assert_eq!(h.http.count(""), 0);
}

#[test]
fn c_back_to_ok_wakes_once_and_honours_holds() {
    let h = H::new();
    let (c, _x) = setup_three(&h);
    // claude is inside a Retry-After window; codex is due.
    h.core.policy.record_rate_limited(
        &h.key("claude", &c),
        "claude",
        Some(nw_policy::RetryAfter::Text("600")),
        Some(T0),
    );
    h.ai.shared.geo.set_egress("2.57.3.1", "IR");
    let (_, requested) = h.core.poll_accounts_due(false, AI_REFRESH_LEAD);
    assert!(!requested);
    assert_eq!(h.http.count(""), 0);

    let g = h.ai.shared.geo.clone();
    let t = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(100));
        g.set_egress("8.8.8.8", "DE");
        let _ = g.verdict(Some("8.8.8.8"), Some("DE"), true);
    });
    assert!(!h.ai.wait_ai(30.0), "one non-manual wake");
    t.join().expect("join");
    // still open: no second wake, the wait runs out instead.
    let s = Instant::now();
    assert!(!h.ai.wait_ai(0.4));
    assert!(s.elapsed() >= Duration::from_millis(300), "no repeat wake");

    let (_, requested) = h.core.poll_accounts_due(false, AI_REFRESH_LEAD);
    assert!(requested);
    assert_eq!(
        h.http.count(nw_providers::CLAUDE_USAGE),
        0,
        "held key not polled"
    );
    assert!(
        h.http.count(nw_providers::CODEX_USAGE) >= 1,
        "due key polled"
    );
}

#[test]
fn d_trace_watch_ir_blocks_ai_before_next_request() {
    let h = H::new();
    setup_three(&h);
    open_egress(&h);
    assert!(h.core.egress_open());
    *h.trace.default.lock() = Some("IR".into());
    let stop = Arc::new(AtomicBool::new(false));
    let s2 = stop.clone();
    let seen = Arc::new(parking_lot::Mutex::new(Vec::<String>::new()));
    let seen2 = seen.clone();
    let handle = nw_geo::spawn_trace_watch(
        h.ai.shared.geo.clone(),
        Box::new(TraceRef(h.trace.clone())),
        Arc::new(move || s2.load(Ordering::SeqCst)),
        Arc::new(move |cc| seen2.lock().push(cc.to_string())),
    )
    .expect("spawn");
    let start = Instant::now();
    while !h.core.egress_closed() && start.elapsed() < Duration::from_secs(5) {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(h.core.egress_closed(), "trace IR closed egress");
    let _ = h.core.poll_accounts_due(true, AI_REFRESH_LEAD);
    let _ = h.core.poll_legacy(true);
    assert_eq!(h.http.count(""), 0);
    stop.store(true, Ordering::SeqCst);
    handle.join().expect("join");
    assert_eq!(seen.lock().first().map(String::as_str), Some("IR"));
}
