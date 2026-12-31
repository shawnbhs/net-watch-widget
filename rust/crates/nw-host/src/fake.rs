//! Fake engine (`HostOptions::fake`): fixture messages on a timer plus
//! plausible command replies, so the app runs and screenshots with no
//! network. Never touches Windows or the network.

use std::sync::Arc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use nw_bus::{CmdHandler, EngineSide, Msg, Shared};
use nw_ui_state::fixtures as fx;
use parking_lot::Mutex;
use serde_json::{Value, json};

/// Fake reading period (sidecar REFRESH = 3 s).
pub const TICK: Duration = Duration::from_secs(nw_core::REFRESH_SECS);
/// Two TEST-NET-3 exits; the fake swaps every `SWAP_TICKS` readings (~21 s)
/// so the changed-address alert shows.
const IPS: [&str; 2] = ["203.0.113.47", "203.0.113.88"];
const SWAP_TICKS: u64 = 7;
const HIST_LEN: usize = 30;

struct State {
    tick: u64,
    last_ip: &'static str,
    net_up: bool,
    accounts: Vec<Value>,
    dns: Value,
    hist: [Vec<f64>; 3],
    /// Delayed replies: (due, message).
    later: Vec<(Instant, Msg)>,
}

pub struct FakeEngine {
    bus: EngineSide,
    st: Mutex<State>,
}

/// Emit the cached `ai` reading now (the real AI engine does so
/// synchronously), then start the timer thread.
pub fn spawn(bus: EngineSide, shared: Arc<Shared>) -> (Arc<FakeEngine>, JoinHandle<()>) {
    bus.send(fx::ai_reading());
    let accounts = fx::accounts_rows().as_array().cloned().unwrap_or_default();
    let eng = Arc::new(FakeEngine {
        bus,
        st: Mutex::new(State {
            tick: 0,
            last_ip: "",
            net_up: true,
            accounts,
            dns: dns_start(),
            hist: Default::default(),
            later: Vec::new(),
        }),
    });
    let e = eng.clone();
    let t = std::thread::spawn(move || {
        // The rest of the startup sequence (hello/ready come from the host).
        for m in fx::base() {
            if !matches!(kind(&m), "hello" | "ready" | "ai" | "net" | "hw" | "tehran") {
                e.bus.send(m);
            }
        }
        let dns = e.st.lock().dns.clone();
        e.bus.send(dns);
        e.reading();
        let mut next = Instant::now() + TICK;
        while !shared.stop.wait(0.1) {
            e.flush_due();
            if Instant::now() >= next {
                next += TICK;
                e.reading();
            }
        }
    });
    (eng, t)
}

fn kind(m: &Value) -> &str {
    m.get("t").and_then(Value::as_str).unwrap_or("")
}

fn local_clock() -> String {
    let n = nw_shelllogic::daylog::system_local_now();
    nw_core::clock12(n.hour().into(), n.minute().into(), n.second().into(), true)
}

fn tehran_clock() -> String {
    let t = time::OffsetDateTime::now_utc() + time::Duration::minutes(210);
    nw_core::clock12(t.hour().into(), t.minute().into(), 0, false)
}

impl FakeEngine {
    /// `changed` is true on the first reading after the exit swapped
    /// (sidecar.py net_loop compares with the previous IP).
    fn net_msg(st: &mut State) -> Msg {
        let ip = IPS[((st.tick / SWAP_TICKS) % 2) as usize];
        let changed = !st.last_ip.is_empty() && st.last_ip != ip;
        st.last_ip = ip;
        let mut m = fx::net(ip, "DE", "Germany");
        m["clock"] = local_clock().into();
        m["changed"] = changed.into();
        m
    }

    /// One 3 s reading: net + hw + tehran.
    fn reading(&self) {
        let mut st = self.st.lock();
        st.tick += 1;
        let n = st.tick;
        let now = [
            20.0 + ((n * 7) % 50) as f64,
            60.0 + ((n * 3) % 20) as f64 + 0.5,
            ((n * 11) % 90) as f64,
        ];
        for (h, v) in st.hist.iter_mut().zip(now) {
            h.push(v);
            if h.len() > HIST_LEN {
                h.remove(0);
            }
        }
        let mut hw = fx::hw();
        hw["cpu"] = now[0].into();
        hw["ram"] = now[1].into();
        hw["gpu"] = now[2].into();
        hw["gpu_raw"] = format!("{}%", now[2]).into();
        hw["hist"] = json!({"cpu": st.hist[0], "ram": st.hist[1], "gpu": st.hist[2]});
        let net = Self::net_msg(&mut st);
        drop(st);
        self.bus.send(net);
        self.bus.send(hw);
        self.bus
            .send(json!({"t": "tehran", "time": tehran_clock()}));
    }

    fn after(&self, secs: f64, m: Msg) {
        let due = Instant::now() + Duration::from_secs_f64(secs);
        self.st.lock().later.push((due, m));
    }

    fn flush_due(&self) {
        let now = Instant::now();
        let due: Vec<Msg> = {
            let mut st = self.st.lock();
            let (ready, wait) = std::mem::take(&mut st.later)
                .into_iter()
                .partition(|(at, _)| *at <= now);
            st.later = wait;
            ready.into_iter().map(|(_, m)| m).collect()
        };
        for m in due {
            self.bus.send(m);
        }
    }

    fn accounts(&self, note: &str) {
        let rows = self.st.lock().accounts.clone();
        self.bus.emit(
            "ai_accounts",
            json!({"accounts": rows, "err": "", "note": note}),
        );
    }
}

/// First `dns` message: automatic DNS and the real preset list.
fn dns_start() -> Value {
    let rows: Vec<Value> = nw_dns::presets()
        .iter()
        .map(|r| {
            json!({"id": r.id, "name": r.name, "servers": r.servers, "kind": r.kind,
                   "custom": false, "doh": r.doh.is_some(), "ms": null, "loss": null})
        })
        .collect();
    json!({
        "t": "dns",
        "current": {"id": "auto", "name": "Automatic", "servers": ["192.168.1.1"], "auto": true},
        "previous": null, "resolvers": rows, "busy": null, "notice": null, "site": null,
        "diagnosis": null, "rules": [],
        "network": {"key": "fake", "name": "Wi-Fi", "profile": null}, "suggest": null,
        "encrypt": false, "caps": {"doh": true, "rules": true, "note": null}, "vpn": false,
    })
}

/// The state after one DNS command. Covers what a screenshot run needs.
fn dns_after(m: &mut Value, c: &Value) {
    let rows = m["resolvers"].as_array().cloned().unwrap_or_default();
    match s(c, "cmd") {
        "dns_apply" => {
            if let Some(r) = rows.iter().find(|r| r["id"] == c["id"]) {
                m["previous"] = m["current"].take();
                m["current"] = json!({"id": r["id"], "name": r["name"],
                                      "servers": r["servers"], "auto": false});
                m["notice"] = json!({"kind": "ok", "text": "DNS changed"});
            }
        }
        "dns_auto" => {
            m["previous"] = m["current"].take();
            m["current"] = dns_start()["current"].take();
            m["notice"] = json!({"kind": "ok", "text": "DNS is automatic again"});
        }
        "dns_bench" => {
            for i in 0..rows.len() {
                m["resolvers"][i]["ms"] = json!(18 + 23 * i);
                m["resolvers"][i]["loss"] = json!(0);
            }
        }
        "dns_site" => {
            let rows: Vec<Value> = rows
                .iter()
                .map(|r| json!({"id": r["id"], "verdict": "opens", "ms": 210, "http": 200}))
                .collect();
            m["site"] = json!({"host": c["host"], "rows": rows, "done": true});
        }
        _ => {}
    }
}

fn s<'a>(c: &'a Value, k: &str) -> &'a str {
    c.get(k).and_then(Value::as_str).unwrap_or("")
}

impl CmdHandler for FakeEngine {
    fn handle(&self, c: &Value) -> bool {
        match s(c, "cmd") {
            "refresh" => {
                let m = Self::net_msg(&mut self.st.lock());
                self.bus.send(m);
            }
            "checks" => {
                self.bus.send(fx::checks_loading());
                self.after(1.0, fx::checks_done());
            }
            "net_toggle" => {
                let up = {
                    let mut st = self.st.lock();
                    st.net_up = !st.net_up;
                    st.net_up
                };
                self.bus.send(fx::netstate(!up, true));
                self.after(1.0, fx::netstate(up, false));
            }
            "copy" | "open" => {}
            v if v.starts_with("dns_") => {
                let done = {
                    let mut st = self.st.lock();
                    let mut busy = st.dns.clone();
                    busy["busy"] = match v {
                        "dns_apply" | "dns_auto" => json!("apply"),
                        "dns_bench" => json!("bench"),
                        "dns_site" => json!("site"),
                        _ => Value::Null,
                    };
                    self.bus.send(busy);
                    dns_after(&mut st.dns, c);
                    st.dns.clone()
                };
                self.after(1.0, done);
            }
            "ai_refresh" => {
                self.bus.send(fx::ai_polling());
                let mut r = fx::ai_reading();
                r["accounts"] = self.st.lock().accounts.clone().into();
                r["polled_at"] = local_clock().into();
                self.after(1.0, r);
            }
            "ai_providers" => self.bus.send(fx::providers()),
            "ai_accounts_list" => self.accounts(""),
            "ai_account_remove" => {
                let id = s(c, "id");
                self.st.lock().accounts.retain(|a| s(a, "id") != id);
                self.accounts("removed");
            }
            "ai_account_rename" => {
                let (id, label) = (s(c, "id"), s(c, "label"));
                for a in self.st.lock().accounts.iter_mut() {
                    if s(a, "id") == id {
                        a["label"] = label.into();
                    }
                }
                self.accounts("renamed");
            }
            "ai_account_add" => self.accounts("imported"),
            "ai_account_login" | "ai_login" => self.accounts("account re-authenticated"),
            "ai_account_refresh" => self.accounts(""),
            _ => return false,
        }
        true
    }
}
