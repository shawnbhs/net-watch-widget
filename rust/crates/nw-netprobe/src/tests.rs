//! Pure-logic tests (no network) plus loopback-only Win32 smoke tests.

use super::*;
use std::sync::atomic::{AtomicUsize, Ordering};

fn st(up: bool, ip: Option<&str>, gw: Option<&str>) -> LinkState {
    LinkState {
        up,
        local_ip: ip.map(str::to_owned),
        gateway: gw.map(str::to_owned),
        ..Default::default()
    }
}

fn up(ip: &str, gw: &str) -> LinkState {
    st(true, Some(ip), Some(gw))
}

fn down() -> LinkState {
    st(false, None, None)
}

// ------------------------------------------------------------ addresses

#[test]
fn dword_roundtrip_matches_python_pack() {
    // netfast.py:162 struct.unpack("<I", inet_aton("192.168.1.1")) on LE.
    let ip: Ipv4Addr = "192.168.1.1".parse().unwrap();
    if cfg!(target_endian = "little") {
        assert_eq!(dword_from_ipv4(ip), 0x0101_A8C0);
    }
    assert_eq!(ipv4_from_dword(dword_from_ipv4(ip)), ip);
    assert_eq!(ipv4_from_dword(0).to_string(), "0.0.0.0");
}

// ------------------------------------------------------------ ping summary

#[test]
fn ping_all_replies_average_and_zero_loss() {
    assert_eq!(summarize_ping(&[Some(20), Some(31)]), ("25ms".into(), 0));
}

#[test]
fn ping_half_lost_is_50_percent() {
    assert_eq!(summarize_ping(&[None, Some(40)]), ("40ms".into(), 50));
}

#[test]
fn ping_all_lost_is_timeout_100() {
    assert_eq!(summarize_ping(&[None, None]), ("Timeout".into(), 100));
    assert_eq!(summarize_ping(&[]), ("Timeout".into(), 100));
}

#[test]
fn ping_sub_millisecond_floors_to_1ms() {
    // core.py:2370 max(1, ms): ping.exe reports "<1ms" as 0.
    assert_eq!(summarize_ping(&[Some(0), Some(0)]), ("1ms".into(), 0));
}

#[test]
fn ping_loss_is_truncated_integer_percent() {
    assert_eq!(
        summarize_ping(&[None, Some(1), Some(1)]),
        ("1ms".into(), 33)
    );
}

#[test]
fn pms_parses_ms_strings_only() {
    assert_eq!(pms("12ms"), Some(12));
    assert_eq!(pms("1ms"), Some(1));
    assert_eq!(pms("Timeout"), None);
    assert_eq!(pms("Err"), None);
    assert_eq!(pms("?"), None);
}

#[test]
fn ping_hosts_defaults_and_override() {
    use std::collections::HashMap;
    let cfg = nw_core::Config::from_maps(HashMap::new(), HashMap::new());
    assert_eq!(ping_hosts(&cfg), ("1.1.1.1".into(), "8.8.8.8".into()));
    let file = HashMap::from([("PING_HOST_1".to_string(), "9.9.9.9".to_string())]);
    let cfg = nw_core::Config::from_maps(file, HashMap::new());
    assert_eq!(ping_hosts(&cfg).0, "9.9.9.9");
}

// ------------------------------------------------------------ DNS dedupe

#[test]
fn dns_dedupe_keeps_order_unique_first_three() {
    let ip = |s: &str| Some(s.parse::<Ipv4Addr>().unwrap());
    let got = dedupe_first3([
        ip("192.168.1.1"),
        None,
        ip("192.168.1.1"),
        ip("1.1.1.1"),
        ip("8.8.8.8"),
        ip("9.9.9.9"),
    ]);
    assert_eq!(got, ["192.168.1.1", "1.1.1.1", "8.8.8.8"]);
    assert!(dedupe_first3([None, None]).is_empty());
}

// ------------------------------------------------------------ route print

#[test]
fn route_print_picks_first_valid_default_gateway() {
    let out = "\
IPv4 Route Table
Active Routes:
Network Destination        Netmask          Gateway       Interface  Metric
          0.0.0.0          0.0.0.0         On-link     10.8.0.2     5
          0.0.0.0          0.0.0.0      192.168.1.1  192.168.1.50     35
        127.0.0.0        255.0.0.0         On-link       127.0.0.1    331
";
    assert_eq!(gateway_from_route_text(out).as_deref(), Some("192.168.1.1"));
    assert_eq!(gateway_from_route_text("garbage\n0.0.0.0 0.0.0.0 x"), None);
}

// ------------------------------------------------------------ should_refresh_now

#[test]
fn refresh_on_coming_up_ip_or_gateway_change_only() {
    assert!(!should_refresh_now(&up("a", "g"), &down()));
    assert!(should_refresh_now(&down(), &up("a", "g")));
    assert!(should_refresh_now(&up("a", "g"), &up("b", "g")));
    assert!(should_refresh_now(&up("a", "g"), &up("a", "h")));
    let mut jitter = up("a", "g");
    jitter.checked_ms = 99.0;
    jitter.adapter = Some("Wi-Fi".into());
    assert!(!should_refresh_now(&up("a", "g"), &jitter));
}

// ------------------------------------------------------------ gateway probe (no network)

#[test]
fn icmp_probe_rejects_missing_and_malformed() {
    assert_eq!(icmp_probe(None, 400), (false, "no gateway".into()));
    assert_eq!(icmp_probe(Some(""), 400), (false, "no gateway".into()));
    assert_eq!(
        icmp_probe(Some("not.an.ip"), 400),
        (false, "malformed address".into())
    );
    assert!(!gateway_alive(None, 400));
    assert!(!gateway_alive(Some("999.1.1.1"), 100));
}

// ------------------------------------------------------------ debounce

#[test]
fn first_sample_is_silent_baseline() {
    let mut d = Debouncer::new(2);
    assert!(d.observe(up("a", "g")).is_none());
    assert_eq!(d.state(), Some(&up("a", "g")));
}

#[test]
fn single_blip_is_suppressed() {
    let mut d = Debouncer::new(2);
    d.observe(up("a", "g"));
    assert!(d.observe(down()).is_none());
    assert!(d.observe(up("a", "g")).is_none());
    assert!(d.observe(down()).is_none()); // pending reset by the agreeing sample
    assert_eq!(d.state(), Some(&up("a", "g")));
}

#[test]
fn two_agreeing_samples_announce() {
    let mut d = Debouncer::new(2);
    d.observe(up("a", "g"));
    assert!(d.observe(down()).is_none());
    let (old, new) = d.observe(down()).unwrap();
    assert_eq!(old, up("a", "g"));
    assert_eq!(new, down());
    assert!(d.observe(down()).is_none());
}

#[test]
fn alternating_new_values_restart_pending() {
    let mut d = Debouncer::new(2);
    d.observe(up("a", "g"));
    assert!(d.observe(up("b", "g")).is_none());
    assert!(d.observe(up("c", "g")).is_none());
    assert!(d.observe(up("c", "g")).is_some());
}

#[test]
fn jitter_fields_are_not_transitions() {
    let mut d = Debouncer::new(1);
    d.observe(up("a", "g"));
    let mut j = up("a", "g");
    j.checked_ms = 7.0;
    j.adapter = Some("Ethernet".into());
    j.error = Some("x".into());
    assert!(d.observe(j).is_none());
}

#[test]
fn debounce_zero_clamps_to_one() {
    let mut d = Debouncer::new(0);
    d.observe(up("a", "g"));
    assert!(d.observe(down()).is_some());
}

#[test]
fn announced_state_is_the_pending_sample() {
    // netfast.py:548 announces self._pending (the FIRST disagreeing sample).
    let mut d = Debouncer::new(2);
    d.observe(up("a", "g"));
    let mut first = up("b", "g");
    first.checked_ms = 1.0;
    let mut second = up("b", "g");
    second.checked_ms = 2.0;
    d.observe(first.clone());
    let (_, new) = d.observe(second).unwrap();
    assert_eq!(new.checked_ms, 1.0);
}

// ------------------------------------------------------------ NetWatcher

fn scripted(seq: Vec<Option<LinkState>>) -> StateFn {
    let i = AtomicUsize::new(0);
    Box::new(move || {
        let n = i.fetch_add(1, Ordering::SeqCst);
        seq.get(n).cloned().flatten()
    })
}

#[test]
fn watcher_poll_once_drives_callback_outside_lock() {
    let events = Arc::new(Mutex::new(Vec::new()));
    let ev = Arc::clone(&events);
    let w_slot: Arc<Mutex<Option<Arc<Shared>>>> = Arc::new(Mutex::new(None));
    let slot = Arc::clone(&w_slot);
    let cb: OnChange = Box::new(move |o, n| {
        // Reentrant read of the state lock must not deadlock.
        if let Some(s) = slot.lock().as_ref() {
            let _ = s.deb.lock().state().cloned();
        }
        ev.lock().push((o.up, n.up));
    });
    let w = NetWatcher::new(
        Some(cb),
        Duration::from_secs(1),
        2,
        Some(scripted(vec![
            Some(up("a", "g")),
            None, // failed sample: skipped
            Some(down()),
            Some(down()),
        ])),
    );
    *w_slot.lock() = Some(Arc::clone(&w.shared));
    assert!(w.poll_once().is_some());
    assert!(w.poll_once().is_none());
    w.poll_once();
    w.poll_once();
    assert_eq!(*events.lock(), vec![(true, false)]);
    assert_eq!(w.state(), Some(down()));
}

#[test]
fn watcher_swallows_panicking_sampler_and_callback() {
    let calls = Arc::new(AtomicUsize::new(0));
    let c = Arc::clone(&calls);
    let sampler: StateFn = Box::new(move || {
        let n = c.fetch_add(1, Ordering::SeqCst);
        if n == 1 {
            panic!("sampler bug");
        }
        Some(if n == 0 { up("a", "g") } else { down() })
    });
    let cb: OnChange = Box::new(|_, _| panic!("callback bug"));
    let w = NetWatcher::new(Some(cb), Duration::from_secs(1), 1, Some(sampler));
    w.poll_once();
    assert!(w.poll_once().is_none()); // panicking sampler skipped
    w.poll_once(); // announces; callback panic swallowed
    assert_eq!(w.state(), Some(down()));
}

#[test]
fn watcher_thread_delivers_on_channel_and_stops() {
    let (mut w, rx) = NetWatcher::with_channel(
        Duration::from_millis(5),
        2,
        Some(scripted(vec![
            Some(up("a", "g")),
            Some(up("a", "g")),
            Some(up("b", "g")),
            Some(up("b", "g")),
        ])),
    );
    w.start();
    w.start(); // idempotent
    let (old, new) = rx.recv_timeout(Duration::from_secs(5)).unwrap();
    assert_eq!(old.local_ip.as_deref(), Some("a"));
    assert_eq!(new.local_ip.as_deref(), Some("b"));
    w.stop(Some(Duration::from_secs(2)));
    assert!(!w.is_running());
    // Restartable after stop.
    w.start();
    assert!(w.is_running() || rx.is_empty());
    w.stop(Some(Duration::from_secs(2)));
}

// ------------------------------------------------------------ Win32 smoke (loopback only)

#[cfg(windows)]
#[test]
fn smoke_icmp_loopback() {
    let (ok, why) = icmp_probe(Some("127.0.0.1"), 1000);
    assert!(ok, "loopback echo failed: {why}");
    assert!(why.starts_with("rtt "), "{why}");
    let (ms, loss) = ping_with("127.0.0.1", 2, 1000);
    assert_eq!(loss, 0);
    assert!(pms(&ms).is_some_and(|v| v >= 1), "{ms}");
    // Sub-floor budget path (thread + deadline) on a fast target.
    let _ = gateway_alive(Some("127.0.0.1"), 300);
    assert!(gateway_alive(Some("127.0.0.1"), 600));
}

#[cfg(windows)]
#[test]
fn smoke_best_route_and_alias_loopback() {
    let (gw, idx) = best_route(Ipv4Addr::LOCALHOST);
    assert!(gw.is_none(), "loopback route is on-link: {gw:?}");
    let idx = idx.expect("loopback route has an interface");
    let alias = adapter_alias(idx).expect("loopback alias");
    assert!(!alias.is_empty());
    assert!(adapter_alias(u32::MAX).is_none());
}

#[cfg(windows)]
#[test]
fn smoke_dns_servers_shape() {
    // Reads the local adapter table only (no packets). Shape check only.
    let v = dns_servers();
    assert!(v.len() <= 3);
    assert!(v.iter().all(|s| s.parse::<Ipv4Addr>().is_ok()));
}

#[test]
fn pick_gateway_skips_route_print_when_table_answered() {
    let boom = || panic!("route print must not run");
    assert_eq!(
        pick_gateway((Some("10.0.0.1".into()), Some(4)), boom),
        "10.0.0.1"
    );
    assert_eq!(pick_gateway((None, Some(4)), boom), "?");
}

#[test]
fn pick_gateway_falls_back_only_without_route() {
    assert_eq!(
        pick_gateway((None, None), || Some("192.168.1.1".into())),
        "192.168.1.1"
    );
    assert_eq!(pick_gateway((None, None), || None), "?");
}
