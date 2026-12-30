//! Fake-HTTP tests for every source, fallback order, hostile JSON, change
//! detection, history cap, score table and message JSON shapes.

use super::*;
use serde_json::json;
use std::collections::HashMap;
use std::sync::Mutex;

/// URL -> body. Records every URL asked for, in order.
#[derive(Default)]
struct Fake {
    map: HashMap<String, String>,
    seen: Mutex<Vec<(String, u64)>>,
}

impl Fake {
    fn with(pairs: &[(&str, Value)]) -> Self {
        let mut f = Fake::default();
        for (u, v) in pairs {
            f.map.insert(u.to_string(), v.to_string());
        }
        f
    }
    fn raw(mut self, url: &str, body: &str) -> Self {
        self.map.insert(url.into(), body.into());
        self
    }
    fn seen(&self) -> Vec<String> {
        self.seen
            .lock()
            .unwrap()
            .iter()
            .map(|(u, _)| u.clone())
            .collect()
    }
}

impl HttpJson for Fake {
    fn get_text(&self, url: &str, t: u64) -> Option<String> {
        self.seen.lock().unwrap().push((url.into(), t));
        self.map.get(url).cloned()
    }
}

/// Mirrors core.py:2196-2207 closely enough for labels.
struct Geo;
impl GeoTables for Geo {
    fn flag(&self, cc: &str) -> String {
        if cc.len() == 2 {
            format!("[{cc}]")
        } else {
            "[?]".into()
        }
    }
    fn clabel(&self, cc: &str, ip: &str) -> (String, String, String) {
        if ip.starts_with("5.") {
            return (self.flag("IR"), "Iran".into(), "IR".into());
        }
        let cc = cc.to_uppercase();
        let name = match cc.as_str() {
            "DE" => "Germany",
            "NL" => "Netherlands",
            "" => "?",
            c => c,
        };
        (
            self.flag(&cc),
            name.into(),
            if cc.is_empty() { "?".into() } else { cc },
        )
    }
}

const MYIP: &str = "https://myip.wtf/json";
const WHO: &str = "https://ipwho.is/";

#[test]
fn fetch_ip_primary_keys() {
    let f = Fake::with(&[(
        MYIP,
        json!({"YourFuckingIPAddress": "1.2.3.4", "YourFuckingCountryCode": "DE", "YourFuckingISP": "Hetzner"}),
    )]);
    assert_eq!(
        fetch_ip(&f),
        IpInfo {
            ip: "1.2.3.4".into(),
            cc: "DE".into(),
            isp: "Hetzner".into()
        }
    );
    assert_eq!(f.seen(), vec![MYIP]); // fallback not touched
    assert_eq!(f.seen.lock().unwrap()[0].1, 6);
}

#[test]
fn fetch_ip_falls_back_to_ipwho_keys() {
    let f = Fake::with(&[(
        WHO,
        json!({"ip": "2001:DB8::1 ", "country_code": "NL", "connection": {"isp": "Leaseweb"}}),
    )]);
    assert_eq!(
        fetch_ip(&f),
        IpInfo {
            ip: "2001:db8::1".into(),
            cc: "NL".into(),
            isp: "Leaseweb".into()
        }
    );
    assert_eq!(f.seen(), vec![MYIP, WHO]);
}

#[test]
fn fetch_ip_hostile_json_rejected() {
    // Primary answers with a non-IP: must fall through, never surface it.
    let f = Fake::with(&[
        (
            MYIP,
            json!({"YourFuckingIPAddress": "1.2.3.4'; Remove-Item C:\\ -r; '"}),
        ),
        (
            WHO,
            json!({"ip": "9.9.9.9", "country_code": 7, "connection": "nope"}),
        ),
    ]);
    assert_eq!(
        fetch_ip(&f),
        IpInfo {
            ip: "9.9.9.9".into(),
            cc: "?".into(),
            isp: String::new()
        }
    );
    // Both hostile / wrong shapes -> Error.
    for body in [
        "[1,2]",
        "\"1.2.3.4\"",
        "{}",
        "not json",
        "{\"ip\": 12345}",
        "{\"ip\": \"../../x\"}",
    ] {
        let f = Fake::default().raw(MYIP, body).raw(WHO, body);
        assert_eq!(fetch_ip(&f).ip, "Error", "{body}");
    }
    assert_eq!(
        fetch_ip(&Fake::default()),
        IpInfo {
            ip: "Error".into(),
            cc: "?".into(),
            isp: String::new()
        }
    );
}

#[test]
fn valid_ip_canonicalises_or_empties() {
    assert_eq!(valid_ip(" 8.8.8.8\n"), "8.8.8.8");
    assert_eq!(valid_ip("::FFFF:1.2.3.4"), "::ffff:1.2.3.4");
    for bad in [
        "",
        "1.2.3",
        "1.2.3.4.5",
        "localhost",
        "1.2.3.4/24",
        "<b>1.2.3.4</b>",
        "256.1.1.1",
    ] {
        assert_eq!(valid_ip(bad), "", "{bad}");
    }
}

#[test]
fn fetch_rf_plain_http_and_rejects_non_ip() {
    let f = Fake::with(&[(RF_URL, json!({"ip": "80.210.22.47"}))]);
    assert_eq!(fetch_rf(&f), "80.210.22.47");
    assert!(RF_URL.starts_with("http://"));
    assert_eq!(
        fetch_rf(&Fake::with(&[(RF_URL, json!({"ip": "evil"}))])),
        "Error"
    );
    assert_eq!(fetch_rf(&Fake::default().raw(RF_URL, "<html>")), "Error");
    assert_eq!(fetch_rf(&Fake::default()), "Error");
}

const VPN: &str =
    "http://ip-api.com/json/1.2.3.4?fields=status,proxy,hosting,org,isp,as,countryCode";
const HOST: &str = "https://ipinfo.io/1.2.3.4/json";

#[test]
fn fetch_vpn_fields_and_status_gate() {
    let f = Fake::with(&[(
        VPN,
        json!({"status": "success", "as": "AS24940 Hetzner", "isp": "", "org": "Hetzner Online", "proxy": false, "hosting": 1, "countryCode": "DE"}),
    )]);
    let v = fetch_vpn(&f, "1.2.3.4").unwrap();
    assert_eq!(v.asn, "AS24940 Hetzner");
    assert_eq!(v.org, "Hetzner Online");
    assert!(!v.proxy && v.hosting);
    assert_eq!(v.country_code, "DE");
    assert_eq!(f.seen.lock().unwrap()[0].1, 8);
    assert!(fetch_vpn(&Fake::with(&[(VPN, json!({"status": "fail"}))]), "1.2.3.4").is_none());
    // A non-IP never reaches the URL path.
    let f = Fake::default();
    assert!(fetch_vpn(&f, "1.2.3.4/../admin").is_none());
    assert!(f.seen().is_empty());
}

#[test]
fn fetch_host_pairs() {
    let f = Fake::with(&[(
        HOST,
        json!({"hostname": "static.4.3.2.1.clients.example", "city": "Falkenstein"}),
    )]);
    assert_eq!(
        fetch_host(&f, "1.2.3.4"),
        (
            "static.4.3.2.1.clients.example".into(),
            "Falkenstein".into()
        )
    );
    assert_eq!(
        fetch_host(&Fake::with(&[(HOST, json!({"city": "X"}))]), "1.2.3.4"),
        ("".into(), "X".into())
    );
    assert_eq!(
        fetch_host(&Fake::default(), "1.2.3.4"),
        ("".into(), "".into())
    );
    assert_eq!(fetch_host(&Fake::default(), "x"), ("".into(), "".into()));
}

#[test]
fn private_table_matches_python_314() {
    // Expected values printed by CPython ipaddress (session probe).
    let cases = [
        ("10.1.2.3", true),
        ("172.16.0.1", true),
        ("172.32.0.1", false),
        ("192.168.1.1", true),
        ("127.0.0.1", true),
        ("100.64.0.1", false),
        ("192.0.0.9", false),
        ("192.0.0.1", true),
        ("8.8.8.8", false),
        ("1.1.1.1", false),
        ("255.255.255.255", true),
        ("240.0.0.1", true),
        ("198.18.5.5", true),
        ("::1", true),
        ("fc00::1", true),
        ("fe80::1", true),
        ("2001:4860::8888", false),
        ("2001:db8::1", true),
        ("2001:3::1", false),
        ("::ffff:10.0.0.1", true),
        ("::ffff:8.8.8.8", false),
        ("2002::1", true),
    ];
    for (a, want) in cases {
        assert_eq!(py_is_private(a.parse().unwrap()), want, "{a}");
    }
}

fn dns_url(ip: &str) -> String {
    format!("http://ip-api.com/json/{ip}?fields=status,countryCode,country")
}

#[test]
fn dns_leak_labels_and_rule() {
    let f = Fake::with(&[
        (
            &dns_url("8.8.8.8"),
            json!({"status": "success", "countryCode": "US", "country": "United States"}),
        ),
        (
            &dns_url("9.9.9.9"),
            json!({"status": "success", "countryCode": "DE", "country": "Germany"}),
        ),
    ]);
    let srv = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
    // Resolver abroad of the egress -> leak; labels exact.
    assert_eq!(
        dns_leak(&f, &Geo, "DE", &srv(&["192.168.1.1", "8.8.8.8", "9.9.9.9"])),
        (
            true,
            vec![
                "192.168.1.1 (private)".into(),
                "8.8.8.8 [US] United States".into()
            ]
        )
    );
    assert_eq!(
        dns_leak(&f, &Geo, "DE", &srv(&["9.9.9.9"])),
        (false, vec!["9.9.9.9 [DE] Germany".into()])
    );
    // Lookup failure / garbage -> raw server string, no leak.
    assert_eq!(
        dns_leak(&f, &Geo, "DE", &srv(&["4.4.4.4", "junk"])),
        (false, srv(&["4.4.4.4", "junk"]))
    );
    // No servers / unknown egress -> nothing, and no request.
    let g = Fake::default();
    assert_eq!(dns_leak(&g, &Geo, "?", &srv(&["8.8.8.8"])), (false, vec![]));
    assert_eq!(dns_leak(&g, &Geo, "DE", &[]), (false, vec![]));
    assert!(g.seen().is_empty());
}

#[test]
fn net_score_table() {
    let t = [
        ((None, 0, false), 70),
        ((Some(10), 0, false), 100),
        ((Some(80), 0, false), 100),
        ((Some(81), 0, false), 92),
        ((Some(150), 0, false), 92),
        ((Some(151), 0, false), 80),
        ((Some(250), 0, false), 80),
        ((Some(251), 0, false), 65),
        ((Some(10), 3, false), 88),
        ((Some(10), 10, false), 60),
        ((Some(10), 100, false), 60),
        ((Some(10), 0, true), 85),
        ((Some(300), 100, true), 10),
        ((None, 100, true), 15),
    ];
    for ((ms, loss, leak), want) in t {
        assert_eq!(net_score(ms, loss, leak), want, "{ms:?} {loss} {leak}");
    }
}

#[test]
fn pms_and_clocks() {
    assert_eq!(pms("12ms"), Some(12));
    assert_eq!(pms("Timeout"), None);
    assert_eq!(pms("?"), None);
    // 2026-12-16 09:00:00 UTC -> 12:30 pm Tehran.
    assert_eq!(tehran_clock(1_797_411_600), "12:30 pm");
    // 21:00 UTC -> 00:30 next day.
    assert_eq!(tehran_clock(1_797_454_800), "12:30 am");
    let t = time::macros::datetime!(2026-12-16 07:05:09 -07:00);
    assert_eq!(stamp(t), "2026-12-16 07:05:09");
}

#[test]
fn scheme_guard() {
    assert!(scheme_allowed("https://x") && scheme_allowed("HTTP://x"));
    for u in ["file:///C:/x", "ftp://x", "javascript:x", "", "http:/x"] {
        assert!(!scheme_allowed(u), "{u}");
        assert!(UreqHttp::new().get_text(u, 1).is_none());
    }
}

#[test]
fn real_client_has_proxy_disabled() {
    let h = UreqHttp::new();
    assert!(h.agent().config().proxy().is_none());
}

fn look(ip: &str, ip2: &str) -> Lookups {
    Lookups {
        ip: IpInfo {
            ip: ip.into(),
            cc: "DE".into(),
            isp: "Hetzner".into(),
        },
        ip2: ip2.into(),
        p1: ("12ms".into(), 0),
        p2: ("Timeout".into(), 100),
        local: "192.168.1.5".into(),
        gw: "192.168.1.1".into(),
    }
}

const NOW: OffsetDateTime = time::macros::datetime!(2026-12-16 09:00:00 UTC);

#[test]
fn first_reading_is_not_a_change() {
    let mut st = NetState::default();
    let c = st.apply(look("1.2.3.4", "1.2.3.4"), &Geo, "h1", "h2", NOW);
    assert!(!c.net.changed && c.change.is_none() && c.hist.is_none());
    assert!(c.geo_invalidate);
    assert_eq!(c.run_checks.as_deref(), Some("1.2.3.4")); // first known address
    assert_eq!(c.egress, ("1.2.3.4".into(), "DE".into()));
    // Same IP again: nothing to do, no re-check.
    let c = st.apply(look("1.2.3.4", "1.2.3.4"), &Geo, "h1", "h2", NOW);
    assert!(!c.net.changed && !c.geo_invalidate && c.run_checks.is_none());
}

#[test]
fn change_detection_history_and_failures() {
    let mut st = NetState::default();
    st.apply(look("1.1.1.1", "Error"), &Geo, "h1", "h2", NOW);
    // A failed lookup is not a change and keeps the last good IP.
    let c = st.apply(look("Error", "Error"), &Geo, "h1", "h2", NOW);
    assert!(!c.net.changed && c.run_checks.is_none() && !c.geo_invalidate);
    assert_eq!(c.egress.0, "Error"); // authority still revoked by the shell
    assert_eq!(st.ip.as_deref(), Some("1.1.1.1"));
    assert_eq!(st.code, "DE");
    assert_eq!(st.checks_target().as_deref(), Some("1.1.1.1"));

    let c = st.apply(look("2.2.2.2", "Error"), &Geo, "h1", "h2", NOW);
    assert!(c.net.changed);
    let ch = c.change.unwrap();
    assert_eq!(ch.log_line(), "[2026-12-16 09:00:00] 1.1.1.1 -> 2.2.2.2\n");
    assert_eq!(ch.toast(), ("IP Changed", "1.1.1.1 -> 2.2.2.2".into()));
    assert_eq!(
        c.hist.unwrap().items,
        vec![HistItem {
            at: "2026-12-16 09:00:00".into(),
            ip: "2.2.2.2".into()
        }]
    );
    assert_eq!(c.run_checks.as_deref(), Some("2.2.2.2"));

    for n in 3..=20 {
        st.apply(look(&format!("10.0.0.{n}"), "Error"), &Geo, "h1", "h2", NOW);
    }
    assert_eq!(st.hist.len(), HIST_MAX);
    assert_eq!(st.hist.front().unwrap().1, "10.0.0.11"); // oldest dropped first
    assert_eq!(st.hist.back().unwrap().1, "10.0.0.20");
}

#[test]
fn vpn_flag_and_ip2_label_not_borrowed() {
    let mut st = NetState::default();
    // Paths disagree -> VPN; ip2 must NOT inherit the primary's DE label.
    let n = st
        .apply(look("1.2.3.4", "5.6.7.8"), &Geo, "h1", "h2", NOW)
        .net;
    assert!(n.vpn);
    assert_eq!(
        (n.country.as_str(), n.code2.as_str(), n.country2.as_str()),
        ("Germany", "IR", "Iran")
    );
    let n = st
        .apply(look("1.2.3.4", "8.8.4.4"), &Geo, "h1", "h2", NOW)
        .net;
    assert_eq!((n.code2.as_str(), n.country2.as_str()), ("?", "?"));
    // Same address on both paths -> same country, no VPN.
    let n = st
        .apply(look("1.2.3.4", "1.2.3.4"), &Geo, "h1", "h2", NOW)
        .net;
    assert!(!n.vpn);
    assert_eq!(n.code2, "DE");
    // One path failed -> no VPN claim.
    assert!(
        !st.apply(look("1.2.3.4", "Error"), &Geo, "h1", "h2", NOW)
            .net
            .vpn
    );
}

#[test]
fn net_message_json_shape() {
    let mut st = NetState::default();
    let c = st.apply(look("1.2.3.4", "1.2.3.4"), &Geo, "4.2.2.4", "8.8.8.8", NOW);
    let v = serde_json::to_value(&c.net).unwrap();
    let keys: Vec<&str> = v.as_object().unwrap().keys().map(String::as_str).collect();
    assert_eq!(
        keys,
        [
            "ip", "ip2", "local", "gw", "flag", "country", "code", "flag2", "country2", "code2",
            "isp", "vpn", "changed", "ping1", "ping2", "loss1", "loss2", "ping1_ms", "ping2_ms",
            "host1", "host2", "clock"
        ]
    );
    assert_eq!(v["ping1_ms"], json!(12));
    assert_eq!(v["ping2_ms"], Value::Null);
    assert_eq!(v["clock"], json!("9:00:00 am"));
    assert_eq!(
        serde_json::to_value(&c.tehran).unwrap(),
        json!({"time": "12:30 pm"})
    );
    assert_eq!(st.p1, "12ms");
}

#[test]
fn checks_flow_and_shapes() {
    let f = Fake::with(&[
        (
            VPN,
            json!({"status": "success", "as": "AS1", "isp": "", "org": "OrgCo", "proxy": true, "hosting": false, "countryCode": "DE"}),
        ),
        (HOST, json!({"hostname": "", "city": "Berlin"})),
        (
            &dns_url("8.8.8.8"),
            json!({"status": "success", "countryCode": "US", "country": "United States"}),
        ),
    ]);
    let m = checks_once(&f, &Geo, "1.2.3.4", "100ms", 2, || vec!["8.8.8.8".into()]);
    assert_eq!(
        serde_json::to_value(&m).unwrap(),
        json!({"asn": "AS1", "isp": "OrgCo", "proxy": true, "hosting": false, "host": "",
               "dns": ["8.8.8.8 [US] United States"], "dns_leak": true, "score": 100 - 8 - 8 - 15})
    );
    // ip-api failed -> failed, and dns_servers never runs.
    let m = checks_once(&Fake::default(), &Geo, "1.2.3.4", "1ms", 0, || {
        panic!("must not probe DNS")
    });
    assert_eq!(serde_json::to_value(&m).unwrap(), json!({"failed": true}));
    assert_eq!(
        serde_json::to_value(ChecksMsg::LOADING).unwrap(),
        json!({"loading": true})
    );
    let h = HistMsg {
        items: vec![HistItem {
            at: "a".into(),
            ip: "b".into(),
        }],
    };
    assert_eq!(
        serde_json::to_value(&h).unwrap(),
        json!({"items": [{"at": "a", "ip": "b"}]})
    );
}

struct P;
impl Probes for P {
    fn ping(&self, h: &str) -> (String, u32) {
        if h == "boom" {
            panic!("probe died")
        } else {
            ("7ms".into(), 0)
        }
    }
    fn local_ip(&self) -> String {
        "192.168.1.5".into()
    }
    fn gateway(&self) -> String {
        "192.168.1.1".into()
    }
}

#[test]
fn gather_joins_six_and_survives_a_dead_worker() {
    let f = Fake::with(&[
        (MYIP, json!({"YourFuckingIPAddress": "1.2.3.4"})),
        (RF_URL, json!({"ip": "1.2.3.4"})),
    ]);
    let l = gather(&f, &P, "a", "boom");
    assert_eq!(l.ip.ip, "1.2.3.4");
    assert_eq!(l.ip2, "1.2.3.4");
    assert_eq!(l.p1, ("7ms".into(), 0));
    assert_eq!(l.p2, ("?".into(), 100));
    assert_eq!(
        (l.local.as_str(), l.gw.as_str()),
        ("192.168.1.5", "192.168.1.1")
    );
}

/// The plain-http runflare answer is display-only: it never decides the egress.
#[test]
fn plain_http_ip2_never_sets_egress() {
    assert!(
        RF_URL.starts_with("http://"),
        "revisit if runflare moves to https"
    );
    let mut st = NetState::default();
    let c = st.apply(look("1.2.3.4", "5.6.7.8"), &Geo, "h1", "h2", NOW);
    assert_eq!(c.egress.0, "1.2.3.4");
    // Spoofed ip2 alone (primary failed) must not become the egress address.
    let c = st.apply(look("Error", "5.6.7.8"), &Geo, "h1", "h2", NOW);
    assert_ne!(c.egress.0, "5.6.7.8");
}

/// A server streaming far more than MAX_BODY yields None, not a huge String.
#[test]
fn oversized_body_is_capped() {
    use std::io::{Read, Write};
    let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
    let port = l.local_addr().unwrap().port();
    let t = std::thread::spawn(move || {
        let (mut c, _) = l.accept().unwrap();
        let mut buf = [0u8; 1024];
        let _ = c.read(&mut buf);
        let _ = c.write_all(
            b"HTTP/1.1 200 OK
Connection: close

",
        );
        let chunk = vec![b'a'; 16 * 1024];
        for _ in 0..16 {
            if c.write_all(&chunk).is_err() {
                break;
            }
        }
    });
    let h = UreqHttp::new();
    assert_eq!(h.get_text(&format!("http://127.0.0.1:{port}/"), 5), None);
    t.join().unwrap();
}

/// A kept-alive connection would keep describing the DNS from before a change.
#[test]
fn fresh_client_opens_a_new_connection_each_time() {
    use std::io::{Read as _, Write as _};
    let connections = |client: UreqHttp| {
        let server = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let url = format!("http://{}/", server.local_addr().unwrap());
        let count = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let seen = count.clone();
        std::thread::spawn(move || {
            for conn in server.incoming() {
                let mut conn = conn.unwrap();
                seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                std::thread::spawn(move || {
                    let mut buf = [0; 2048];
                    while conn.read(&mut buf).is_ok_and(|n| n > 0) {
                        let _ = conn.write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\nok");
                    }
                });
            }
        });
        for _ in 0..2 {
            assert_eq!(client.get_text(&url, 5).as_deref(), Some("ok"));
        }
        count.load(std::sync::atomic::Ordering::SeqCst)
    };
    assert_eq!(connections(UreqHttp::new()), 1);
    assert_eq!(connections(UreqHttp::fresh()), 2);
}
