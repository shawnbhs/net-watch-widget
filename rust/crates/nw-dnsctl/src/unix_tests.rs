use super::*;
use crate::LinkDns;
use std::sync::Mutex;
use std::time::Duration;

type Answer = (&'static str, i32, &'static str, &'static str);

/// Fake launcher: first matching argv substring wins; unknown = "not found".
#[derive(Default)]
struct Fake {
    answers: Vec<Answer>,
    calls: Mutex<Vec<Vec<String>>>,
}

impl CmdRunner for Fake {
    fn run(&self, argv: &[String], _t: Duration) -> RunOut {
        self.calls.lock().unwrap().push(argv.to_vec());
        let line = argv.join(" ");
        let hit = self.answers.iter().find(|a| line.contains(a.0));
        let (rc, o, e) = hit.map_or((-1, "", ""), |a| (a.1, a.2, a.3));
        RunOut {
            rc,
            stdout: o.into(),
            stderr: e.into(),
        }
    }
}

impl Fake {
    fn new(answers: Vec<Answer>) -> Self {
        Self {
            answers,
            ..Self::default()
        }
    }

    fn elevations(&self) -> Vec<String> {
        let c = self.calls.lock().unwrap();
        c.iter()
            .filter(|a| a[0] == PKEXEC || a[0] == OSASCRIPT)
            .map(|a| a.last().unwrap().clone())
            .collect()
    }
}

const UUID: &str = "11111111-2222-3333-4444-555555555555";

fn ip(s: &str) -> IpAddr {
    s.parse().unwrap()
}

fn target() -> Target {
    Target {
        servers: vec![ip("178.22.122.100"), ip("185.51.200.2")],
        doh: None,
    }
}

fn snap(id: &str, servers: &[&str], auto: bool) -> Snapshot {
    Snapshot {
        links: vec![LinkDns {
            id: id.into(),
            name: id.into(),
            servers: servers.iter().map(|s| ip(s)).collect(),
            auto,
            extra: false,
            ignore_auto: None,
        }],
        doh: None,
    }
}

fn nics(names: &[&str]) -> tempfile::TempDir {
    let d = tempfile::tempdir().unwrap();
    for n in names {
        std::fs::create_dir_all(d.path().join(n).join("device")).unwrap();
        std::fs::write(d.path().join(n).join("flags"), "0x1003\n").unwrap();
        std::fs::write(d.path().join(n).join("ifindex"), "2\n").unwrap();
    }
    d
}

const DEVICES: &str = "eth0:ethernet:connected:11111111-2222-3333-4444-555555555555\n\
tun0:tun:connected:99999999-2222-3333-4444-555555555555\n\
docker0:bridge:connected (externally):88888888-2222-3333-4444-555555555555\n\
wlan0:wifi:disconnected:";

const PROFILE: &str = "connection.id:Home\nipv4.dns:9.9.9.9,1.1.1.1\nipv4.ignore-auto-dns:yes\n\
ipv6.dns:\nipv6.ignore-auto-dns:no";

fn nm(mut answers: Vec<Answer>) -> Fake {
    answers.extend([
        ("RUNNING general", 0, "running", ""),
        ("device status", 0, DEVICES, ""),
        ("connection show uuid", 0, PROFILE, ""),
    ]);
    Fake::new(answers)
}

fn linux(f: Fake, sys: &tempfile::TempDir) -> UnixDns<Fake> {
    let mut b = UnixDns::new(vec!["vpn".into()], f, Platform::Linux);
    b.sys_net = sys.path().into();
    b.netif_dir = sys.path().join("netif");
    b
}

const ORDER: &str = "An asterisk (*) denotes that a network service is disabled.\n\
(1) Wi-Fi\n(Hardware Port: Wi-Fi, Device: en0)\n\n\
(2) Bob's \"LAN\"\n(Hardware Port: USB LAN, Device: en5)\n\n\
(3) Thunderbolt Bridge\n(Hardware Port: Thunderbolt Bridge, Device: bridge0)\n\n\
(4) Work VPN\n(Hardware Port: com.example.vpn, Device: )\n\n\
(*) Old\n(Hardware Port: Old, Device: en7)\n";

fn mac(mut answers: Vec<Answer>) -> UnixDns<Fake> {
    answers.extend([
        ("-listnetworkserviceorder", 0, ORDER, ""),
        ("ifconfig en", 0, "\tstatus: active", ""),
        (
            "-getdnsservers Wi-Fi",
            0,
            "There aren't any DNS Servers set on Wi-Fi.",
            "",
        ),
        ("-getdnsservers Bob", 0, "9.9.9.9", ""),
    ]);
    UnixDns::new(vec!["vpn".into()], Fake::new(answers), Platform::MacOs)
}

#[test]
fn nm_read_lists_only_connected_physical_links() {
    let sys = nics(&["eth0", "wlan0"]);
    let got = linux(nm(vec![]), &sys).read().unwrap();
    let mut want = snap(UUID, &["9.9.9.9", "1.1.1.1"], false);
    want.links[0].name = "Home".into();
    want.links[0].ignore_auto = Some((true, false));
    assert_eq!(got, want);
}

#[test]
fn nm_apply_uses_one_prompt_and_maps_exit_codes() {
    let sys = nics(&["eth0"]);
    let before = snap(UUID, &[], true);
    for (rc, want) in [
        (0, Change::Applied),
        (10, Change::RolledBack),
        (126, Change::NeedsAdmin),
        (127, Change::NeedsAdmin),
    ] {
        let b = linux(nm(vec![(PKEXEC, rc, "", "")]), &sys);
        assert_eq!(b.apply(&target(), &before, &[]), want);
        let e = b.runner.elevations();
        assert_eq!(e.len(), 1);
        assert!(
            e[0].contains("ipv4.dns '178.22.122.100,185.51.200.2' ipv4.ignore-auto-dns yes"),
            "{}",
            e[0]
        );
        assert!(e[0].contains("nmcli device reapply eth0"));
    }
    for rc in [1, 11, -1] {
        let b = linux(nm(vec![(PKEXEC, rc, "", "")]), &sys);
        assert!(matches!(
            b.apply(&target(), &before, &[]),
            Change::Failed(_)
        ));
    }
}

/// Servers set next to the DHCP ones are the user's own and must survive.
#[test]
fn nm_restore_keeps_extra_servers_next_to_dhcp() {
    let sys = nics(&["eth0"]);
    let profile = "connection.id:Home\nipv4.dns:10.0.0.53\nipv4.ignore-auto-dns:no\n\
ipv6.dns:\nipv6.ignore-auto-dns:no";
    let b = linux(
        nm(vec![
            (PKEXEC, 0, "", ""),
            ("connection show uuid", 0, profile, ""),
        ]),
        &sys,
    );
    let before = b.read().unwrap();
    assert!(before.links[0].auto && before.links[0].extra);
    b.restore(&before, &[]);
    b.auto(&before, &[]);
    let e = b.runner.elevations();
    assert!(e[0].contains("ipv4.dns '10.0.0.53' ipv4.ignore-auto-dns no"));
    assert!(e[1].contains("ipv4.dns '' ipv4.ignore-auto-dns no"));
}

/// Only IPv6 ignores the network's servers: IPv4 must stay on DHCP.
#[test]
fn nm_restore_keeps_each_family_as_it_was() {
    let sys = nics(&["eth0"]);
    let profile = "connection.id:Home\nipv4.dns:\nipv4.ignore-auto-dns:no\n\
ipv6.dns:\nipv6.ignore-auto-dns:yes";
    let b = linux(
        nm(vec![
            (PKEXEC, 0, "", ""),
            ("connection show uuid", 0, profile, ""),
            ("IP4.DNS device show", 0, "192.168.1.1", ""),
        ]),
        &sys,
    );
    let before = b.read().unwrap();
    assert!(before.links[0].auto && before.links[0].servers == [ip("192.168.1.1")]);
    b.restore(&before, &[]);
    b.auto(&before, &[]);
    let e = b.runner.elevations();
    assert!(
        e[0].contains("ipv4.dns '' ipv4.ignore-auto-dns no ipv6.dns '' ipv6.ignore-auto-dns yes")
    );
    assert!(e[1].contains("ipv6.dns '' ipv6.ignore-auto-dns no"));
}

#[test]
fn bad_input_never_prompts() {
    let sys = nics(&["eth0"]);
    let b = linux(nm(vec![]), &sys);
    let bad = snap("x; id", &[], true);
    assert!(matches!(b.apply(&target(), &bad, &[]), Change::Failed(_)));
    assert!(matches!(b.restore(&bad, &[]), Change::Failed(_)));
    assert!(matches!(
        b.auto(&Snapshot::default(), &[]),
        Change::Failed(_)
    ));
    let good = snap(UUID, &[], true);
    let mut t = target();
    t.doh = Some("https://example/dns-query".into());
    assert!(matches!(b.apply(&t, &good, &[]), Change::Unsupported(_)));
    t = target();
    t.servers.clear();
    assert!(matches!(b.apply(&t, &good, &[]), Change::Failed(_)));
    assert!(b.runner.elevations().is_empty());
}

#[test]
fn neither_manager_is_unsupported() {
    let sys = nics(&["eth0"]);
    let b = linux(Fake::default(), &sys);
    assert!(b.read().is_err());
    assert!(matches!(
        b.apply(&target(), &snap(UUID, &[], true), &[]),
        Change::Unsupported(_)
    ));
    assert!(b.runner.elevations().is_empty());
}

fn resolved() -> Fake {
    Fake::new(vec![
        ("resolvectl status", 0, "Global", ""),
        ("resolvectl dns eth0", 0, "Link 2 (eth0): 192.168.1.1", ""),
        (PKEXEC, 0, "", ""),
    ])
}

#[test]
fn resolved_read_apply_and_auto() {
    let sys = nics(&["eth0"]);
    let b = linux(resolved(), &sys);
    let before = b.read().unwrap();
    assert_eq!(before, snap("eth0", &["192.168.1.1"], false));
    assert_eq!(b.apply(&target(), &before, &[]), Change::Applied);
    assert_eq!(b.auto(&before, &[]), Change::Applied);
    let e = b.runner.elevations();
    assert!(e[0].contains("resolvectl dns eth0 178.22.122.100 185.51.200.2"));
    assert!(e[0].contains("resolvectl dns eth0 192.168.1.1"), "rollback");
    assert!(e[1].contains("resolvectl revert eth0"));
    assert!(
        b.caps()
            .note
            .unwrap()
            .contains("until the network reconnects")
    );
}

#[test]
fn resolved_refuses_a_networkd_managed_link() {
    let sys = nics(&["eth0"]);
    std::fs::create_dir_all(sys.path().join("netif")).unwrap();
    std::fs::write(sys.path().join("netif/2"), "ADMIN_STATE=configured\n").unwrap();
    let b = linux(resolved(), &sys);
    assert!(matches!(
        b.apply(&target(), &snap("eth0", &[], true), &[]),
        Change::Unsupported(_)
    ));
    assert!(b.runner.elevations().is_empty());
}

#[test]
fn mac_read_keeps_connected_hardware_services() {
    let got = mac(vec![]).read().unwrap();
    let names: Vec<_> = got.links.iter().map(|l| l.id.as_str()).collect();
    assert_eq!(names, ["Wi-Fi", "Bob's \"LAN\""]);
    assert!(got.links[0].auto && got.links[0].servers.is_empty());
    assert!(!got.links[1].auto);
}

#[test]
fn mac_apply_quotes_both_layers_and_reads_exit_status_from_stderr() {
    for (rc, err, want) in [
        (0, "", Change::Applied),
        (1, "0:9: execution error: x (1) y (10)", Change::RolledBack),
        (
            1,
            "execution error: User canceled. (-128)",
            Change::NeedsAdmin,
        ),
    ] {
        let b = mac(vec![(OSASCRIPT, rc, "", err)]);
        let before = snap("Bob's \"LAN\"", &[], true);
        assert_eq!(b.apply(&target(), &before, &[]), want);
        let src = &b.runner.elevations()[0];
        assert!(src.starts_with("do shell script \""));
        assert!(!src.contains('\n'));
        assert!(
            src.contains(r#"'Bob'\\''s \"LAN\"' 178.22.122.100 185.51.200.2"#),
            "{src}"
        );
        assert!(src.contains("Empty"), "rollback to DHCP");
    }
}

#[test]
fn caps_are_honest() {
    let c = mac(vec![]).caps();
    assert!(!c.doh && c.rules && c.note.is_some());
    let sys = nics(&["eth0"]);
    let b = linux(nm(vec![]), &sys);
    let c = b.caps();
    assert!(!c.doh && !c.rules && c.note.is_some());
    assert!(matches!(b.set_rules(&[]), Change::Unsupported(_)));
}

#[test]
fn mac_rules_reject_bad_domains_and_foreign_files_without_prompting() {
    fn fake_valid(s: &str) -> Option<String> {
        Some(s.to_lowercase())
    }
    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("corp.example"), "nameserver 10.9.9.9\n").unwrap();
    let mut b = mac(vec![(OSASCRIPT, 0, "", "")]);
    b.resolver_dir = dir.path().into();
    b.valid_domain = fake_valid;
    let rule = |d: &str| SiteRule {
        domain: d.into(),
        servers: vec![ip("10.0.0.53")],
    };
    // the file-name guard holds even if the validator lets these through
    for d in ["a;b", "../etc", ".hidden", "corp.example"] {
        assert!(matches!(b.set_rules(&[rule(d)]), Change::Failed(_)), "{d}");
    }
    assert!(b.runner.elevations().is_empty());
    assert_eq!(b.set_rules(&[rule("Ok.example")]), Change::Applied);
    assert!(b.runner.elevations()[0].contains("ok.example"));
}

/// Run generated scripts for real against stub tools and temp dirs only.
#[cfg(unix)]
mod shell {
    use super::*;
    use std::os::unix::fs::PermissionsExt;
    use std::path::Path;
    use std::process::Command;

    fn stub(dir: &Path, name: &str, body: &str) {
        let p = dir.join(name);
        std::fs::write(&p, format!("#!/bin/sh\n{body}\n")).unwrap();
        std::fs::set_permissions(&p, std::fs::Permissions::from_mode(0o755)).unwrap();
    }

    fn sh(script: &str, stubs: &Path) -> i32 {
        assert!(script.contains(PATH_LINE));
        let path = format!("PATH={}:/usr/bin:/bin\n", stubs.display());
        let s = script.replacen(PATH_LINE, &path, 1);
        let check = Command::new("/bin/sh").args(["-n", "-c", &s]).status();
        assert!(check.unwrap().success(), "sh -n:\n{s}");
        let run = Command::new("/bin/sh").args(["-c", &s]).status();
        run.unwrap().code().unwrap()
    }

    fn unwrap_osascript(src: &str) -> String {
        let body = src
            .strip_prefix("do shell script \"")
            .and_then(|s| s.strip_suffix("\" with administrator privileges"))
            .unwrap();
        let mut chars = body.chars();
        let mut out = String::new();
        while let Some(c) = chars.next() {
            out.push(match c {
                '\\' => match chars.next().unwrap() {
                    'n' => '\n',
                    other => other,
                },
                other => other,
            });
        }
        out
    }

    #[test]
    fn nm_script_rolls_back_on_failed_verify_and_midway_error() {
        let sys = nics(&["eth0"]);
        let b = linux(nm(vec![(PKEXEC, 0, "", "")]), &sys);
        b.apply(&target(), &snap(UUID, &["9.9.9.9"], false), &[]);
        let script = b.runner.elevations().remove(0);
        // (probe result, nmcli body, expected exit)
        for (probe, nmcli, want) in [
            (0, "exit 0", 0),
            (1, "exit 0", 10),
            (0, "case \"$*\" in *178.22*) exit 1;; esac", 10),
            (0, "case \"$*\" in *modify*) exit 1;; esac", 11),
        ] {
            let d = tempfile::tempdir().unwrap();
            let log = d.path().join("log");
            let old = "case \"$*\" in *'-g ipv4.dns '*) echo 9.9.9.9,1.1.1.1;; esac";
            let body = format!("echo \"$@\" >> {}\n{old}\n{nmcli}", log.display());
            stub(d.path(), "nmcli", &body);
            stub(d.path(), "resolvectl", "exit 0");
            stub(d.path(), "timeout", &format!("exit {probe}"));
            stub(d.path(), "sleep", "exit 0");
            assert_eq!(sh(&script, d.path()), want, "{nmcli}");
            let log = std::fs::read_to_string(log).unwrap();
            assert_eq!(log.contains("ipv4.dns 9.9.9.9,1.1.1.1"), want != 0, "{log}");
        }
    }

    // needs `timeout` and bash's /dev/udp; macOS has no `timeout`
    #[cfg(target_os = "linux")]
    #[test]
    fn linux_probe_speaks_real_dns() {
        for (answers, want) in [(1u8, true), (0, false)] {
            let sock = std::net::UdpSocket::bind("127.0.0.1:0").unwrap();
            sock.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
            let port = sock.local_addr().unwrap().port();
            let server = std::thread::spawn(move || {
                let mut q = [0u8; 512];
                let (n, from) = sock.recv_from(&mut q).unwrap();
                let mut r = q[..n].to_vec();
                (r[2], r[3], r[7]) = (0x81, 0x80, answers);
                sock.send_to(&r, from).unwrap();
                q[..n].to_vec()
            });
            let script =
                format!("{LINUX_PROBE}probe 127.0.0.1").replace("/53", &format!("/{port}"));
            let ok = Command::new("/bin/sh").args(["-c", &script]).status();
            assert_eq!(ok.unwrap().success(), want);
            let q = server.join().unwrap();
            assert_eq!(&q[12..], b"\x07example\x03com\x00\x00\x01\x00\x01");
        }
    }

    #[test]
    fn mac_apply_script_rolls_back() {
        let b = mac(vec![(OSASCRIPT, 0, "", "")]);
        b.apply(&target(), &snap("Bob's \"LAN\"", &[], true), &[]);
        let script = unwrap_osascript(&b.runner.elevations()[0]);
        for (dig, want) in [("echo 93.184.216.34", 0), ("exit 9", 10)] {
            let d = tempfile::tempdir().unwrap();
            let log = d.path().join("log");
            stub(d.path(), "ns", &format!("echo \"$@\" >> {}", log.display()));
            stub(d.path(), "dig", dig);
            stub(d.path(), "sleep", "exit 0");
            let s = script
                .replace(NETWORKSETUP, "ns")
                .replace(DIG, "dig")
                .replace(MAC_FLUSH, "");
            assert_eq!(sh(&s, d.path()), want);
            let log = std::fs::read_to_string(log).unwrap();
            assert_eq!(
                log.contains("-setdnsservers Bob's \"LAN\" Empty"),
                want != 0
            );
        }
    }

    #[test]
    fn mac_rules_script_only_touches_marked_files() {
        let etc = tempfile::tempdir().unwrap();
        let dir = etc.path().join("resolver");
        std::fs::create_dir(&dir).unwrap();
        std::fs::write(dir.join("theirs.test"), "nameserver 1.2.3.4\n").unwrap();
        std::fs::write(dir.join("old.test"), "# NetWatch\nnameserver 1.2.3.4\n").unwrap();
        let stubs = tempfile::tempdir().unwrap();
        let run = |domains: &[&str]| {
            let rules: Vec<_> = domains
                .iter()
                .map(|d| (d.to_string(), vec![ip("10.0.0.53")]))
                .collect();
            sh(
                &rules_script(&dir, &rules).replace(MAC_FLUSH, ""),
                stubs.path(),
            )
        };
        assert_eq!(run(&["new.test"]), 0);
        assert!(!dir.join("old.test").exists());
        assert_eq!(
            std::fs::read_to_string(dir.join("new.test")).unwrap(),
            "# NetWatch\nnameserver 10.0.0.53\n"
        );
        assert_eq!(run(&["theirs.test"]), 12);
        assert!(dir.join("new.test").exists(), "nothing changed");
        // a midway copy error puts the previous rules back
        stub(
            stubs.path(),
            "cp",
            "case \"$*\" in */new/*) exit 1;; esac\n/bin/cp \"$@\"",
        );
        assert_eq!(run(&["next.test"]), 10);
        assert!(dir.join("new.test").exists());
        std::fs::remove_file(stubs.path().join("cp")).unwrap();
        assert_eq!(run(&[]), 0);
        assert!(!dir.join("new.test").exists());
        assert!(dir.join("theirs.test").exists());
    }
}
