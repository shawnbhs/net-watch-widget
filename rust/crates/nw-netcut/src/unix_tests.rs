//! Unix backend tests: fake runner + fake /sys/class/net, nothing real runs.
use crate::unix::*;
use crate::*;
use std::collections::HashMap;
use std::sync::Mutex as M;

struct FR {
    calls: M<Vec<Vec<String>>>,
    nm_state: M<String>,
    nm_off_rc: i32,
    elev_rc: i32,
    elev_err: &'static str,
    all: String,
    ports: String,
}
impl FR {
    fn new() -> Self {
        FR {
            calls: M::new(vec![]),
            nm_state: M::new("enabled".into()),
            nm_off_rc: 0,
            elev_rc: 0,
            elev_err: "",
            all: String::new(),
            ports: String::new(),
        }
    }
    fn log(&self) -> Vec<String> {
        self.calls
            .lock()
            .unwrap()
            .iter()
            .map(|c| c.join(" "))
            .collect()
    }
}
impl CmdRunner for FR {
    fn run(&self, a: &[String], _t: Duration) -> RunOut {
        self.calls.lock().unwrap().push(a.to_vec());
        let ok = |o: &str| RunOut {
            rc: 0,
            stdout: o.into(),
            stderr: String::new(),
        };
        let j = a.join(" ");
        if j.starts_with("nmcli -t") {
            return ok(&self.nm_state.lock().unwrap());
        }
        if j == "nmcli networking off" {
            if self.nm_off_rc == 0 {
                *self.nm_state.lock().unwrap() = "disabled".into();
            }
            return RunOut {
                rc: self.nm_off_rc,
                ..ok("")
            };
        }
        if j == "nmcli networking on" {
            *self.nm_state.lock().unwrap() = "enabled".into();
            return ok("");
        }
        if j.ends_with("-listallnetworkservices") {
            return ok(&self.all);
        }
        if j.ends_with("-listallhardwareports") {
            return ok(&self.ports);
        }
        RunOut {
            rc: self.elev_rc,
            stdout: String::new(),
            stderr: self.elev_err.into(),
        }
    }
}

fn cfg(d: &std::path::Path) -> Config {
    let mut env = HashMap::new();
    env.insert(
        "NET_STATE_FILE".to_string(),
        d.join("st.json").to_string_lossy().into_owned(),
    );
    Config::from_maps(Default::default(), env)
}
fn sysnet(d: &std::path::Path, nics: &[(&str, bool, bool)]) -> std::path::PathBuf {
    let r = d.join("net");
    std::fs::create_dir_all(&r).unwrap();
    for (n, dev, up) in nics {
        let p = r.join(n);
        std::fs::create_dir_all(&p).unwrap();
        if *dev {
            std::fs::create_dir_all(p.join("device")).unwrap();
        }
        std::fs::write(p.join("flags"), if *up { "0x1003\n" } else { "0x1002\n" }).unwrap();
    }
    r
}

#[test]
fn physical_nics_skips_virtual() {
    let d = tempfile::tempdir().unwrap();
    let r = sysnet(
        d.path(),
        &[
            ("eth0", true, true),
            ("wlan0", true, false),
            ("lo", false, true),
            ("docker0", true, true),
            ("tun0", true, true),
            ("wsl0", true, true),
            ("br0", false, true),
        ],
    );
    assert_eq!(
        physical_nics(&r, &[]),
        vec![("eth0".into(), true), ("wlan0".into(), false)]
    );
}

#[test]
fn nmcli_cut_and_restore() {
    let d = tempfile::tempdir().unwrap();
    let n = UnixNetCut::new(
        &cfg(d.path()),
        FR::new(),
        Platform::Linux,
        sysnet(d.path(), &[]),
    );
    assert_eq!(n.cut(), outcome(true, "down"));
    assert_eq!(load_state(&n.state_file), vec![NMCLI_MARKER.to_string()]);
    assert!(n.is_down());
    assert_eq!(n.cut().msg, "already down");
    assert_eq!(n.restore(), outcome(true, "up"));
    assert!(load_state(&n.state_file).is_empty());
    assert!(!n.is_down());
    assert!(!n.runner.log().iter().any(|c| c.contains("pkexec")));
}

#[test]
fn pkexec_fallback_and_restore() {
    let d = tempfile::tempdir().unwrap();
    let mut r = FR::new();
    r.nm_off_rc = 1;
    let net = sysnet(d.path(), &[("eth0", true, true), ("lo", false, true)]);
    let n = UnixNetCut::new(&cfg(d.path()), r, Platform::Linux, net);
    assert_eq!(n.cut().msg, "down");
    assert_eq!(load_state(&n.state_file), vec!["eth0".to_string()]);
    assert!(
        n.runner
            .log()
            .iter()
            .any(|c| c == "/usr/bin/pkexec /bin/sh -c r=0; ip link set eth0 down || r=1; exit $r")
    );
    assert_eq!(n.restore().msg, "up");
    assert!(
        n.runner
            .log()
            .iter()
            .any(|c| c.contains("ip link set eth0 up "))
    );
}

#[test]
fn pkexec_declined_is_needs_admin() {
    let d = tempfile::tempdir().unwrap();
    let mut r = FR::new();
    r.nm_off_rc = 1;
    r.elev_rc = 126;
    let n = UnixNetCut::new(
        &cfg(d.path()),
        r,
        Platform::Linux,
        sysnet(d.path(), &[("eth0", true, true)]),
    );
    assert_eq!(n.cut(), outcome(false, "needs admin"));
    assert!(load_state(&n.state_file).is_empty());
}

#[test]
fn linux_no_nics_no_adapters() {
    let d = tempfile::tempdir().unwrap();
    let n = UnixNetCut::new(
        &cfg(d.path()),
        FR::new(),
        Platform::Linux,
        sysnet(d.path(), &[]),
    );
    assert_eq!(n.restore(), outcome(false, "no adapters"));
}

#[test]
fn net_skip_applies_to_linux_nics() {
    let d = tempfile::tempdir().unwrap();
    let r = sysnet(d.path(), &[("eth0", true, true), ("enp3s0", true, true)]);
    assert_eq!(physical_nics(&r, &["enp3".to_string()]).len(), 1);
}

#[test]
fn ifname_validation_blocks_injection() {
    assert!(valid_ifname("enp3s0"));
    assert!(!valid_ifname("eth0; reboot"));
    assert_eq!(
        ip_link_script(&["a b".into(), "eth0".into()], true),
        "r=0; ip link set eth0 up || r=1; exit $r"
    );
}

const ALL: &str = "An asterisk (*) denotes that a network service is disabled.\nWi-Fi\n*Ethernet\nThunderbolt Bridge\nProton VPN\n";
const PORTS: &str = "Hardware Port: Wi-Fi\nDevice: en0\n\nHardware Port: Ethernet\nDevice: en5\n\nHardware Port: Thunderbolt Bridge\nDevice: bridge0\n";

#[test]
fn mac_service_parse() {
    let v = parse_mac_services(ALL, PORTS, &["bridge".into()]);
    assert_eq!(
        v,
        vec![
            Service {
                name: "Wi-Fi".into(),
                disabled: false
            },
            Service {
                name: "Ethernet".into(),
                disabled: true
            }
        ]
    );
}

#[test]
fn mac_cut_single_prompt_and_restore() {
    let d = tempfile::tempdir().unwrap();
    let mut r = FR::new();
    r.all = ALL.into();
    r.ports = PORTS.into();
    let n = UnixNetCut::new(&cfg(d.path()), r, Platform::MacOs, sysnet(d.path(), &[]));
    assert_eq!(n.cut(), outcome(true, "down"));
    let osa: Vec<String> = n
        .runner
        .log()
        .into_iter()
        .filter(|c| c.starts_with("/usr/bin/osascript"))
        .collect();
    assert_eq!(osa.len(), 1);
    assert!(osa[0].contains("setnetworkserviceenabled 'Wi-Fi' off"));
    assert!(osa[0].contains("with administrator privileges"));
    assert_eq!(
        load_state(&n.state_file),
        vec!["Wi-Fi", "Thunderbolt Bridge"]
    );
    assert_eq!(n.restore().msg, "up");
    assert!(n.runner.log().last().unwrap().contains("'Ethernet' on"));
}

/// A service that did not come back must not be reported as up.
#[test]
fn a_failed_restore_keeps_the_state() {
    let d = tempfile::tempdir().unwrap();
    let mut r = FR::new();
    r.all = ALL.into();
    r.ports = PORTS.into();
    r.elev_rc = 1;
    let n = UnixNetCut::new(&cfg(d.path()), r, Platform::MacOs, sysnet(d.path(), &[]));
    save_state(&n.state_file, &["Wi-Fi".into(), "Gone".into()], 1.0 as _);
    assert_eq!(n.restore(), outcome(false, "restore failed"));
    assert!(!load_state(&n.state_file).is_empty());
    assert!(!n.runner.log().last().unwrap().contains("Gone"));
}

#[test]
fn mac_cancel_maps_to_needs_admin() {
    let d = tempfile::tempdir().unwrap();
    let mut r = FR::new();
    r.all = ALL.into();
    r.ports = PORTS.into();
    r.elev_rc = 1;
    r.elev_err = "execution error: User canceled. (-128)";
    let n = UnixNetCut::new(&cfg(d.path()), r, Platform::MacOs, sysnet(d.path(), &[]));
    assert_eq!(n.cut().msg, "needs admin");
}

#[test]
fn osascript_escapes_quotes() {
    let src = osascript_source(&mac_shell(&["A\"B".into()], false));
    assert!(src.contains("\\\"B"));
}

#[test]
fn switch_works_with_unix_backend() {
    let d = tempfile::tempdir().unwrap();
    let n = UnixNetCut::new(
        &cfg(d.path()),
        FR::new(),
        Platform::Linux,
        sysnet(d.path(), &[]),
    );
    let sw = NetSwitch::default();
    sw.toggle(&n, |_| {});
    assert!(!sw.state().up);
}
