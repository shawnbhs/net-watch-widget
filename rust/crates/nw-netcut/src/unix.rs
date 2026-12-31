//! Linux / macOS kill-switch (W5 A6). Same state file, `NET_SKIP` and
//! `Outcome` strings as the Windows [`crate::NetCut`]; only the commands differ.
//!
//! * Linux: `nmcli networking off|on` (no prompt on a desktop session). If
//!   nmcli is missing or refuses, ONE `pkexec /bin/sh -c 'ip link set DEV down;…'`
//!   over the physical NICs (`/sys/class/net/*/device`, virtual/vpn/docker/wsl
//!   skipped).
//! * macOS: hardware network services via `networksetup
//!   -setnetworkserviceenabled SERVICE off|on`, all behind ONE
//!   `osascript … with administrator privileges` prompt.
//!
//! All process launching sits behind [`CmdRunner`]; tests fake it and a fake
//! `/sys/class/net`, so nothing real runs. The module is compiled on every OS
//! (pure logic); only [`SysRunner`] is `cfg(unix)`.

use crate::{
    ELEVATED_TIMEOUT, NetBackend, Outcome, PS_TIMEOUT, load_state, net_skip, outcome, save_state,
    state_file,
};
use nw_core::Config;
use std::path::{Path, PathBuf};
use std::time::Duration;

/// Which command family to use. A field (not `cfg!`) so both are testable anywhere.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Platform {
    Linux,
    MacOs,
}

impl Platform {
    /// The host family (Windows hosts report `Linux`; the Unix backend is unused there).
    pub fn current() -> Self {
        if cfg!(target_os = "macos") {
            Platform::MacOs
        } else {
            Platform::Linux
        }
    }
}

/// State-file entry meaning "`nmcli networking off` was done".
pub const NMCLI_MARKER: &str = "@nmcli-networking";
/// Linux privileged helper; absolute so PATH cannot substitute it.
pub const PKEXEC: &str = "/usr/bin/pkexec";
pub const NETWORKSETUP: &str = "/usr/sbin/networksetup";
pub const OSASCRIPT: &str = "/usr/bin/osascript";

/// Interface-name prefixes that are never a physical NIC (beyond `NET_SKIP`).
const VIRTUAL_PREFIXES: [&str; 14] = [
    "lo",
    "docker",
    "veth",
    "br-",
    "virbr",
    "tun",
    "tap",
    "wg",
    "tailscale",
    "vpn",
    "wsl",
    "vmnet",
    "vboxnet",
    "zt",
];

/// Result of one command.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RunOut {
    /// Exit code; `-1` = not found / timeout / signal.
    pub rc: i32,
    pub stdout: String,
    pub stderr: String,
}

/// Command launcher. argv only, never a shell string.
pub trait CmdRunner: Send + Sync {
    fn run(&self, argv: &[String], timeout: Duration) -> RunOut;
}

// ---------------------------------------------------------------- pure helpers

/// Interface names accepted for the `ip link` script (blocks shell injection).
pub fn valid_ifname(n: &str) -> bool {
    !n.is_empty()
        && n.len() <= 15
        && n.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | ':' | '-'))
}

/// `/sys/class/net/*` entries that have a `device` link and are not virtual,
/// sorted. Returns `(name, is_up)`; `is_up` = `IFF_UP` (0x1) in `flags`.
pub fn physical_nics(sys_net: &Path, skip: &[String]) -> Vec<(String, bool)> {
    let Ok(rd) = std::fs::read_dir(sys_net) else {
        return Vec::new();
    };
    let mut out: Vec<(String, bool)> = rd
        .flatten()
        .filter_map(|e| {
            let name = e.file_name().to_string_lossy().into_owned();
            let low = name.to_lowercase();
            if !valid_ifname(&name)
                || VIRTUAL_PREFIXES.iter().any(|p| low.starts_with(p))
                || skip.iter().any(|s| low.contains(s.as_str()))
                || !e.path().join("device").exists()
            {
                return None;
            }
            let flags = std::fs::read_to_string(e.path().join("flags")).unwrap_or_default();
            let up = u64::from_str_radix(flags.trim().trim_start_matches("0x"), 16)
                .map(|f| f & 1 == 1)
                .unwrap_or(false);
            Some((name, up))
        })
        .collect();
    out.sort();
    out
}

/// One macOS network service.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Service {
    pub name: String,
    pub disabled: bool,
}

/// Parse `networksetup -listallnetworkservices` (header line dropped, a leading
/// `*` = disabled) and keep only HARDWARE services, i.e. those named in
/// `-listallhardwareports` (`Hardware Port: <name>`); `skip` filters names.
pub fn parse_mac_services(all: &str, ports: &str, skip: &[String]) -> Vec<Service> {
    let hw: Vec<&str> = ports
        .lines()
        .filter_map(|l| l.strip_prefix("Hardware Port:"))
        .map(str::trim)
        .collect();
    all.lines()
        .map(str::trim)
        .filter(|l| !l.is_empty() && !l.starts_with("An asterisk"))
        .filter_map(|l| {
            let (disabled, name) = match l.strip_prefix('*') {
                Some(r) => (true, r.trim()),
                None => (false, l),
            };
            let low = name.to_lowercase();
            (hw.contains(&name) && !skip.iter().any(|s| low.contains(s.as_str()))).then(|| {
                Service {
                    name: name.to_string(),
                    disabled,
                }
            })
        })
        .collect()
}

/// POSIX single-quote a word.
pub fn sh_quote(s: &str) -> String {
    format!("'{}'", s.replace('\'', "'\\''"))
}

/// Run every command, even after one fails; the status says if any did.
fn run_all(commands: impl Iterator<Item = String>) -> String {
    let body: String = commands.map(|c| format!("{c} || r=1; ")).collect();
    format!("r=0; {body}exit $r")
}

/// `networksetup` command line that turns `names` on/off (one shell string).
pub fn mac_shell(names: &[String], on: bool) -> String {
    run_all(names.iter().map(|n| {
        format!(
            "{NETWORKSETUP} -setnetworkserviceenabled {} {}",
            sh_quote(n),
            if on { "on" } else { "off" }
        )
    }))
}

/// AppleScript that runs `shell` once with the admin prompt.
pub fn osascript_source(shell: &str) -> String {
    let esc = shell.replace('\\', "\\\\").replace('"', "\\\"");
    format!("do shell script \"{esc}\" with administrator privileges")
}

/// `ip link set DEV down|up` for each name (names must pass [`valid_ifname`]).
pub fn ip_link_script(names: &[String], up: bool) -> String {
    let names = names.iter().filter(|n| valid_ifname(n));
    run_all(names.map(|n| format!("ip link set {n} {}", if up { "up" } else { "down" })))
}

fn s(v: &[&str]) -> Vec<String> {
    v.iter().map(|x| x.to_string()).collect()
}

// ---------------------------------------------------------------- backend

pub struct UnixNetCut<R: CmdRunner> {
    pub runner: R,
    pub platform: Platform,
    pub state_file: PathBuf,
    pub skip: Vec<String>,
    /// `/sys/class/net`; injectable for tests.
    pub sys_net: PathBuf,
}

impl<R: CmdRunner> UnixNetCut<R> {
    pub fn from_config(cfg: &Config, runner: R) -> Self {
        Self::new(cfg, runner, Platform::current(), "/sys/class/net".into())
    }

    pub fn new(cfg: &Config, runner: R, platform: Platform, sys_net: PathBuf) -> Self {
        Self {
            runner,
            platform,
            state_file: state_file(cfg),
            skip: net_skip(cfg),
            sys_net,
        }
    }

    fn run(&self, argv: &[String]) -> RunOut {
        self.runner.run(argv, PS_TIMEOUT)
    }

    /// Map one elevated command's result: refused prompt -> `Err(())`.
    fn elevated(&self, argv: Vec<String>) -> Result<i32, ()> {
        let r = self.runner.run(&argv, ELEVATED_TIMEOUT);
        let err = r.stderr.to_lowercase();
        let cancelled = match self.platform {
            // pkexec: 126 = not authorized / dismissed, 127 = auth could not be obtained
            Platform::Linux => r.rc == 126 || r.rc == 127,
            Platform::MacOs => r.rc != 0 && (err.contains("-128") || err.contains("cancel")),
        };
        if cancelled || r.rc == -1 {
            Err(())
        } else {
            Ok(r.rc)
        }
    }

    fn elevated_argv(&self, shell: &str) -> Vec<String> {
        match self.platform {
            Platform::Linux => vec![PKEXEC.into(), "/bin/sh".into(), "-c".into(), shell.into()],
            Platform::MacOs => vec![OSASCRIPT.into(), "-e".into(), osascript_source(shell)],
        }
    }

    fn nmcli_down(&self) -> bool {
        let r = self.run(&s(&["nmcli", "-t", "-f", "NETWORKING", "general"]));
        r.rc == 0 && r.stdout.trim().eq_ignore_ascii_case("disabled")
    }

    fn mac_services(&self) -> Vec<Service> {
        let all = self.run(&s(&[NETWORKSETUP, "-listallnetworkservices"]));
        let ports = self.run(&s(&[NETWORKSETUP, "-listallhardwareports"]));
        if all.rc != 0 || ports.rc != 0 {
            return Vec::new();
        }
        parse_mac_services(&all.stdout, &ports.stdout, &self.skip)
    }

    fn cut_linux(&self) -> Outcome {
        if self.nmcli_down() {
            return outcome(true, "already down");
        }
        if self.run(&s(&["nmcli", "networking", "off"])).rc == 0 {
            save_state(
                &self.state_file,
                &[NMCLI_MARKER.to_string()],
                nw_core::now_epoch(),
            );
            return outcome(true, "down");
        }
        let live: Vec<String> = physical_nics(&self.sys_net, &self.skip)
            .into_iter()
            .filter(|(_, up)| *up)
            .map(|(n, _)| n)
            .collect();
        if live.is_empty() {
            return outcome(true, "already down");
        }
        match self.elevated(self.elevated_argv(&ip_link_script(&live, false))) {
            Err(()) => outcome(false, "needs admin"),
            Ok(0) => {
                save_state(&self.state_file, &live, nw_core::now_epoch());
                outcome(true, "down")
            }
            Ok(_) => outcome(false, "cut failed"),
        }
    }

    fn restore_linux(&self) -> Outcome {
        let mut names = load_state(&self.state_file);
        let had_nm = names.iter().any(|n| n == NMCLI_MARKER);
        names.retain(|n| n != NMCLI_MARKER && valid_ifname(n));
        let nics = physical_nics(&self.sys_net, &self.skip);
        // an adapter that was unplugged since would fail the whole step
        names.retain(|n| nics.iter().any(|x| x.0 == *n));
        for (n, up) in &nics {
            if !up && !names.contains(n) {
                names.push(n.clone());
            }
        }
        let nm_off = had_nm || self.nmcli_down();
        let mut did = false;
        if nm_off {
            did = true;
            self.run(&s(&["nmcli", "networking", "on"]));
            if self.nmcli_down() && names.is_empty() {
                names = nics.into_iter().map(|(n, _)| n).collect();
            }
        }
        // links: nmcli did not bring networking back, or plain `ip link` cut
        if !names.is_empty() && (!nm_off || self.nmcli_down()) {
            did = true;
            match self.elevated(self.elevated_argv(&ip_link_script(&names, true))) {
                Err(()) => return outcome(false, "needs admin"),
                Ok(0) => {}
                Ok(_) => return outcome(false, "restore failed"),
            }
        }
        if !did {
            return outcome(false, "no adapters");
        }
        save_state(&self.state_file, &[], nw_core::now_epoch());
        outcome(true, "up")
    }

    fn cut_mac(&self) -> Outcome {
        let live: Vec<String> = self
            .mac_services()
            .into_iter()
            .filter(|x| !x.disabled)
            .map(|x| x.name)
            .collect();
        if live.is_empty() {
            return outcome(true, "already down");
        }
        match self.elevated(self.elevated_argv(&mac_shell(&live, false))) {
            Err(()) => outcome(false, "needs admin"),
            Ok(0) => {
                save_state(&self.state_file, &live, nw_core::now_epoch());
                outcome(true, "down")
            }
            Ok(_) => outcome(false, "cut failed"),
        }
    }

    fn restore_mac(&self) -> Outcome {
        let mut names = load_state(&self.state_file);
        let svcs = self.mac_services();
        // a service that was removed since would fail the whole step
        names.retain(|n| svcs.is_empty() || svcs.iter().any(|x| x.name == *n));
        for x in &svcs {
            if x.disabled && !names.contains(&x.name) {
                names.push(x.name.clone());
            }
        }
        if names.is_empty() {
            names = svcs.into_iter().map(|x| x.name).collect();
        }
        if names.is_empty() {
            return outcome(false, "no adapters");
        }
        match self.elevated(self.elevated_argv(&mac_shell(&names, true))) {
            Err(()) => outcome(false, "needs admin"),
            Ok(0) => {
                save_state(&self.state_file, &[], nw_core::now_epoch());
                outcome(true, "up")
            }
            Ok(_) => outcome(false, "restore failed"),
        }
    }
}

impl<R: CmdRunner> NetBackend for UnixNetCut<R> {
    fn cut(&self) -> Outcome {
        match self.platform {
            Platform::Linux => self.cut_linux(),
            Platform::MacOs => self.cut_mac(),
        }
    }

    fn restore(&self) -> Outcome {
        match self.platform {
            Platform::Linux => self.restore_linux(),
            Platform::MacOs => self.restore_mac(),
        }
    }

    fn is_down(&self) -> bool {
        match self.platform {
            Platform::Linux => {
                if self.nmcli_down() {
                    return true;
                }
                let n = physical_nics(&self.sys_net, &self.skip);
                !n.is_empty() && n.iter().all(|(_, up)| !up)
            }
            Platform::MacOs => {
                let v = self.mac_services();
                !v.is_empty() && v.iter().all(|x| x.disabled)
            }
        }
    }
}

// ---------------------------------------------------------------- real runner

/// Real launcher: argv only, stdin closed, hard timeout.
#[cfg(unix)]
#[derive(Debug, Default, Clone, Copy)]
pub struct SysRunner;

#[cfg(unix)]
impl CmdRunner for SysRunner {
    fn run(&self, argv: &[String], timeout: Duration) -> RunOut {
        use std::io::Read;
        use std::process::{Command, Stdio};
        use std::time::Instant;
        let fail = RunOut {
            rc: -1,
            stdout: String::new(),
            stderr: String::new(),
        };
        let Some((head, tail)) = argv.split_first() else {
            return fail;
        };
        let Ok(mut child) = Command::new(head)
            .args(tail)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .spawn()
        else {
            return fail;
        };
        let end = Instant::now() + timeout;
        loop {
            match child.try_wait() {
                Ok(Some(st)) => {
                    let (mut o, mut e) = (String::new(), String::new());
                    if let Some(mut p) = child.stdout.take() {
                        let _ = p.read_to_string(&mut o);
                    }
                    if let Some(mut p) = child.stderr.take() {
                        let _ = p.read_to_string(&mut e);
                    }
                    return RunOut {
                        rc: st.code().unwrap_or(-1),
                        stdout: o.trim().to_string(),
                        stderr: e.trim().to_string(),
                    };
                }
                Ok(None) if Instant::now() < end => std::thread::sleep(Duration::from_millis(50)),
                _ => {
                    let _ = child.kill();
                    let _ = child.wait();
                    return fail;
                }
            }
        }
    }
}
