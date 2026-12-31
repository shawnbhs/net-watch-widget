use super::*;

use std::collections::VecDeque;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::Instant;

use nw_bus::{CmdHandler, UiSide};
use nw_dns::{Cause, Kind, Step, Verdict};
use nw_dnsctl::{Caps, Change, DohChange, DohEntry, LinkDns, SiteRule, Snapshot};
use parking_lot::Mutex;
use serde_json::json;

fn ip(s: &str) -> IpAddr {
    s.parse().unwrap()
}

fn resolver(id: &str, server: &str, doh: bool) -> Resolver {
    Resolver {
        id: id.into(),
        name: id.to_uppercase(),
        servers: vec![ip(server)],
        doh: doh.then(|| format!("https://{id}.example/dns-query")),
        kind: Kind::Public,
        custom: false,
    }
}

fn snapshot(server: Option<&str>) -> Snapshot {
    Snapshot {
        links: vec![LinkDns {
            id: "1".into(),
            name: "Wi-Fi".into(),
            servers: vec![ip(server.unwrap_or("192.0.2.1"))],
            auto: server.is_none(),
            extra: false,
            ignore_auto: None,
        }],
        doh: Some(Vec::new()),
    }
}

type Gate = Mutex<Option<mpsc::Receiver<()>>>;

/// Blocks once if a gate was armed.
fn pass(gate: &Gate) {
    let armed = gate.lock().take();
    if let Some(rx) = armed {
        let _ = rx.recv_timeout(Duration::from_secs(5));
    }
}

fn arm(gate: &Gate) -> mpsc::Sender<()> {
    let (tx, rx) = mpsc::channel();
    *gate.lock() = Some(rx);
    tx
}

struct FakeProbes {
    link: Mutex<LinkState>,
    timeouts: Mutex<bool>,
    site_gate: Gate,
    site_calls: AtomicUsize,
}

impl Probes for FakeProbes {
    fn presets(&self) -> Vec<Resolver> {
        vec![
            resolver("shecan", "10.0.0.1", false),
            resolver("cloudflare", "1.1.1.1", true),
        ]
    }
    fn valid_domain(&self, s: &str) -> Option<String> {
        (s.contains('.') && !s.contains(['/', ' '])).then(|| s.to_lowercase())
    }
    fn parse_servers(&self, s: &str) -> Result<Vec<IpAddr>, String> {
        s.split([',', ' '])
            .filter(|p| !p.is_empty())
            .map(|p| p.parse().map_err(|_| "Not an address".to_string()))
            .collect()
    }
    fn bench(&self, rs: &[Resolver], each: &(dyn Fn(BenchRow) + Sync)) {
        let timeout = *self.timeouts.lock();
        for r in rs {
            each(BenchRow {
                id: r.id.clone(),
                ms: (!timeout).then_some(12),
                loss: if timeout { 100 } else { 0 },
            });
        }
    }
    fn site_test(&self, _host: &str, rs: &[Resolver], each: &(dyn Fn(SiteRow) + Sync)) {
        let call = self.site_calls.fetch_add(1, Ordering::SeqCst);
        let timeout = *self.timeouts.lock();
        pass(&self.site_gate);
        for r in rs {
            each(SiteRow {
                id: r.id.clone(),
                verdict: if timeout {
                    Verdict::DnsFailed
                } else {
                    Verdict::Opens
                },
                ms: (!timeout).then_some(call as u32),
                http: (!timeout).then_some(200),
            });
        }
    }
    fn diagnose(&self, _h: Option<&str>, _s: &[IpAddr], _g: Option<IpAddr>) -> Diagnosis {
        let broken = *self.timeouts.lock();
        Diagnosis {
            cause: if broken {
                Cause::DnsBroken
            } else {
                Cause::Healthy
            },
            steps: vec![Step {
                name: "Link".into(),
                ok: true,
            }],
        }
    }
    fn link(&self) -> LinkState {
        self.link.lock().clone()
    }
}

struct FakeBackend {
    now: Mutex<Snapshot>,
    /// Scripted results; empty means `Applied`.
    results: Mutex<VecDeque<Change>>,
    /// A failed change still leaves the new DNS behind.
    leaks: Mutex<bool>,
    calls: Mutex<Vec<String>>,
    gate: Gate,
    /// Contents of dns.json seen at the moment of each change.
    disk_at_change: Mutex<Vec<String>>,
    store: PathBuf,
    unreadable: Mutex<bool>,
}

impl FakeBackend {
    fn change(&self, call: String, after: Snapshot) -> Change {
        self.calls.lock().push(call);
        self.disk_at_change
            .lock()
            .push(std::fs::read_to_string(&self.store).unwrap_or_default());
        pass(&self.gate);
        let result = self.results.lock().pop_front().unwrap_or(Change::Applied);
        if result == Change::Applied || *self.leaks.lock() {
            *self.now.lock() = after;
        }
        result
    }
}

impl DnsBackend for FakeBackend {
    fn read(&self) -> Result<Snapshot, String> {
        if *self.unreadable.lock() {
            return Err("unreadable".into());
        }
        Ok(self.now.lock().clone())
    }
    fn apply(&self, t: &Target, _before: &Snapshot, _: &[DohChange]) -> Change {
        let server = t.servers[0].to_string();
        let doh = if t.doh.is_some() { " doh" } else { "" };
        let mut after = snapshot(Some(&server));
        after.links[0].id = self.now.lock().links[0].id.clone();
        after.doh = Some(Vec::from_iter(t.doh.clone().map(|template| DohEntry {
            server: t.servers[0],
            template,
            fallback: false,
            upgrade: true,
        })));
        self.change(format!("apply {server}{doh}"), after)
    }
    fn auto(&self, _before: &Snapshot, _: &[DohChange]) -> Change {
        self.change("auto".into(), snapshot(None))
    }
    fn restore(&self, s: &Snapshot, _: &[DohChange]) -> Change {
        self.change("restore".into(), s.clone())
    }
    fn set_rules(&self, rules: &[SiteRule]) -> Change {
        let now = self.now.lock().clone();
        self.change(format!("rules {}", rules.len()), now)
    }
    fn caps(&self) -> Caps {
        Caps {
            doh: true,
            rules: true,
            note: None,
        }
    }
}

struct Germany;
impl nw_geo::TraceFetch for Germany {
    fn fetch(&self, _url: &str, _t: u64) -> Option<String> {
        Some("loc=DE\n".into())
    }
}

struct Rig {
    engine: Option<DnsEngine>,
    ui: UiSide,
    shared: Arc<Shared>,
    probes: Arc<FakeProbes>,
    backend: Arc<FakeBackend>,
    _dir: Option<tempfile::TempDir>,
}

impl Drop for Rig {
    fn drop(&mut self) {
        self.shared.stop.set();
        if let Some(e) = self.engine.take() {
            e.join();
        }
    }
}

fn link(gateway: &str, adapter: &str) -> LinkState {
    LinkState {
        up: true,
        gateway: Some(gateway.into()),
        adapter: Some(adapter.into()),
        ..LinkState::default()
    }
}

fn rig_at(store: PathBuf, dir: Option<tempfile::TempDir>, now: Snapshot) -> Rig {
    let probes = Arc::new(FakeProbes {
        link: Mutex::new(link("192.168.7.1", "Wi-Fi")),
        timeouts: Mutex::new(false),
        site_gate: Gate::default(),
        site_calls: AtomicUsize::new(0),
    });
    let backend = Arc::new(FakeBackend {
        now: Mutex::new(now),
        results: Mutex::default(),
        leaks: Mutex::default(),
        calls: Mutex::default(),
        gate: Gate::default(),
        disk_at_change: Mutex::default(),
        store: store.clone(),
        unreadable: Mutex::default(),
    });
    let shared = Shared::new(Arc::new(nw_geo::GeoGate::new(
        Box::new(Germany),
        Box::new(nw_core::SystemClock),
    )));
    let (bus, ui) = nw_bus::pair(None);
    let engine = start(probes.clone(), backend.clone(), store, bus, shared.clone());
    Rig {
        engine: Some(engine),
        ui,
        shared,
        probes,
        backend,
        _dir: dir,
    }
}

impl Rig {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let rig = rig_at(dir.path().join("dns.json"), Some(dir), snapshot(None));
        rig.until(|m| m["current"]["id"] == "auto");
        rig
    }
    fn send(&self, cmd: Value) {
        assert!(self.engine.as_ref().unwrap().handle(&cmd), "{cmd}");
    }
    fn until(&self, pred: impl Fn(&Value) -> bool) -> Value {
        let end = Instant::now() + Duration::from_secs(5);
        let mut last = Value::Null;
        while Instant::now() < end {
            if let Some(m) = self.ui.recv_timeout(Duration::from_millis(50)) {
                if pred(&m) {
                    return m;
                }
                last = m;
            }
        }
        panic!("no matching message; last = {last}");
    }
    /// Send and return the first idle message carrying a notice.
    fn run(&self, cmd: Value) -> Value {
        self.ui.drain();
        self.send(cmd);
        self.until(|m| m["busy"].is_null() && !m["notice"].is_null())
    }
    fn calls(&self) -> Vec<String> {
        self.backend.calls.lock().clone()
    }
}

fn kind(m: &Value) -> &str {
    m["notice"]["kind"].as_str().unwrap_or("")
}

#[test]
fn handles_only_contract_verbs() {
    let rig = Rig::new();
    let engine = rig.engine.as_ref().unwrap();
    for verb in [
        "dns_refresh",
        "dns_apply",
        "dns_auto",
        "dns_previous",
        "dns_add",
        "dns_remove",
        "dns_bench",
        "dns_site",
        "dns_diagnose",
        "dns_rule_add",
        "dns_rule_remove",
        "dns_profile_set",
        "dns_encrypt",
    ] {
        assert!(engine.handle(&json!({ "cmd": verb })), "{verb}");
    }
    for other in [
        json!({"cmd": "refresh"}),
        json!({"cmd": "dns_x"}),
        json!({}),
    ] {
        assert!(!engine.handle(&other), "{other}");
    }
}

#[test]
fn bad_input_is_an_error_notice_and_changes_nothing() {
    let rig = Rig::new();
    for cmd in [
        json!({"cmd": "dns_apply", "id": "nope"}),
        json!({"cmd": "dns_apply"}),
        json!({"cmd": "dns_add", "name": " ", "servers": "9.9.9.9"}),
        json!({"cmd": "dns_add", "name": "x".repeat(41), "servers": "9.9.9.9"}),
        json!({"cmd": "dns_add", "name": "a", "servers": "bogus"}),
        json!({"cmd": "dns_add", "name": "a", "servers": "1.1.1.1 2.2.2.2 3.3.3.3"}),
        json!({"cmd": "dns_add", "name": "a", "servers": "0.0.0.0"}),
        json!({"cmd": "dns_remove", "id": "shecan"}),
        json!({"cmd": "dns_site", "host": "http://a.com"}),
        json!({"cmd": "dns_diagnose", "host": "bad host"}),
        json!({"cmd": "dns_rule_add", "domain": "nodot", "id": "shecan"}),
        json!({"cmd": "dns_rule_add", "domain": "a.com", "id": "nope"}),
        json!({"cmd": "dns_rule_remove", "domain": "a.com"}),
        json!({"cmd": "dns_profile_set", "id": "nope"}),
        json!({"cmd": "dns_encrypt"}),
        json!({"cmd": "dns_previous"}),
    ] {
        assert_eq!(kind(&rig.run(cmd.clone())), "error", "{cmd}");
    }
    assert!(rig.calls().is_empty());
}

#[test]
fn apply_saves_old_dns_first_and_previous_swaps_back_and_forth() {
    let rig = Rig::new();
    let m = rig.run(json!({"cmd": "dns_apply", "id": "shecan"}));
    assert_eq!(kind(&m), "ok");
    assert_eq!(m["current"]["id"], "shecan");
    assert_eq!(m["previous"]["name"], "Automatic");
    let disk: Value = serde_json::from_str(&rig.backend.disk_at_change.lock()[0]).unwrap();
    assert_eq!(disk["pending"]["links"][0]["auto"], true);

    let m = rig.run(json!({"cmd": "dns_previous"}));
    assert_eq!(m["current"]["id"], "auto");
    assert_eq!(m["previous"]["name"], "SHECAN");
    let m = rig.run(json!({"cmd": "dns_previous"}));
    assert_eq!(m["current"]["id"], "shecan");
    assert_eq!(m["previous"]["name"], "Automatic");
}

#[test]
fn every_change_result_has_a_notice_and_failures_keep_previous() {
    let rig = Rig::new();
    rig.run(json!({"cmd": "dns_apply", "id": "shecan"}));
    for (result, want, text) in [
        (Change::RolledBack, "warn", "put back"),
        (Change::NeedsAdmin, "warn", "Administrator"),
        (Change::Unsupported("Not here"), "warn", "Not here"),
        (Change::Failed("boom".into()), "error", "boom"),
    ] {
        rig.backend.results.lock().push_back(result);
        let m = rig.run(json!({"cmd": "dns_apply", "id": "cloudflare"}));
        assert_eq!(kind(&m), want);
        assert!(m["notice"]["text"].as_str().unwrap().contains(text), "{m}");
        assert_eq!(m["previous"]["name"], "Automatic");
        assert_eq!(m["current"]["id"], "shecan");
    }
    // Applying what is already set is not a new "previous".
    let m = rig.run(json!({"cmd": "dns_apply", "id": "shecan"}));
    assert_eq!(m["previous"]["name"], "Automatic");
    let m = rig.run(json!({"cmd": "dns_auto"}));
    assert_eq!(m["current"]["id"], "auto");
    assert_eq!(m["previous"]["name"], "SHECAN");
}

/// A change that broke halfway, or finished after we gave up on it, must leave
/// a way back to the DNS from before it.
#[test]
fn a_failed_change_keeps_the_way_back() {
    let rig = Rig::new();
    *rig.backend.leaks.lock() = true;
    let fail = || Change::Failed("boom".into());
    rig.backend.results.lock().push_back(fail());
    let m = rig.run(json!({"cmd": "dns_apply", "id": "shecan"}));
    assert_eq!(
        (kind(&m), &m["previous"]["name"]),
        ("error", &json!("Automatic"))
    );

    let rig = Rig::new();
    rig.backend.results.lock().push_back(fail());
    let m = rig.run(json!({"cmd": "dns_apply", "id": "shecan"}));
    assert!(m["previous"].is_null());
    *rig.backend.now.lock() = snapshot(Some("203.0.113.9"));
    rig.send(json!({"cmd": "dns_refresh"}));
    rig.until(|m| m["previous"]["name"] == "Automatic");
}

#[test]
fn nothing_is_applied_when_the_snapshot_cannot_be_saved() {
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("file"), "x").unwrap();
    let store = dir.path().join("file/dns.json");
    let rig = rig_at(store, Some(dir), snapshot(None));
    rig.until(|m| m["current"]["id"] == "auto");
    let m = rig.run(json!({"cmd": "dns_apply", "id": "shecan"}));
    assert_eq!(kind(&m), "error");
    assert!(rig.calls().is_empty());
}

#[test]
fn previous_survives_restart_and_a_crash_midway() {
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("dns.json");
    // Crash after the change happened: pending differs from the live DNS.
    std::fs::write(&store, json!({ "pending": snapshot(None) }).to_string()).unwrap();
    let rig = rig_at(store.clone(), None, snapshot(Some("10.0.0.1")));
    rig.until(|m| m["previous"]["name"] == "Automatic");
    drop(rig);
    // Restart keeps it. A crash before the change must not replace it.
    let mut saved: Value = serde_json::from_slice(&std::fs::read(&store).unwrap()).unwrap();
    saved["pending"] = serde_json::to_value(snapshot(Some("10.0.0.1"))).unwrap();
    std::fs::write(&store, saved.to_string()).unwrap();
    let rig = rig_at(store.clone(), Some(dir), snapshot(Some("10.0.0.1")));
    let m = rig.until(|m| m["current"]["id"] == "shecan");
    assert_eq!(m["previous"]["name"], "Automatic");
    // The administrator step of the earlier run may still finish.
    *rig.backend.now.lock() = snapshot(Some("1.1.1.1"));
    rig.send(json!({"cmd": "dns_refresh"}));
    rig.until(|m| m["previous"]["name"] == "SHECAN");
    let saved: Value = serde_json::from_slice(&std::fs::read(&store).unwrap()).unwrap();
    assert!(saved["pending"].is_null());
}

/// Each network keeps its own way back.
#[test]
fn a_change_on_another_adapter_keeps_the_first_way_back() {
    let rig = Rig::new();
    rig.run(json!({"cmd": "dns_apply", "id": "shecan"}));
    let wifi = rig.backend.now.lock().clone();
    let mut lan = snapshot(Some("203.0.113.9"));
    lan.links[0].id = "2".into();
    *rig.backend.now.lock() = lan;
    let m = rig.run(json!({"cmd": "dns_previous"}));
    assert_eq!(kind(&m), "error", "nothing saved for this adapter");
    let m = rig.run(json!({"cmd": "dns_apply", "id": "cloudflare"}));
    assert_eq!(m["previous"]["name"], "Manual DNS");
    *rig.backend.now.lock() = wifi;
    rig.send(json!({"cmd": "dns_refresh"}));
    rig.until(|m| m["previous"]["name"] == "Automatic");
    let m = rig.run(json!({"cmd": "dns_previous"}));
    assert_eq!(m["current"]["id"], "auto");
}

#[test]
fn corrupt_store_is_set_aside() {
    let dir = tempfile::tempdir().unwrap();
    let store = dir.path().join("dns.json");
    std::fs::write(&store, "{nope").unwrap();
    let path = dir.path().to_owned();
    let rig = rig_at(store, Some(dir), snapshot(None));
    rig.until(|m| m["notice"]["kind"] == "warn");
    let aside: Vec<_> = std::fs::read_dir(path)
        .unwrap()
        .flatten()
        .filter(|e| e.file_name().to_string_lossy().contains("corrupt"))
        .collect();
    assert_eq!(aside.len(), 1);
    assert_eq!(std::fs::read_to_string(aside[0].path()).unwrap(), "{nope");
}

#[test]
fn one_change_at_a_time_and_handle_does_not_block() {
    let rig = Rig::new();
    let release = arm(&rig.backend.gate);
    let began = Instant::now();
    rig.send(json!({"cmd": "dns_apply", "id": "shecan"}));
    assert!(began.elapsed() < Duration::from_millis(500));
    rig.until(|m| m["busy"] == "apply");
    rig.send(json!({"cmd": "dns_auto"}));
    let m = rig.until(|m| m["notice"]["kind"] == "warn");
    assert_eq!(m["busy"], "apply");
    release.send(()).unwrap();
    rig.until(|m| m["busy"].is_null() && m["current"]["id"] == "shecan");
    assert_eq!(rig.calls(), ["apply 10.0.0.1"]);
}

#[test]
fn custom_resolver_in_use_cannot_be_removed() {
    let rig = Rig::new();
    rig.send(json!({"cmd": "dns_add", "name": "Mine", "servers": "9.9.9.9"}));
    rig.until(|m| m["resolvers"][2]["id"] == "custom-1");
    let m = rig.run(json!({"cmd": "dns_rule_add", "domain": "A.com", "id": "custom-1"}));
    assert_eq!(m["rules"], json!([{"domain": "a.com", "id": "custom-1"}]));
    let m = rig.run(json!({"cmd": "dns_remove", "id": "custom-1"}));
    assert_eq!(kind(&m), "error");
    rig.run(json!({"cmd": "dns_rule_remove", "domain": "a.com"}));
    rig.send(json!({"cmd": "dns_profile_set", "id": "custom-1"}));
    rig.until(|m| m["network"]["profile"] == "custom-1");
    let m = rig.run(json!({"cmd": "dns_remove", "id": "custom-1"}));
    assert_eq!(kind(&m), "error");
    rig.send(json!({"cmd": "dns_profile_set", "id": null}));
    rig.until(|m| m["network"]["profile"].is_null());
    rig.send(json!({"cmd": "dns_remove", "id": "custom-1"}));
    rig.until(|m| m["resolvers"].as_array().unwrap().len() == 2);
    assert_eq!(rig.calls(), ["rules 1", "rules 0"]);
}

#[test]
fn a_failed_rule_change_keeps_the_old_rules() {
    let rig = Rig::new();
    rig.backend.results.lock().push_back(Change::NeedsAdmin);
    let m = rig.run(json!({"cmd": "dns_rule_add", "domain": "a.com", "id": "shecan"}));
    assert_eq!(m["rules"], json!([]));
}

#[test]
fn profile_only_suggests_and_key_hides_the_gateway() {
    let rig = Rig::new();
    rig.send(json!({"cmd": "dns_profile_set", "id": "shecan"}));
    let m = rig.until(|m| m["suggest"]["id"] == "shecan");
    assert!(rig.calls().is_empty());
    let key = m["network"]["key"].as_str().unwrap().to_owned();
    assert!(!key.is_empty() && !key.contains("192"));
    assert_eq!(m["network"]["name"], "Wi-Fi");
    assert_eq!(m["vpn"], false);

    *rig.probes.link.lock() = link("10.8.0.1", "tun0");
    rig.send(json!({"cmd": "dns_refresh"}));
    let m = rig.until(|m| m["vpn"] == true);
    assert_ne!(m["network"]["key"], key.as_str());
    assert!(m["suggest"].is_null());
    assert!(rig.calls().is_empty());
}

#[test]
fn encrypt_needs_a_doh_template() {
    let rig = Rig::new();
    let m = rig.run(json!({"cmd": "dns_encrypt", "on": true}));
    assert_eq!(kind(&m), "error", "automatic DNS has no template");
    rig.run(json!({"cmd": "dns_apply", "id": "shecan"}));
    let m = rig.run(json!({"cmd": "dns_encrypt", "on": true}));
    assert_eq!(kind(&m), "error");
    rig.run(json!({"cmd": "dns_apply", "id": "cloudflare"}));
    let m = rig.run(json!({"cmd": "dns_encrypt", "on": true}));
    assert_eq!(m["encrypt"], true);
    assert_eq!(m["previous"]["name"], "SHECAN");
    assert_eq!(rig.calls().last().unwrap(), "apply 1.1.1.1 doh");
    // Turned off outside this app: do not claim it is on.
    let ours = rig.backend.now.lock().doh.replace(Vec::new());
    rig.ui.drain();
    rig.send(json!({"cmd": "dns_refresh"}));
    rig.until(|m| m["encrypt"] == false);
    rig.backend.now.lock().doh = ours;
    let m = rig.run(json!({"cmd": "dns_encrypt", "on": false}));
    assert_eq!(m["encrypt"], false);
    assert_eq!(rig.calls().last().unwrap(), "apply 1.1.1.1");
}

#[test]
fn bench_and_site_stream_rows() {
    let rig = Rig::new();
    rig.send(json!({"cmd": "dns_bench"}));
    let m = rig.until(|m| m["resolvers"][0]["ms"] == 12);
    assert!(m["resolvers"][1]["ms"].is_null(), "one row at a time");
    rig.until(|m| m["busy"].is_null() && m["resolvers"][1]["ms"] == 12);
    rig.send(json!({"cmd": "dns_site", "host": "A.com"}));
    let m = rig.until(|m| m["site"]["rows"].as_array().is_some_and(|r| r.len() == 1));
    assert_eq!(m["site"]["done"], false);
    let m = rig.until(|m| m["site"]["done"] == true);
    assert_eq!(m["site"]["host"], "a.com");
    assert!(m["notice"].is_null());
    rig.send(json!({"cmd": "dns_diagnose"}));
    let m = rig.until(|m| !m["diagnosis"].is_null() && m["busy"].is_null());
    assert_eq!(m["diagnosis"]["cause"], "healthy");
    assert!(m["diagnosis"]["host"].is_null());
    rig.send(json!({"cmd": "dns_diagnose", "host": "A.com"}));
    rig.until(|m| m["diagnosis"]["host"] == "a.com" && m["busy"].is_null());
}

#[test]
fn all_timeouts_means_outside_dns_is_blocked() {
    let rig = Rig::new();
    *rig.probes.timeouts.lock() = true;
    for cmd in [
        json!({"cmd": "dns_bench"}),
        json!({"cmd": "dns_site", "host": "a.com"}),
        json!({"cmd": "dns_diagnose"}),
    ] {
        let m = rig.run(cmd);
        assert_eq!(kind(&m), "warn");
        assert_eq!(
            m["notice"]["text"],
            "Outside DNS is blocked on this network"
        );
    }
}

#[test]
fn an_older_site_check_cannot_overwrite_a_newer_one() {
    let rig = Rig::new();
    let release = arm(&rig.probes.site_gate);
    rig.send(json!({"cmd": "dns_site", "host": "old.com"}));
    rig.until(|m| m["site"]["host"] == "old.com");
    while rig.probes.site_calls.load(Ordering::SeqCst) == 0 {
        std::thread::yield_now();
    }
    rig.send(json!({"cmd": "dns_site", "host": "new.com"}));
    rig.until(|m| m["site"]["host"] == "new.com" && m["site"]["done"] == true);
    release.send(()).unwrap();
    std::thread::sleep(Duration::from_millis(100));
    rig.send(json!({"cmd": "dns_diagnose"}));
    let m = rig.until(|m| !m["diagnosis"].is_null() && m["busy"].is_null());
    assert_eq!(m["site"]["host"], "new.com");
    assert_eq!(m["site"]["rows"].as_array().unwrap().len(), 2);
    assert_eq!(m["site"]["rows"][0]["ms"], 1);
}

#[test]
fn join_is_prompt_after_stop() {
    let mut rig = Rig::new();
    let began = Instant::now();
    rig.shared.stop.set();
    rig.engine.take().unwrap().join();
    assert!(began.elapsed() < Duration::from_secs(1));
}

/// `cargo test sample -- --nocapture` prints one full message.
#[test]
fn sample_message() {
    let rig = Rig::new();
    rig.run(json!({"cmd": "dns_apply", "id": "shecan"}));
    rig.send(json!({"cmd": "dns_profile_set", "id": "cloudflare"}));
    let m = rig.until(|m| !m["suggest"].is_null());
    println!("{m}");
    assert_eq!(m["t"], "dns");
}

/// Every DNS change, ours or not, closes the AI gate until a fresh check.
#[test]
fn a_dns_change_closes_the_ai_gate() {
    let rig = Rig::new();
    let geo = rig.shared.geo.clone();
    let open = || {
        geo.set_egress("203.0.113.5", "DE");
        assert!(geo.verdict(Some("203.0.113.5"), Some("DE"), true).0);
        assert!(geo.egress_verdict().ok);
    };
    open();
    let release = arm(&rig.backend.gate);
    rig.send(json!({"cmd": "dns_apply", "id": "shecan"}));
    let end = Instant::now() + Duration::from_secs(5);
    while rig.calls().is_empty() && Instant::now() < end {
        std::thread::sleep(Duration::from_millis(5));
    }
    assert!(!geo.egress_verdict().ok, "closed before the change");
    open();
    release.send(()).unwrap();
    rig.until(|m| m["busy"].is_null() && m["current"]["id"] == "shecan");
    // A new observation alone does not open it.
    geo.set_egress("203.0.113.5", "DE");
    assert!(!geo.egress_verdict().ok, "closed after the change");

    open();
    *rig.probes.link.lock() = link("10.9.9.1", "Ethernet");
    rig.ui.drain();
    rig.send(json!({"cmd": "dns_refresh"}));
    rig.until(|_| true);
    assert!(!geo.egress_verdict().ok, "closed by an outside change");

    open();
    *rig.backend.unreadable.lock() = true;
    *rig.probes.link.lock() = link("10.9.9.2", "Ethernet");
    rig.ui.drain();
    rig.send(json!({"cmd": "dns_refresh"}));
    rig.until(|_| true);
    assert!(
        !geo.egress_verdict().ok,
        "closed even if DNS cannot be read"
    );
}

/// Changes the DNS of THIS machine and puts it back. Two administrator prompts.
#[test]
#[ignore = "changes the real system DNS"]
fn live_apply_and_previous() {
    let dir = tempfile::tempdir().unwrap();
    let backend: Arc<dyn DnsBackend> =
        Arc::from(nw_dnsctl::system(&nw_core::Config::load_default()));
    let shared = Shared::new(Arc::new(nw_geo::GeoGate::new(
        Box::new(Germany),
        Box::new(nw_core::SystemClock),
    )));
    let (bus, ui) = nw_bus::pair(None);
    let start_dns = backend.read().unwrap();
    println!("before: {:?}", start_dns.links);
    let engine = start(
        Arc::new(Real),
        backend.clone(),
        dir.path().join("dns.json"),
        bus,
        shared.clone(),
    );
    let run = |cmd: Value| {
        ui.drain();
        engine.handle(&cmd);
        let end = Instant::now() + Duration::from_secs(180);
        while Instant::now() < end {
            if let Some(m) = ui.recv_timeout(Duration::from_millis(100))
                && m["busy"].is_null()
                && !m["notice"].is_null()
            {
                println!("{cmd} -> {}", m["notice"]);
                return m;
            }
        }
        panic!("no answer to {cmd}");
    };
    let used = run(json!({"cmd": "dns_apply", "id": "cloudflare"}));
    let during = backend.read().unwrap();
    println!("during: {:?}", during.links);
    let back = (kind(&used) == "ok").then(|| run(json!({"cmd": "dns_previous"})));
    let after = backend.read().unwrap();
    println!("after: {:?}", after.links);
    shared.stop.set();
    engine.join();
    assert_eq!(after.links, start_dns.links);
    assert_eq!(after.doh, start_dns.doh);
    assert_eq!(kind(&used), "ok");
    assert_eq!(kind(&back.unwrap()), "ok");
    assert!(during.links.iter().all(|l| l.servers[0] == ip("1.1.1.1")));
}
