use super::*;
use nw_bus::{CmdHandler, UiSide};
use nw_hw::{HwHist, HwMsg, TzMsg};
use nw_lookup::IpInfo;
use parking_lot::Mutex;
use serde_json::json;
use std::collections::VecDeque;
use std::sync::atomic::AtomicUsize;

struct FakeGeo;
impl GeoTables for FakeGeo {
    fn flag(&self, cc: &str) -> String {
        format!("F:{cc}")
    }
    fn clabel(&self, cc: &str, _ip: &str) -> (String, String, String) {
        let cc = if cc.is_empty() { "?" } else { cc };
        (format!("F:{cc}"), format!("N:{cc}"), cc.to_string())
    }
}

#[derive(Default)]
struct Fake {
    lookups: Mutex<VecDeque<Result<Lookups, String>>>,
    logs: Mutex<Vec<(String, String)>>,
    toasts: Mutex<Vec<(String, String)>>,
    checks_args: Mutex<Vec<(String, String, u32)>>,
    copied: Mutex<Vec<String>>,
    opened: Mutex<Vec<String>>,
    log_opened: AtomicUsize,
    rounded: Mutex<Vec<isize>>,
    round_ok: Mutex<bool>,
    toggle_busy: Mutex<bool>,
    fg_seen: Mutex<Vec<isize>>,
    fg_on: Mutex<bool>,
    wake: Mutex<Option<Arc<dyn Fn() + Send + Sync>>>,
}

fn lk(ip: &str, ip2: &str) -> Lookups {
    Lookups {
        ip: IpInfo {
            ip: ip.into(),
            cc: "DE".into(),
            isp: "Example ISP".into(),
        },
        ip2: ip2.into(),
        p1: ("12ms".into(), 0),
        p2: ("15ms".into(), 0),
        local: "192.0.2.10".into(),
        gw: "192.0.2.1".into(),
    }
}

impl Effects for Fake {
    fn now(&self) -> OffsetDateTime {
        OffsetDateTime::from_unix_timestamp(1_800_000_000).unwrap()
    }
    fn geo(&self) -> &dyn GeoTables {
        &FakeGeo
    }
    fn gather(&self, _h1: &str, _h2: &str) -> Result<Lookups, String> {
        self.lookups
            .lock()
            .pop_front()
            .unwrap_or_else(|| Ok(lk("192.0.2.1", "192.0.2.1")))
    }
    fn checks(&self, ip: &str, p1: &str, loss1: u32) -> ChecksMsg {
        self.checks_args.lock().push((ip.into(), p1.into(), loss1));
        ChecksMsg::Done {
            asn: "AS64496".into(),
            isp: "Example ISP".into(),
            proxy: false,
            hosting: false,
            host: "host.example.com".into(),
            dns: vec!["198.51.100.53 (private)".into()],
            dns_leak: false,
            score: 100,
        }
    }
    fn log_ip_change(&self, old: &str, new: &str) {
        self.logs.lock().push((old.into(), new.into()));
    }
    fn toast(&self, title: &str, msg: &str) {
        self.toasts.lock().push((title.into(), msg.into()));
    }
    fn hw_sample(&self) -> Result<HwMsg, String> {
        Ok(HwMsg {
            cpu: 1.0,
            ram: 2.0,
            gpu: None,
            gpu_raw: "N/A".into(),
            hist: HwHist {
                cpu: vec![1.0],
                ram: vec![2.0],
                gpu: vec![0.0],
            },
        })
    }
    fn tz(&self) -> TzMsg {
        TzMsg {
            tz: "Iran Standard Time".into(),
            suspect: true,
            tz_code: "IR".into(),
        }
    }
    fn net_adopt(&self) -> SwState {
        SwState {
            up: true,
            busy: false,
        }
    }
    fn net_toggle(&self, emit: &mut dyn FnMut(SwState)) -> Option<Outcome> {
        if *self.toggle_busy.lock() {
            return None;
        }
        emit(SwState {
            up: true,
            busy: true,
        });
        emit(SwState {
            up: false,
            busy: false,
        });
        Some(Outcome {
            ok: true,
            msg: "cut",
        })
    }
    fn fg_supported(&self) -> bool {
        *self.fg_on.lock()
    }
    fn fg_poll(&self, widget: isize, _at: Instant) -> Option<nw_winshell::FgReport> {
        let mut seen = self.fg_seen.lock();
        seen.push(widget);
        (seen.len() == 1).then(|| nw_winshell::FgReport {
            full: true,
            hwnd: 42,
            cls: "Example".into(),
            why: "rect".into(),
            transient: false,
        })
    }
    fn copy_text(&self, text: &str) -> bool {
        self.copied.lock().push(text.into());
        true
    }
    fn open_url(&self, url: &str) -> bool {
        self.opened.lock().push(url.into());
        true
    }
    fn open_log(&self) -> bool {
        self.log_opened.fetch_add(1, Ordering::SeqCst);
        true
    }
    fn round_corners(&self, hwnd: isize) -> bool {
        self.rounded.lock().push(hwnd);
        *self.round_ok.lock()
    }
    fn ping_fast(&self, host: &str) -> Option<u32> {
        (host == "192.0.2.100").then_some(7)
    }
    fn local_ip(&self) -> String {
        "192.0.2.10".into()
    }
    fn gateway(&self) -> String {
        "192.0.2.1".into()
    }
    fn start_watchers(&self, wake: Arc<dyn Fn() + Send + Sync>) -> Box<dyn std::any::Any + Send> {
        *self.wake.lock() = Some(wake);
        Box::new(())
    }
}

struct NoTrace;
impl nw_geo::TraceFetch for NoTrace {
    fn fetch(&self, _url: &str, _timeout_s: u64) -> Option<String> {
        None
    }
}

fn rig() -> (Arc<Inner>, Arc<Fake>, UiSide) {
    let fake = Arc::new(Fake::default());
    let (eng, ui) = nw_bus::pair(None);
    let shared = Shared::new(Arc::new(nw_geo::GeoGate::new(
        Box::new(NoTrace),
        Box::new(nw_core::SystemClock),
    )));
    let inner = Arc::new(Inner {
        shared,
        bus: eng,
        fx: fake.clone(),
        host1: "192.0.2.100".into(),
        host2: "198.51.100.100".into(),
    });
    (inner, fake, ui)
}

fn recv(ui: &UiSide) -> Value {
    ui.recv_timeout(Duration::from_secs(5)).expect("message")
}

fn kinds(ui: &UiSide) -> Vec<String> {
    ui.drain()
        .iter()
        .map(|m| m["t"].as_str().unwrap_or("").to_string())
        .collect()
}

fn wait_for<F: Fn() -> bool>(f: F) {
    for _ in 0..500 {
        if f() {
            return;
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    panic!("condition not reached");
}

#[test]
fn first_cycle_emits_net_tehran_and_runs_checks() {
    let (inner, fake, ui) = rig();
    let mut st = NetState::default();
    inner.cycle_once(&mut st).unwrap();
    let mut got = Vec::new();
    while got.len() < 4 {
        got.push(recv(&ui));
    }
    let ks: Vec<&str> = got.iter().map(|m| m["t"].as_str().unwrap()).collect();
    assert!(ks.contains(&"net") && ks.contains(&"tehran"));
    assert_eq!(ks.iter().filter(|k| **k == "checks").count(), 2);
    let net = got.iter().find(|m| m["t"] == "net").unwrap();
    assert_eq!(net["ip"], "192.0.2.1");
    assert_eq!(net["host1"], "192.0.2.100");
    assert_eq!(net["changed"], false);
    assert_eq!(net["vpn"], false);
    assert!(fake.toasts.lock().is_empty() && fake.logs.lock().is_empty());
    let s = inner.shared.snap();
    assert_eq!(s.ip.as_deref(), Some("192.0.2.1"));
    assert_eq!(s.checks_ip.as_deref(), Some("192.0.2.1"));
    assert_eq!((s.code.as_str(), s.p1.as_str(), s.loss1), ("DE", "12ms", 0));
    wait_for(|| !fake.checks_args.lock().is_empty());
    assert_eq!(
        fake.checks_args.lock()[0],
        ("192.0.2.1".to_string(), "12ms".to_string(), 0)
    );
}

#[test]
fn ip_change_logs_toasts_and_emits_hist() {
    let (inner, fake, ui) = rig();
    let mut st = NetState::default();
    inner.cycle_once(&mut st).unwrap();
    fake.lookups
        .lock()
        .push_back(Ok(lk("198.51.100.7", "203.0.113.9")));
    inner.cycle_once(&mut st).unwrap();
    assert_eq!(
        *fake.logs.lock(),
        vec![("192.0.2.1".to_string(), "198.51.100.7".to_string())]
    );
    assert_eq!(
        *fake.toasts.lock(),
        vec![(
            "IP Changed".to_string(),
            "192.0.2.1 -> 198.51.100.7".to_string()
        )]
    );
    wait_for(|| fake.checks_args.lock().len() == 2);
    let all = ui.drain();
    let hist = all.iter().find(|m| m["t"] == "hist").expect("hist");
    assert_eq!(hist["items"][0]["ip"], "198.51.100.7");
    let net = all.iter().rev().find(|m| m["t"] == "net").unwrap();
    assert_eq!(net["changed"], true);
    assert_eq!(net["vpn"], true);
    assert_eq!(inner.shared.snap().ip.as_deref(), Some("198.51.100.7"));
}

#[test]
fn failed_cycle_reports_error_where_net_and_keeps_looping() {
    let (inner, fake, ui) = rig();
    fake.lookups.lock().push_back(Err("boom".into()));
    let mut st = NetState::default();
    assert_eq!(inner.cycle_once(&mut st), Err("boom".to_string()));
    assert!(ui.drain().is_empty());

    // loop level: first cycle fails -> error where=net, then the next one works
    fake.lookups.lock().push_back(Err("boom".into()));
    let h = {
        let me = inner.clone();
        std::thread::spawn(move || me.net_loop())
    };
    let err = recv(&ui);
    assert_eq!(err, json!({"t": "error", "where": "net", "err": "boom"}));
    inner.shared.refresh_now.set(); // cut the 3 s wait short
    loop {
        if recv(&ui)["t"] == "net" {
            break;
        }
    }
    inner.shared.stop.set();
    h.join().unwrap();
}

#[test]
fn refresh_verb_sets_event_and_wakes_loop_wait() {
    let (inner, _f, _ui) = rig();
    assert!(inner.handle(&json!({"cmd": "refresh"})));
    assert!(inner.shared.refresh_now.is_set());
    let t = Instant::now();
    inner.wait_cycle();
    assert!(t.elapsed() < Duration::from_secs(1));
    assert!(!inner.shared.refresh_now.is_set(), "wait_cycle clears");
}

#[test]
fn checks_verb_without_ip_emits_failed() {
    let (inner, fake, ui) = rig();
    assert!(inner.handle(&json!({"cmd": "checks"})));
    assert_eq!(recv(&ui), json!({"t": "checks", "failed": true}));
    inner.shared.net.lock().ip = Some("Error".into());
    assert!(inner.handle(&json!({"cmd": "checks"})));
    assert_eq!(recv(&ui), json!({"t": "checks", "failed": true}));
    assert!(fake.checks_args.lock().is_empty());
}

#[test]
fn checks_verb_with_ip_emits_loading_then_done_with_latest_ping() {
    let (inner, fake, ui) = rig();
    {
        let mut n = inner.shared.net.lock();
        n.ip = Some("203.0.113.5".into());
        n.p1 = "30ms".into();
        n.loss1 = 50;
    }
    assert!(inner.handle(&json!({"cmd": "checks"})));
    assert_eq!(recv(&ui), json!({"t": "checks", "loading": true}));
    let done = recv(&ui);
    assert_eq!(done["asn"], "AS64496");
    assert_eq!(done["score"], 100);
    assert_eq!(
        fake.checks_args.lock()[0],
        ("203.0.113.5".to_string(), "30ms".to_string(), 50)
    );
}

#[test]
fn copy_open_open_log_verbs() {
    let (inner, fake, ui) = rig();
    assert!(inner.handle(&json!({"cmd": "copy", "text": "192.0.2.1"})));
    assert!(inner.handle(&json!({"cmd": "copy"})));
    assert_eq!(*fake.copied.lock(), vec!["192.0.2.1", ""]);

    assert!(inner.handle(&json!({"cmd": "open", "url": "https://bgpview.io/ip/192.0.2.1"})));
    assert!(inner.handle(&json!({"cmd": "open", "url": "https://example.com/x"})));
    assert!(inner.handle(&json!({"cmd": "open", "url": "file:///C:/Windows/notepad.exe"})));
    assert!(inner.handle(&json!({"cmd": "open", "url": "http://example.com/"})));
    assert!(inner.handle(&json!({"cmd": "open"})));
    assert_eq!(*fake.opened.lock(), vec!["https://bgpview.io/ip/192.0.2.1"]);

    assert!(inner.handle(&json!({"cmd": "open_log"})));
    assert_eq!(fake.log_opened.load(Ordering::SeqCst), 1);
    assert!(ui.drain().is_empty());
}

#[test]
fn style_pane_verb() {
    let (inner, fake, ui) = rig();
    *fake.round_ok.lock() = true;
    assert!(inner.handle(&json!({"cmd": "style_pane", "hwnd": 4660})));
    assert!(ui.drain().is_empty());
    *fake.round_ok.lock() = false;
    assert!(inner.handle(&json!({"cmd": "style_pane", "hwnd": "4660"})));
    assert_eq!(
        recv(&ui),
        json!({"t": "error", "where": "style_pane", "err": "rounded refused"})
    );
    // 0 / junk / missing: silently ignored, like the Python early returns
    for c in [
        json!({"cmd": "style_pane", "hwnd": 0}),
        json!({"cmd": "style_pane", "hwnd": "zz"}),
        json!({"cmd": "style_pane"}),
    ] {
        assert!(inner.handle(&c));
    }
    assert_eq!(*fake.rounded.lock(), vec![4660, 4660]);
    assert!(ui.drain().is_empty());
}

#[test]
fn fg_widget_verb_stores_handle() {
    let (inner, _f, _ui) = rig();
    assert!(inner.handle(&json!({"cmd": "fg_widget", "hwnd": 777})));
    assert_eq!(inner.shared.fg_widget.load(Ordering::SeqCst), 777);
    assert!(inner.handle(&json!({"cmd": "fg_widget", "hwnd": "nope"})));
    assert_eq!(inner.shared.fg_widget.load(Ordering::SeqCst), 0);
}

#[test]
fn unknown_verbs_are_passed_on() {
    let (inner, _f, ui) = rig();
    for c in [
        json!({"cmd": "ai_refresh"}),
        json!({"cmd": "quit"}),
        json!({"cmd": 5}),
        json!({"nocmd": 1}),
        json!("refresh"),
    ] {
        assert!(!inner.handle(&c), "{c}");
    }
    assert!(ui.drain().is_empty());
}

#[test]
fn net_toggle_verb_emits_busy_then_final_and_refreshes() {
    let (inner, _f, ui) = rig();
    assert!(inner.handle(&json!({"cmd": "net_toggle"})));
    assert_eq!(
        recv(&ui),
        json!({"t": "netstate", "up": true, "busy": true})
    );
    assert_eq!(
        recv(&ui),
        json!({"t": "netstate", "up": false, "busy": false})
    );
    wait_for(|| inner.shared.refresh_now.is_set());
    let s = inner.shared.snap();
    assert!(!s.net_up && !s.net_busy);
}

#[test]
fn net_toggle_while_busy_is_a_noop() {
    let (inner, fake, ui) = rig();
    *fake.toggle_busy.lock() = true;
    inner.net_toggle();
    assert!(ui.drain().is_empty());
    assert!(!inner.shared.refresh_now.is_set());
}

#[test]
fn spawned_engine_runs_every_loop_and_stops_cleanly() {
    let fake = Arc::new(Fake::default());
    *fake.fg_on.lock() = true;
    let (eng, ui) = nw_bus::pair(None);
    let shared = Shared::new(Arc::new(nw_geo::GeoGate::new(
        Box::new(NoTrace),
        Box::new(nw_core::SystemClock),
    )));
    let engine = start(
        fake.clone(),
        eng,
        shared.clone(),
        "192.0.2.100".into(),
        "198.51.100.100".into(),
    );
    assert!(CmdHandler::handle(
        &engine,
        &json!({"cmd": "fg_widget", "hwnd": 9})
    ));
    let mut seen = std::collections::BTreeSet::new();
    let t = Instant::now();
    while t.elapsed() < Duration::from_secs(5) && seen.len() < 8 {
        if let Some(m) = ui.recv_timeout(Duration::from_millis(200)) {
            seen.insert(m["t"].as_str().unwrap_or("").to_string());
        }
    }
    for k in [
        "net", "tehran", "hw", "tz", "netstate", "fg", "checks", "fast",
    ] {
        assert!(seen.contains(k), "missing {k}: {seen:?}");
    }
    assert_eq!(shared.snap().tz, "Iran Standard Time");
    shared.stop.set();
    let t = Instant::now();
    engine.join();
    assert!(t.elapsed() < Duration::from_secs(3), "join is prompt");
}

#[test]
fn fg_loop_is_skipped_when_unsupported() {
    let (inner, fake, ui) = rig();
    inner.fg_loop(); // returns at once, no stop needed
    assert!(fake.fg_seen.lock().is_empty());
    assert!(ui.drain().is_empty());
    assert_eq!(kinds(&ui).len(), 0);
}

#[test]
fn real_shared_builds_a_fresh_state() {
    let s = real_shared();
    assert_eq!(s.snap().code, "?");
    assert!(!s.stop.is_set());
}

#[cfg(unix)]
mod unix_route {
    use super::*;
    use nw_netcut::unix::RunOut;
    use nw_netcut::{CmdRunner, Platform, UnixNetCut};
    use std::time::Duration;

    #[derive(Clone)]
    struct Fake(std::sync::Arc<Mutex<Vec<String>>>);
    impl CmdRunner for Fake {
        fn run(&self, a: &[String], _t: Duration) -> RunOut {
            let j = a.join(" ");
            self.0.lock().push(j.clone());
            let off = self.0.lock().iter().any(|c| c == "nmcli networking off");
            let out = if off { "disabled" } else { "enabled" };
            RunOut {
                rc: 0,
                stdout: out.into(),
                stderr: String::new(),
            }
        }
    }

    #[test]
    fn net_toggle_routes_to_unix_backend() {
        let d = tempfile::tempdir().unwrap();
        let mut env = std::collections::HashMap::new();
        env.insert(
            "NET_STATE_FILE".to_string(),
            d.path().join("st.json").to_string_lossy().into_owned(),
        );
        let cfg = nw_core::Config::from_maps(Default::default(), env);
        let fake = Fake(Default::default());
        let nc = UnixNetCut::new(&cfg, fake.clone(), Platform::Linux, d.path().join("sys"));
        let fx = RealFx::with_backend(&cfg, Backend(Box::new(nc)));
        let mut seen = vec![];
        let out = fx.net_toggle(&mut |s| seen.push(s.up));
        assert!(out.is_some_and(|o| o.ok));
        assert!(fake.0.lock().iter().any(|c| c == "nmcli networking off"));
    }
}

#[test]
fn fast_loop_emits_fast_message_every_500ms() {
    let (inner, _fake, ui) = rig();
    let me = inner.clone();
    let h = std::thread::spawn(move || me.fast_loop());
    let m = recv(&ui);
    assert_eq!(
        m,
        json!({"t":"fast","ping1":"7 ms","ping1_ms":7,"ping2":"?","ping2_ms":null,
               "local":"192.0.2.10","gw":"192.0.2.1"})
    );
    let _ = recv(&ui); // a second one follows
    inner.shared.stop.set();
    let _ = h.join();
}

#[test]
fn watcher_callback_wakes_the_net_cycle() {
    let (inner, fake, _ui) = rig();
    let me = inner.clone();
    let h = std::thread::spawn(move || me.watch_loop());
    wait_for(|| fake.wake.lock().is_some());
    assert!(!inner.shared.refresh_now.is_set());
    inner.shared.geo.set_egress("192.0.2.1", "DE");
    let w = fake.wake.lock().clone();
    if let Some(w) = w {
        w();
    }
    let seen = inner.shared.geo.egress_verdict();
    assert_eq!(seen.current_ip, None, "a route change closes the AI gate");
    assert!(inner.shared.refresh_now.is_set());
    inner.shared.stop.set();
    let _ = h.join();
}

#[test]
fn hold_masks_short_ping_loss() {
    let mut h = Hold::default();
    assert_eq!(h.feed(None), None, "nothing to hold yet");
    assert_eq!(h.feed(Some(40)), Some(40));
    for _ in 0..HOLD_MISSES {
        assert_eq!(h.feed(None), Some(40), "a lost echo keeps the last reply");
    }
    assert_eq!(h.feed(None), None, "a real outage still shows ?");
    assert_eq!(h.feed(Some(9)), Some(9));
    assert_eq!(h.feed(None), Some(9), "miss counter resets on a reply");
}
