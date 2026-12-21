use super::*;
use nw_ui_state::fixtures;
use serde_json::json;

const NOW: f64 = 1_000_000.0;

fn fx(name: &str) -> UiState {
    fixtures::by_name(name, NOW).expect(name)
}

#[test]
fn surface_table() {
    let mut s = fx("full");
    assert_eq!(surface(&s), Surface::Rest);
    s.moving = true;
    assert_eq!(surface(&s), Surface::Flat);
    s.scale = 0.6;
    assert_eq!(surface(&s), Surface::Solo, "solo wins over flat");
    assert_eq!(surface(&fx("scale_60_solo")), Surface::Solo);
    assert_eq!(surface(&fx("scale_160_resize_band")), Surface::Rest);
}

#[test]
fn rise_only_during_intro() {
    assert_eq!(rise(&fx("full"), NOW, rise_ms::IP), None);
    let b = fx("booting_empty");
    assert_eq!(rise(&b, NOW, 40), Some(Duration::from_millis(40)));
    assert_eq!(rise(&b, NOW + 900.0, 40), None);
    assert_eq!(
        [
            rise_ms::IP,
            rise_ms::RF,
            rise_ms::LAN,
            rise_ms::PING,
            rise_ms::HW,
            rise_ms::TZ,
            rise_ms::CHECKS
        ],
        [40, 55, 70, 85, 100, 115, 160]
    );
}

#[test]
fn net_texts_and_copy() {
    let s = fx("full");
    assert_eq!(net_text(&s.sc.net, "ip"), "203.0.113.47");
    assert_eq!(net_text(&s.sc.net, "country2"), "Germany");
    assert_eq!(net_text(&Value::Null, "ip"), "\u{2026}");
    assert_eq!(net_text(&json!({"ip": null}), "ip"), "\u{2026}");
    assert_eq!(
        copy_action(&s.sc.net, "ip2"),
        Action::Copy("198.51.100.23".into())
    );
    assert_eq!(copy_action(&s.sc.net, "ping1"), Action::Copy("23ms".into()));
    assert_eq!(copy_action(&Value::Null, "ip"), Action::Copy(String::new()));
    let mut st = UiState::default();
    assert_eq!(
        st.reduce_action(&copy_action(&Value::Null, "ip"), 0.0),
        None,
        "placeholder copy is dropped"
    );
    assert_eq!(
        st.reduce_action(&copy_action(&s.sc.net, "local"), 0.0),
        Some(json!({"cmd": "copy", "text": "192.168.1.34"}))
    );
}

#[test]
fn ping_targets() {
    let s = fx("full");
    assert_eq!(
        ping_view(&s.sc.net, 1),
        PingView {
            host: "1.1.1.1".into(),
            ms: "23ms".into(),
            ms_tone: Tone::Good,
            loss: "0% loss".into(),
            loss_tone: Tone::Muted,
        }
    );
    let empty = ping_view(&Value::Null, 2);
    assert_eq!(
        (empty.host.as_str(), empty.ms.as_str(), empty.loss.as_str()),
        ("8.8.8.8", "\u{2014}", "\u{2014}")
    );
    assert_eq!(empty.ms_tone, Tone::Faint);
    let net = json!({"host1": "", "ping1": "250 ms", "loss1": 50,
        "host2": "9.9.9.9", "ping2": "95ms", "loss2": 0});
    let a = ping_view(&net, 1);
    assert_eq!(a.host, "1.1.1.1", "empty host falls back");
    assert_eq!(
        (a.ms_tone, a.loss.as_str(), a.loss_tone),
        (Tone::Bad, "50% loss", Tone::Bad)
    );
    let b = ping_view(&net, 2);
    assert_eq!((b.host.as_str(), b.ms_tone), ("9.9.9.9", Tone::Warn));
}

#[test]
fn hw_rows() {
    let hw = json!({"cpu": 37.5, "ram": 71.49, "gpu": null, "gpu_raw": "n/a"});
    assert_eq!(hw_value(&hw, "cpu", None), ("38%".into(), Some(37.5)));
    assert_eq!(hw_value(&hw, "ram", None), ("71%".into(), Some(71.49)));
    assert_eq!(hw_value(&hw, "gpu", Some("gpu_raw")), ("n/a".into(), None));
    assert_eq!(
        hw_value(&Value::Null, "gpu", Some("gpu_raw")),
        ("\u{2014}".into(), None)
    );
    assert_eq!(
        hw_value(&Value::Null, "cpu", None),
        ("\u{2014}".into(), None)
    );
    let full = fx("full");
    assert_eq!(hw_value(&full.sc.hw, "gpu", Some("gpu_raw")).0, "12%");
}

#[test]
fn timezone_lines() {
    let s = fx("full");
    assert_eq!(tz_line(&s.sc.tz), "W. Europe Standard Time");
    assert_eq!(
        tz_match_line(&s.sc.tz, &s.sc.net),
        ("TZ matches IP (DE)".into(), Tone::Muted)
    );
    let ir = fx("ai_off_iran");
    assert_eq!(tz_line(&ir.sc.tz), "\u{26a0} W. Europe Standard Time");
    assert_eq!(
        tz_match_line(&ir.sc.tz, &ir.sc.net),
        ("\u{26a0} TZ=DE \u{2260} IP=IR".into(), Tone::Warn)
    );
    let b = fx("booting_empty");
    assert_eq!(tz_line(&b.sc.tz), "checking\u{2026}");
    assert_eq!(
        tz_match_line(&b.sc.tz, &b.sc.net),
        ("\u{2026}".into(), Tone::Faint)
    );
}

#[test]
fn checks_done_view() {
    let v = checks_view(&fx("full").sc.checks, false);
    assert_eq!(
        v.left,
        vec![
            ("ASN", "AS64500".to_string(), None),
            ("ISP", "Example Transit GmbH".to_string(), None),
            ("Proxy / VPN", "Clean".to_string(), Some(Tone::Good)),
            ("Datacenter", "Datacenter".to_string(), Some(Tone::Warn)),
        ]
    );
    assert_eq!(
        v.right,
        vec![
            ("Hostname", "vpn-exit-1.example.com".to_string(), None),
            (
                "DNS",
                "192.0.2.53 Germany | 10.0.0.1 (private)".to_string(),
                Some(Tone::Good)
            ),
            ("Score", "82/100".to_string(), Some(Tone::Good)),
        ]
    );
    assert!(!v.loading && !v.failed);
}

#[test]
fn checks_states() {
    let dashes = |v: &ChecksView| {
        v.left
            .iter()
            .chain(&v.right)
            .all(|(_, val, _)| val == "\u{2014}")
    };
    let l = checks_view(&fx("ai_wait_checks_loading_net_busy").sc.checks, false);
    assert!(l.loading && !l.failed && dashes(&l));
    assert_eq!(l.left[2].2, Some(Tone::Faint));
    assert_eq!(l.left[0].2, None, "plain cells keep the default ink");
    let f = checks_view(&fx("checks_failed").sc.checks, false);
    assert!(f.failed && !f.loading && dashes(&f));
    let e = checks_view(&Value::Null, false);
    assert!(!e.failed && !e.loading && dashes(&e));
    let cl = checks_view(&fx("checks_failed").sc.checks, true);
    assert!(
        !cl.failed && !cl.loading && dashes(&cl),
        "cleared hides everything"
    );
    let leak = checks_view(
        &json!({"dns": ["a", "b"], "dns_leak": true, "score": 40, "proxy": true, "asn": ""}),
        false,
    );
    assert_eq!(
        leak.right[1],
        ("DNS", "LEAK: a | b".into(), Some(Tone::Bad))
    );
    assert_eq!(leak.right[2], ("Score", "40/100".into(), Some(Tone::Warn)));
    assert_eq!(
        leak.left[2],
        ("Proxy / VPN", "Proxy".into(), Some(Tone::Bad))
    );
    assert_eq!(leak.left[0].1, "\u{2014}", "empty asn shows a dash");
    let bare = checks_view(&json!({"dns": [], "score": null, "hosting": false}), false);
    assert_eq!(bare.right[1], ("DNS", "\u{2014}".into(), Some(Tone::Good)));
    assert_eq!(
        bare.right[2],
        ("Score", "\u{2014}".into(), Some(Tone::Faint))
    );
    assert_eq!(
        bare.left[3],
        ("Datacenter", "Residential".into(), Some(Tone::Good))
    );
    assert_eq!(
        checks_view(&json!({"score": 10}), false).right[2].2,
        Some(Tone::Bad)
    );
}

#[test]
fn hostname_empty_shows_dash() {
    for h in ["", "  "] {
        let c = serde_json::json!({"host": h, "asn": "AS1"});
        assert_eq!(checks_view(&c, false).right[0].1, "\u{2014}");
    }
}

#[test]
fn lookup_pills() {
    let ip = "203.0.113.47";
    let want = [
        ("BGP", "https://bgpview.io/ip/203.0.113.47"),
        (
            "IPQS",
            "https://ipqualityscore.com/free-ip-lookup-proxy-vpn-test/lookup/203.0.113.47",
        ),
        ("Scam", "https://scamalytics.com/ip/203.0.113.47"),
        ("bgp.he", "https://bgp.he.net/ip/203.0.113.47#_bgpmap"),
        ("Ping", "https://ping.pe/203.0.113.47"),
    ];
    for (name, (wn, url)) in LOOKUPS.iter().zip(want) {
        assert_eq!(*name, wn);
        assert_eq!(
            lookup_pill(name, Some(ip)),
            (
                format!("Open {name} for {ip}"),
                Some(Action::OpenUrl(url.into()))
            )
        );
    }
    assert_eq!(lookup_url("nope", ip), None);
    assert_eq!(
        lookup_pill("BGP", None),
        ("Waiting for a public IP".into(), None)
    );
    assert_eq!(checks_ip(&fx("full").sc.net).as_deref(), Some(ip));
    assert_eq!(checks_ip(&Value::Null), None);
    assert_eq!(checks_ip(&json!({"ip": "?"})), None);
    assert_eq!(checks_ip(&json!({"ip": "Error"})), None);
    assert_eq!(checks_ip(&json!({"ip": ""})), None);
    assert_eq!(
        checks_ip(&json!({"ip": "\u{2026}"})).as_deref(),
        Some("\u{2026}")
    );
    assert_eq!(checks_ip(&fx("booting_empty").sc.net), None);
    let mut st = UiState::default();
    assert_eq!(
        st.reduce_action(&Action::OpenUrl("https://ping.pe/1".into()), 0.0),
        Some(json!({"cmd": "open", "url": "https://ping.pe/1"}))
    );
}

#[test]
fn run_and_clear() {
    let mut st = fx("checks_failed");
    assert_eq!(st.reduce_action(&clear_action(), 0.0), None, "never sent");
    assert!(st.flag(CHECKS_CLEARED));
    assert_eq!(
        checks_view(&st.sc.checks, st.flag(CHECKS_CLEARED)),
        checks_view(&Value::Null, false)
    );
    let sent: Vec<_> = run_actions()
        .iter()
        .filter_map(|a| st.reduce_action(a, 0.0))
        .collect();
    assert_eq!(sent, vec![json!({"cmd": "checks"})]);
    assert!(!st.flag(CHECKS_CLEARED));
}

#[test]
fn alerts() {
    let s = fx("ip_changed");
    let (on, title) = alert(&s.ip_changed, "IP address", NOW);
    assert!(on);
    assert_eq!(
        title.as_deref(),
        Some("IP address changed \u{2014} was 203.0.113.47")
    );
    let (rf_on, rf_title) = alert(&s.rf_changed, "Runflare exit", NOW);
    assert!(!rf_on && rf_title.is_none());
    assert!(!alert(&s.ip_changed, "IP address", NOW + 60_000.0).0);
}

#[test]
fn tones_map_to_theme() {
    let t = Theme::default();
    for (tone, want) in [
        (Tone::Good, t.good),
        (Tone::Warn, t.warn),
        (Tone::Bad, t.bad),
        (Tone::Muted, t.muted),
        (Tone::Faint, t.faint),
        (Tone::Ink, t.ink),
        (Tone::Ink2, t.ink_2),
    ] {
        assert_eq!(tone_rgba(&t, tone), want);
    }
}
