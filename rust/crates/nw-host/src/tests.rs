//! Host tests: fake mode or fake handlers only, no network.

use super::*;
use std::collections::HashMap;
use std::time::Instant;

fn cfg(dir: &std::path::Path) -> nw_core::Config {
    let d = dir.to_string_lossy().to_string();
    let env: HashMap<String, String> = [
        ("APPDATA", d.clone()),
        ("HOME", d.clone()),
        ("USERPROFILE", d),
    ]
    .into_iter()
    .map(|(k, v)| (k.to_string(), v))
    .collect();
    nw_core::Config::from_maps(HashMap::new(), env)
}

fn fake_host(dir: &std::path::Path) -> Host {
    start(HostOptions {
        cfg: cfg(dir),
        fake: true,
    })
}

/// Collect UI messages until `pred` matches one (or the deadline passes).
fn until(h: &Host, secs: f64, pred: impl Fn(&Value) -> bool) -> (Vec<Value>, bool) {
    let end = Instant::now() + Duration::from_secs_f64(secs);
    let mut got = Vec::new();
    while Instant::now() < end {
        if let Some(m) = h.ui.recv_timeout(Duration::from_millis(50)) {
            let hit = pred(&m);
            got.push(m);
            if hit {
                return (got, true);
            }
        }
    }
    (got, false)
}

fn t(m: &Value) -> &str {
    m.get("t").and_then(Value::as_str).unwrap_or("")
}

fn kinds(v: &[Value]) -> Vec<&str> {
    v.iter().map(t).collect()
}

#[test]
fn start_order_hello_cached_ai_then_ready() {
    let d = tempfile::tempdir().unwrap();
    let h = fake_host(d.path());
    let (got, ok) = until(&h, 10.0, |m| t(m) == "ready");
    assert!(ok, "{:?}", kinds(&got));
    let k = kinds(&got);
    assert_eq!(k[0], "hello");
    assert_eq!(got[0]["refresh"], 3);
    assert_eq!(got[0]["pid"], std::process::id());
    assert!(k.contains(&"ai"), "cached ai before ready: {k:?}");
    h.shutdown();
}

#[test]
fn fake_engine_state_reduces_to_ready_with_net() {
    let d = tempfile::tempdir().unwrap();
    let h = fake_host(d.path());
    // `ready` and `hw` race on slow runners (macOS CI): wait for both.
    let seen = std::cell::Cell::new((false, false));
    let (got, ok) = until(&h, 10.0, |m| {
        let (r, w) = seen.get();
        seen.set((r || t(m) == "ready", w || t(m) == "hw"));
        seen.get() == (true, true)
    });
    assert!(ok, "{:?}", kinds(&got));
    let mut st = nw_ui_state::UiState::default();
    for m in &got {
        st.apply(m, 0.0);
    }
    assert!(st.sc.ready);
    assert!(IPS_OK.contains(&st.net_str("ip").unwrap_or("")));
    h.shutdown();
}
const IPS_OK: [&str; 2] = ["203.0.113.47", "203.0.113.88"];

#[test]
fn fake_answers_commands() {
    let d = tempfile::tempdir().unwrap();
    let h = fake_host(d.path());
    until(&h, 10.0, |m| t(m) == "hw");
    h.ui.send(json!({"cmd": "checks"}));
    let (got, ok) = until(&h, 10.0, |m| t(m) == "checks" && m["loading"] != true);
    assert!(ok, "{:?}", kinds(&got));
    assert!(got.iter().any(|m| t(m) == "checks" && m["loading"] == true));
    h.ui.send(json!({"cmd": "net_toggle"}));
    let (got, ok) = until(&h, 10.0, |m| t(m) == "netstate" && m["busy"] == false);
    assert!(ok && got.iter().any(|m| t(m) == "netstate" && m["busy"] == true));
    h.ui.send(json!({"cmd": "ai_account_remove", "id": "acc-claude-1"}));
    let (got, ok) = until(&h, 10.0, |m| t(m) == "ai_accounts");
    let last = got.last().unwrap();
    assert!(ok && last["note"] == "removed");
    assert!(!last["accounts"].to_string().contains("acc-claude-1"));
    h.ui.send(json!({"cmd": "refresh"}));
    assert!(until(&h, 10.0, |m| t(m) == "net").1);
    h.shutdown();
}

#[test]
fn gate_refusal_is_ai_error_and_not_forwarded_verbs_dropped() {
    let d = tempfile::tempdir().unwrap();
    let h = fake_host(d.path());
    until(&h, 10.0, |m| t(m) == "hw");
    h.ui.send(json!({"cmd": "ai_account_rename", "id": 5}));
    let (got, ok) = until(&h, 10.0, |m| t(m) == "ai_error");
    assert!(ok, "{:?}", kinds(&got));
    let e = got.last().unwrap();
    assert_eq!(e["cmd"], "ai_account_rename");
    assert_eq!(e["error"], "invalid arguments");
    // Electron never forwards these: no reply, no `unknown command` error.
    for v in ["ai_cred_scan", "open_log", "style_pane", "bogus"] {
        h.ui.send(json!({"cmd": v}));
    }
    let (got, _) = until(&h, 0.5, |m| t(m) == "error");
    assert!(!got.iter().any(|m| t(m) == "error"), "{:?}", kinds(&got));
    h.shutdown();
}

#[test]
fn quit_sets_quit_and_stops() {
    let d = tempfile::tempdir().unwrap();
    let h = fake_host(d.path());
    h.ui.send(json!({"cmd": "quit"}));
    let end = Instant::now() + Duration::from_secs(2);
    while !h.quit_requested() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(20));
    }
    assert!(h.quit_requested());
    assert!(h.shared.stop.is_set());
    let t0 = Instant::now();
    h.shutdown();
    assert!(t0.elapsed() < SHUTDOWN_WAIT + Duration::from_millis(500));
}

#[test]
fn shutdown_is_bounded() {
    let d = tempfile::tempdir().unwrap();
    let h = fake_host(d.path());
    // A thread that never ends: shutdown must still return.
    let mut h = h;
    h.threads.push(std::thread::spawn(|| {
        std::thread::sleep(Duration::from_secs(30))
    }));
    let t0 = Instant::now();
    h.shutdown();
    let e = t0.elapsed();
    assert!(
        e >= SHUTDOWN_WAIT && e < SHUTDOWN_WAIT + Duration::from_millis(500),
        "{e:?}"
    );
}

// ---- router/handle with fake handlers ------------------------------------

struct Rec {
    name: &'static str,
    takes: &'static [&'static str],
    seen: Arc<parking_lot::Mutex<Vec<String>>>,
}
impl CmdHandler for Rec {
    fn handle(&self, c: &Value) -> bool {
        let v = c["cmd"].as_str().unwrap_or("").to_string();
        self.seen.lock().push(format!("{}:{v}", self.name));
        self.takes.contains(&v.as_str())
    }
}

fn ctx(
    takes: [&'static [&'static str]; 3],
) -> (Ctx, UiSide, UiSide, Arc<parking_lot::Mutex<Vec<String>>>) {
    let (inner, inner_ui) = nw_bus::pair(None);
    let (out, ui) = nw_bus::pair(None);
    let seen = Arc::new(parking_lot::Mutex::new(Vec::new()));
    let handlers = ["net", "ai", "billing"]
        .into_iter()
        .zip(takes)
        .map(|(name, takes)| {
            Arc::new(Rec {
                name,
                takes,
                seen: seen.clone(),
            }) as Arc<dyn CmdHandler>
        })
        .collect();
    let c = Ctx {
        handlers,
        inner,
        out,
        shared: nw_engine_net::real_shared(),
        quit: Arc::new(AtomicBool::new(false)),
    };
    (c, inner_ui, ui, seen)
}

#[test]
fn handle_offers_in_order_net_ai_billing() {
    let (c, inner_ui, _ui, seen) = ctx([&["refresh"], &["ai_refresh"], &["billing_open"]]);
    handle(&json!({"cmd": "ai_refresh"}), &c);
    assert_eq!(*seen.lock(), ["net:ai_refresh", "ai:ai_refresh"]);
    seen.lock().clear();
    route(&json!({"cmd": "billing_open", "id": "claude"}), &c);
    assert_eq!(
        *seen.lock(),
        [
            "net:billing_open",
            "ai:billing_open",
            "billing:billing_open"
        ]
    );
    assert!(inner_ui.drain().is_empty());
}

#[test]
fn handle_unknown_and_non_object_errors() {
    let (c, inner_ui, _ui, _) = ctx([&[], &[], &[]]);
    handle(&json!({"cmd": "frob"}), &c);
    handle(&json!({"x": 1}), &c);
    handle(&json!([1, 2]), &c);
    handle(&json!({"cmd": 7}), &c);
    let got = inner_ui.drain();
    let errs: Vec<(&str, &str)> = got
        .iter()
        .map(|m| (m["where"].as_str().unwrap(), m["err"].as_str().unwrap()))
        .collect();
    assert_eq!(
        errs,
        [
            ("stdin", "unknown command: frob"),
            ("stdin", "unknown command: (missing)"),
            ("stdin", "command must be a JSON object"),
            ("stdin", "cmd must be a string"),
        ]
    );
    handle(&json!({"cmd": "quit"}), &c);
    assert!(c.quit.load(Ordering::Relaxed) && c.shared.stop.is_set());
}

#[test]
fn route_open_goes_to_handlers_only_when_valid() {
    let (c, _inner_ui, ui, seen) = ctx([&["open"], &[], &[]]);
    route(&json!({"cmd": "open", "url": "https://evil.example/x"}), &c);
    assert!(seen.lock().is_empty());
    route(
        &json!({"cmd": "open", "url": "https://bgp.he.net/AS13335"}),
        &c,
    );
    assert_eq!(*seen.lock(), ["net:open"]);
    route(&json!({"cmd": "ai_login", "provider": 3}), &c);
    let m = ui.drain();
    assert_eq!(m.len(), 1);
    assert_eq!(m[0]["t"], "ai_error");
}

#[test]
fn forward_mirrors_errors_to_day_log_and_observes() {
    let d = tempfile::tempdir().unwrap();
    let mut log = DayLog::open_default(&cfg(d.path()));
    let (out, ui) = nw_bus::pair(None);
    let seen = std::cell::RefCell::new(Vec::new());
    let observe = |m: &Value| seen.borrow_mut().push(t(m).to_string());
    let err = json!({"t": "error", "where": "net", "err": "boom\nline2"});
    forward(err.clone(), &observe, &mut log, &out);
    forward(
        json!({"t": "net", "ip": "203.0.113.47"}),
        &observe,
        &mut log,
        &out,
    );
    assert_eq!(*seen.borrow(), ["error", "net"]);
    assert_eq!(ui.drain()[0], err, "UI gets the message unchanged");
    let text = std::fs::read_to_string(log.file()).unwrap();
    assert!(text.contains("[sidecar] error net: boom line2"), "{text}");
    // Only the error is logged, as one line (the day log may add its header).
    assert_eq!(text.lines().filter(|l| l.contains("[sidecar]")).count(), 1);
    assert!(
        log.file()
            .starts_with(nw_core::app_data_dir(&cfg(d.path())).join("logs"))
    );
}
