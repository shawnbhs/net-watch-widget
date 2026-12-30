//! Linux and macOS backend. Owner: T3.
//!
//! Linux uses NetworkManager (`nmcli`, id = connection UUID), else
//! systemd-resolved (`resolvectl`, id = link name); `/etc/resolv.conf` is never
//! edited. macOS uses `networksetup` (id = service name) and marked files in
//! `/etc/resolver`. Every change is one `/bin/sh` script behind one
//! `pkexec` / `osascript` prompt. Only parsed addresses, checked ids/domains and
//! [`sh_quote`]d names enter a script.

use std::net::IpAddr;
use std::path::{Path, PathBuf};

use nw_netcut::unix::{
    NETWORKSETUP, OSASCRIPT, PKEXEC, RunOut, osascript_source, physical_nics, sh_quote,
    valid_ifname,
};
use nw_netcut::{CmdRunner, ELEVATED_TIMEOUT, PS_TIMEOUT, Platform};

use crate::{
    Caps, Change, DnsBackend, DohChange, EXIT_ROLLED_BACK, LinkDns, MARKER, SiteRule, Snapshot,
    Target,
};

const PATH_LINE: &str = "PATH=/usr/sbin:/usr/bin:/sbin:/bin\n";
/// Ships with macOS.
const DIG: &str = "/usr/bin/dig";
const MAC_FLUSH: &str =
    "/usr/bin/dscacheutil -flushcache || true\n/usr/bin/killall -HUP mDNSResponder || true\n";
/// `probe IP`: one raw A query for example.com over bash `/dev/udp`, because
/// `dig`/`nslookup` are not installed everywhere (bash, timeout, dd, od are).
const LINUX_PROBE: &str = r#"probe() {
timeout 3 bash -c 'exec 3<>"/dev/udp/$1/53" || exit 1
printf "\x4e\x57\x01\x00\x00\x01\x00\x00\x00\x00\x00\x00\x07example\x03com\x00\x00\x01\x00\x01" >&3
set -- $(dd bs=512 count=1 <&3 2>/dev/null | od -An -v -tu1 -N8)
[ "$1" = 78 ] && [ "$2" = 87 ] && [ $(($4 % 16)) = 0 ] && [ $(($7 * 256 + $8)) -gt 0 ]' probe "$1"
}
"#;

const NO_MANAGER: &str =
    "Changing DNS needs NetworkManager or systemd-resolved, and neither is running.";
const NO_DOH: &str = "Encrypted DNS is not available on this system.";

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Nm,
    Resolved,
    Mac,
}

pub struct UnixDns<R: CmdRunner> {
    pub skip: Vec<String>,
    pub runner: R,
    pub platform: Platform,
    // injectable for tests
    sys_net: PathBuf,
    netif_dir: PathBuf,
    resolver_dir: PathBuf,
    valid_domain: fn(&str) -> Option<String>,
}

impl<R: CmdRunner> UnixDns<R> {
    pub fn new(skip: Vec<String>, runner: R, platform: Platform) -> Self {
        Self {
            skip,
            runner,
            platform,
            sys_net: "/sys/class/net".into(),
            netif_dir: "/run/systemd/netif/links".into(),
            resolver_dir: "/etc/resolver".into(),
            valid_domain: nw_dns::valid_domain,
        }
    }

    fn run(&self, argv: &[&str]) -> RunOut {
        let argv: Vec<String> = argv.iter().map(|a| a.to_string()).collect();
        self.runner.run(&argv, PS_TIMEOUT)
    }

    /// nmcli translates states and field values, so pin the locale.
    fn nmcli(&self, args: &[&str]) -> RunOut {
        self.run(&[&["env", "LC_ALL=C", "nmcli"], args].concat())
    }

    fn kind(&self) -> Option<Kind> {
        if self.platform == Platform::MacOs {
            return Some(Kind::Mac);
        }
        let nm = self.nmcli(&["-t", "-f", "RUNNING", "general"]);
        if nm.rc == 0 && nm.stdout.trim() == "running" {
            Some(Kind::Nm)
        } else if self.run(&["resolvectl", "status"]).rc == 0 {
            Some(Kind::Resolved)
        } else {
            None
        }
    }

    /// Connected physical NICs known to NetworkManager: `(device, uuid)`.
    fn nm_devices(&self) -> Result<Vec<(String, String)>, String> {
        let r = self.nmcli(&["-t", "-f", "DEVICE,TYPE,STATE,CON-UUID", "device", "status"]);
        if r.rc != 0 {
            return Err(format!("nmcli failed: {}", r.stderr.trim()));
        }
        let nics = physical_nics(&self.sys_net, &self.skip);
        Ok(r.stdout
            .lines()
            .filter_map(|l| {
                let f: Vec<&str> = l.split(':').collect();
                let [dev, _, state, uuid] = f[..] else {
                    return None;
                };
                let up = state.starts_with("connected") && !state.contains("externally");
                (up && valid_uuid(uuid) && nics.iter().any(|n| n.0 == dev))
                    .then(|| (dev.to_string(), uuid.to_string()))
            })
            .collect())
    }

    fn read_nm(&self) -> Result<Vec<LinkDns>, String> {
        let mut links = Vec::new();
        for (dev, uuid) in self.nm_devices()? {
            let fields =
                "connection.id,ipv4.dns,ipv4.ignore-auto-dns,ipv6.dns,ipv6.ignore-auto-dns";
            let r = self.nmcli(&[
                "-e",
                "no",
                "-t",
                "-f",
                fields,
                "connection",
                "show",
                "uuid",
                &uuid,
            ]);
            if r.rc != 0 {
                return Err(format!("nmcli failed: {}", r.stderr.trim()));
            }
            let get = |key: &str| {
                r.stdout
                    .lines()
                    .find_map(|l| l.strip_prefix(key)?.strip_prefix(':'))
                    .unwrap_or_default()
            };
            let ignored = |family: &str| get(&format!("{family}.ignore-auto-dns")) == "yes";
            let ignore = (ignored("ipv4"), ignored("ipv6"));
            let auto = !ignore.0;
            let mut servers = ips(get("ipv4.dns"));
            servers.extend(ips(get("ipv6.dns")));
            let extra = auto && !servers.is_empty();
            if auto && servers.is_empty() {
                // show what DHCP handed out; ignored again when restoring `auto`
                let now = self.nmcli(&["-e", "no", "-g", "IP4.DNS", "device", "show", &dev]);
                if now.rc == 0 {
                    servers = ips(&now.stdout);
                }
            }
            links.push(LinkDns {
                id: uuid,
                name: get("connection.id").to_string(),
                servers,
                auto,
                extra,
                ignore_auto: (ignore.0 != ignore.1).then_some(ignore),
            });
        }
        Ok(links)
    }

    fn read_resolved(&self) -> Result<Vec<LinkDns>, String> {
        let mut links = Vec::new();
        for (dev, up) in physical_nics(&self.sys_net, &self.skip) {
            if !up {
                continue;
            }
            let r = self.run(&["resolvectl", "dns", &dev]);
            if r.rc != 0 {
                return Err(format!("resolvectl failed: {}", r.stderr.trim()));
            }
            let servers = ips(r.stdout.split_once("):").map_or("", |s| s.1));
            links.push(LinkDns {
                id: dev.clone(),
                name: dev,
                auto: servers.is_empty(),
                servers,
                extra: false,
                ignore_auto: None,
            });
        }
        Ok(links)
    }

    /// Connected hardware services (`en*` devices with an active link).
    fn read_mac(&self) -> Result<Vec<LinkDns>, String> {
        let r = self.run(&[NETWORKSETUP, "-listnetworkserviceorder"]);
        if r.rc != 0 {
            return Err(format!("networksetup failed: {}", r.stderr.trim()));
        }
        let mut links = Vec::new();
        let mut name = None;
        for line in r.stdout.lines() {
            if let Some(port) = line.strip_prefix("(Hardware Port:") {
                let dev = port.rsplit_once("Device:").map_or("", |d| d.1);
                let dev = dev.trim().trim_end_matches(')');
                let Some(name) = name.take() else { continue };
                let low = str::to_lowercase(name);
                if !dev.starts_with("en")
                    || !valid_ifname(dev)
                    || self.skip.iter().any(|s| low.contains(s.as_str()))
                    || !self
                        .run(&["/sbin/ifconfig", dev])
                        .stdout
                        .contains("status: active")
                {
                    continue;
                }
                let d = self.run(&[NETWORKSETUP, "-getdnsservers", name]);
                if d.rc != 0 {
                    return Err(format!("networksetup failed: {}", d.stderr.trim()));
                }
                let servers = ips(&d.stdout);
                links.push(LinkDns {
                    id: name.to_string(),
                    name: name.to_string(),
                    auto: servers.is_empty(),
                    servers,
                    extra: false,
                    ignore_auto: None,
                });
            } else {
                // "(1) Wi-Fi"; disabled ones are "(*) Old"
                name = line
                    .strip_prefix('(')
                    .and_then(|l| l.split_once(") "))
                    .filter(|(n, _)| n.chars().all(|c| c.is_ascii_digit()))
                    .map(|(_, rest)| rest);
            }
        }
        Ok(links)
    }

    /// The manager and links for a change, with every id checked.
    fn prepare(&self, s: &Snapshot) -> Result<Kind, Change> {
        let kind = self.kind().ok_or(Change::Unsupported(NO_MANAGER))?;
        let ok = |id: &str| match kind {
            Kind::Nm => valid_uuid(id),
            Kind::Resolved => valid_ifname(id) && !id.starts_with('-'),
            Kind::Mac => {
                !id.is_empty() && !id.starts_with('-') && !id.chars().any(char::is_control)
            }
        };
        if s.links.is_empty() {
            return Err(Change::Failed("no connected network".into()));
        }
        if let Some(l) = s.links.iter().find(|l| !ok(&l.id)) {
            return Err(Change::Failed(format!("unexpected link id {:?}", l.id)));
        }
        if kind == Kind::Resolved {
            // resolved refuses per-link changes on links networkd configures
            let managed = s.links.iter().any(|l| {
                let index = std::fs::read_to_string(self.sys_net.join(&l.id).join("ifindex"));
                let state =
                    std::fs::read_to_string(self.netif_dir.join(index.unwrap_or_default().trim()))
                        .unwrap_or_default();
                state
                    .lines()
                    .any(|x| x.starts_with("ADMIN_STATE=") && x != "ADMIN_STATE=unmanaged")
            });
            if managed {
                return Err(Change::Unsupported(
                    "systemd-networkd manages this link; change DNS in its network file.",
                ));
            }
        }
        Ok(kind)
    }

    /// UUID to active device, for reapply.
    fn devices(&self, kind: Kind) -> Vec<(String, String)> {
        match kind {
            Kind::Nm => self.nm_devices().unwrap_or_default(),
            _ => Vec::new(),
        }
    }

    /// Run `script` behind the one prompt and map its exit status.
    fn elevate(&self, script: &str) -> Change {
        let argv: Vec<String> = match self.platform {
            Platform::Linux => vec![PKEXEC.into(), "/bin/sh".into(), "-c".into(), script.into()],
            // `\n` escapes: a raw line break in an AppleScript literal is not safe
            Platform::MacOs => vec![
                OSASCRIPT.into(),
                "-e".into(),
                osascript_source(script).replace('\n', "\\n"),
            ],
        };
        let r = self.runner.run(&argv, ELEVATED_TIMEOUT);
        if r.rc == -1 {
            return Change::Failed("the admin prompt did not finish".into());
        }
        let code = match self.platform {
            Platform::Linux => r.rc,
            Platform::MacOs if r.rc == 0 => 0,
            // osascript reports the script's status as a trailing "(N)"
            Platform::MacOs => r
                .stderr
                .trim_end()
                .strip_suffix(')')
                .and_then(|s| s.rsplit_once('('))
                .and_then(|s| s.1.parse().ok())
                .unwrap_or(r.rc),
        };
        match (self.platform, code) {
            (_, 0) => Change::Applied,
            (Platform::Linux, 126 | 127) | (Platform::MacOs, -128) => Change::NeedsAdmin,
            (_, EXIT_ROLLED_BACK) => Change::RolledBack,
            (_, 11) => Change::Failed("the change failed and the old DNS was not restored".into()),
            (_, 12) => Change::Failed("a rule file made by another program is in the way".into()),
            (_, c) => Change::Failed(format!("the admin script failed ({c})")),
        }
    }
}

impl<R: CmdRunner> DnsBackend for UnixDns<R> {
    fn read(&self) -> Result<Snapshot, String> {
        let links = match self.kind().ok_or(NO_MANAGER)? {
            Kind::Nm => self.read_nm()?,
            Kind::Resolved => self.read_resolved()?,
            Kind::Mac => self.read_mac()?,
        };
        Ok(Snapshot { links, doh: None })
    }

    fn apply(&self, t: &Target, before: &Snapshot, _doh: &[DohChange]) -> Change {
        if t.doh.is_some() {
            return Change::Unsupported(NO_DOH);
        }
        if t.servers.is_empty() {
            return Change::Failed("no DNS server given".into());
        }
        match self.prepare(before) {
            Ok(k) => self.elevate(&apply_script(k, &t.servers, before, &self.devices(k))),
            Err(c) => c,
        }
    }

    fn auto(&self, before: &Snapshot, doh: &[DohChange]) -> Change {
        let mut s = before.clone();
        for l in &mut s.links {
            l.auto = true;
            l.extra = false;
            l.ignore_auto = None;
            l.servers.clear();
        }
        self.restore(&s, doh)
    }

    fn restore(&self, s: &Snapshot, _doh: &[DohChange]) -> Change {
        match self.prepare(s) {
            Ok(k) => self.elevate(&restore_script(k, s, &self.devices(k))),
            Err(c) => c,
        }
    }

    fn set_rules(&self, rules: &[SiteRule]) -> Change {
        if self.platform != Platform::MacOs {
            return Change::Unsupported("Per-site DNS rules are not supported on Linux.");
        }
        let mut checked = Vec::new();
        for r in rules {
            // the domain is also a file name
            let name = (self.valid_domain)(&r.domain).filter(|d| {
                !d.starts_with(['.', '-'])
                    && d.chars()
                        .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '-' | '_'))
            });
            let Some(name) = name else {
                return Change::Failed(format!("not a domain name: {:?}", r.domain));
            };
            if r.servers.is_empty() {
                return Change::Failed(format!("no DNS server for {name}"));
            }
            // the script checks again as root; this avoids a pointless prompt
            let file = self.resolver_dir.join(&name);
            if file.symlink_metadata().is_ok() && !is_ours(&file) {
                return Change::Failed(format!("another program already has a rule for {name}"));
            }
            checked.push((name, r.servers.clone()));
        }
        self.elevate(&rules_script(&self.resolver_dir, &checked))
    }

    fn caps(&self) -> Caps {
        let (rules, note) = match self.kind() {
            Some(Kind::Mac) => (
                true,
                "Encrypted DNS needs a configuration profile, so it is not offered. \
                 Per-site rules stay after reconnect and restart.",
            ),
            Some(Kind::Nm) => (
                false,
                "Encrypted DNS and per-site rules are not supported on Linux.",
            ),
            Some(Kind::Resolved) => (
                false,
                "A DNS change lasts until the network reconnects. \
                 If sites do not open after Automatic, reconnect. \
                 Encrypted DNS and per-site rules are not supported.",
            ),
            None => (false, NO_MANAGER),
        };
        Caps {
            doh: false,
            rules,
            note: Some(note),
        }
    }
}

/// Addresses in a list separated by spaces, commas, `|` or lines; `#name` and
/// `%zone` suffixes dropped; anything else ignored.
fn ips(s: &str) -> Vec<IpAddr> {
    s.split(|c: char| c.is_whitespace() || c == ',' || c == '|')
        .filter_map(|w| w.split(['#', '%']).next()?.parse().ok())
        .collect()
}

fn valid_uuid(s: &str) -> bool {
    s.len() == 36 && s.chars().all(|c| c.is_ascii_hexdigit() || c == '-') && !s.starts_with('-')
}

fn joined(servers: &[IpAddr], sep: &str) -> String {
    let v: Vec<String> = servers.iter().map(IpAddr::to_string).collect();
    v.join(sep)
}

/// Commands that give one link these servers; `None` = back to DHCP. `ignore`:
/// DHCP servers unused for (IPv4, IPv6). Lines that fail set `r=1`.
fn set_link(
    kind: Kind,
    id: &str,
    servers: Option<&[IpAddr]>,
    ignore: (bool, bool),
    devices: &[(String, String)],
) -> String {
    let id_q = sh_quote(id);
    match kind {
        Kind::Nm => {
            let all = servers.unwrap_or_default();
            let (v4, v6): (Vec<IpAddr>, Vec<IpAddr>) = all.iter().partition(|s| s.is_ipv4());
            let flag = |on| if on { "yes" } else { "no" };
            let mut s = format!(
                "nmcli connection modify uuid {id} ipv4.dns '{}' ipv4.ignore-auto-dns {} \
                 ipv6.dns '{}' ipv6.ignore-auto-dns {} || r=1\n",
                joined(&v4, ","),
                flag(ignore.0),
                joined(&v6, ","),
                flag(ignore.1),
            );
            s.push_str(&reapply(id, devices));
            s
        }
        Kind::Resolved => match servers {
            Some(v) if !v.is_empty() => {
                format!("resolvectl dns {id} {} || r=1\n", joined(v, " "))
            }
            _ => format!("resolvectl revert {id} || r=1\n"),
        },
        Kind::Mac => {
            let list = match servers {
                Some(v) if !v.is_empty() => joined(v, " "),
                _ => "Empty".into(),
            };
            format!("{NETWORKSETUP} -setdnsservers {id_q} {list} || r=1\n")
        }
    }
}

/// `reapply` keeps the link up; `connection up` is the fallback.
fn reapply(uuid: &str, devices: &[(String, String)]) -> String {
    match devices.iter().find(|d| d.1 == uuid) {
        Some((dev, _)) if valid_ifname(dev) => {
            format!("nmcli device reapply {dev} || nmcli connection up uuid {uuid} || r=1\n")
        }
        _ => String::new(),
    }
}

fn flush(kind: Kind) -> &'static str {
    match kind {
        Kind::Mac => MAC_FLUSH,
        _ => "resolvectl flush-caches >/dev/null 2>&1 || true\n",
    }
}

fn ignored(l: &LinkDns) -> (bool, bool) {
    l.ignore_auto.unwrap_or((!l.auto, !l.auto))
}

fn wanted(l: &LinkDns) -> Option<&[IpAddr]> {
    (!l.auto || l.extra).then_some(l.servers.as_slice())
}

/// Set, flush, verify; any failure or signal restores the old settings and
/// exits 10 (11 if the restore itself failed).
fn apply_script(
    kind: Kind,
    servers: &[IpAddr],
    before: &Snapshot,
    devices: &[(String, String)],
) -> String {
    let mut save = String::new();
    let mut undo = String::new();
    let mut set = String::new();
    for (i, l) in before.links.iter().enumerate() {
        let id = &l.id;
        if kind == Kind::Nm {
            // the exact profile values, read as root before anything changes
            let mut args = String::new();
            for (j, key) in [
                "ipv4.dns",
                "ipv4.ignore-auto-dns",
                "ipv6.dns",
                "ipv6.ignore-auto-dns",
            ]
            .iter()
            .enumerate()
            {
                save.push_str(&format!(
                    "o{i}_{j}=$(nmcli -e no -g {key} connection show uuid {id}) || exit 11\n"
                ));
                args.push_str(&format!(" {key} \"$o{i}_{j}\""));
            }
            undo.push_str(&format!("nmcli connection modify uuid {id}{args} || r=1\n"));
            undo.push_str(&reapply(id, devices));
        } else {
            undo.push_str(&set_link(kind, id, wanted(l), ignored(l), devices));
        }
        // both families, else the IPv6 servers of the network leak past
        set.push_str(&set_link(kind, id, Some(servers), (true, true), devices));
    }
    let (probe, test) = match kind {
        Kind::Mac => (
            String::new(),
            format!(
                "{DIG} +short +time=2 +tries=1 @\"$s\" example.com A 2>/dev/null \
                 | grep -Eq '^[0-9]+(\\.[0-9]+){{3}}$'"
            ),
        ),
        _ => (LINUX_PROBE.to_string(), "probe \"$s\"".to_string()),
    };
    let flush = flush(kind);
    let list = joined(servers, " ");
    format!(
        "{PATH_LINE}{save}{probe}rollback() {{\nr=0\n{undo}{flush}return $r\n}}\n\
         fail() {{\ntrap - EXIT\nset +e\nrollback && exit {EXIT_ROLLED_BACK}\nexit 11\n}}\n\
         trap fail EXIT\ntrap 'exit 1' HUP INT TERM\n\
         r=0\n{set}[ $r = 0 ] || exit 1\n{flush}\
         for i in 1 2 3; do\nfor s in {list}; do\n\
         if {test}; then trap - EXIT; exit 0; fi\ndone\nsleep 1\ndone\nexit 1\n"
    )
}

fn restore_script(kind: Kind, s: &Snapshot, devices: &[(String, String)]) -> String {
    let set: String = s
        .links
        .iter()
        .map(|l| set_link(kind, &l.id, wanted(l), ignored(l), devices))
        .collect();
    format!("{PATH_LINE}r=0\n{set}{}exit $r\n", flush(kind))
}

fn is_ours(path: &Path) -> bool {
    path.symlink_metadata().is_ok_and(|m| m.is_file())
        && std::fs::read_to_string(path)
            .is_ok_and(|s| s.lines().next() == Some(&format!("# {MARKER}")))
}

/// Replace our `/etc/resolver` files with `rules` (checked names). Others' files
/// are never written or removed; a failure puts our old files back.
fn rules_script(dir: &Path, rules: &[(String, Vec<IpAddr>)]) -> String {
    let dir = sh_quote(&dir.to_string_lossy());
    let mut guard = String::new();
    let mut stage = String::new();
    let mut drop_new = String::new();
    for (name, servers) in rules {
        let file = format!("\"$d\"/{}", sh_quote(name));
        guard.push_str(&format!(
            "if [ -e {file} ] || [ -L {file} ]; then ours {file} || exit 12; fi\n"
        ));
        let lines: String = servers
            .iter()
            .take(3) // resolver(5) reads three
            .map(|s| format!(" 'nameserver {s}'"))
            .collect();
        stage.push_str(&format!(
            "printf '%s\\n' '# {MARKER}'{lines} > \"$t\"/new/{} || exit 1\n",
            sh_quote(name)
        ));
        drop_new.push_str(&format!("rm -f {file}\n"));
    }
    let install = if rules.is_empty() {
        ""
    } else {
        "cp \"$t\"/new/* \"$d\"/\n"
    };
    format!(
        "{PATH_LINE}umask 022\nd={dir}\n\
         ours() {{ [ -f \"$1\" ] && [ ! -L \"$1\" ] && [ \"$(head -n 1 \"$1\")\" = '# {MARKER}' ]; }}\n\
         drop_ours() {{ for f in \"$d\"/*; do if ours \"$f\"; then rm -f \"$f\" || return 1; fi; done; }}\n\
         {guard}mkdir -p \"$d\" || exit {EXIT_ROLLED_BACK}\n\
         t=$(mktemp -d) || exit {EXIT_ROLLED_BACK}\n\
         fail() {{\nc=$?\ntrap - EXIT\nset +e\n\
         if [ \"$c\" != 0 ]; then\n\
         if [ -e \"$t\"/changing ]; then\n{drop_new}drop_ours\n\
         for f in \"$t\"/old/*; do if [ -f \"$f\" ]; then cp -p \"$f\" \"$d\"/ || exit 11; fi; done\nfi\n\
         rm -rf \"$t\"\nexit {EXIT_ROLLED_BACK}\nfi\nrm -rf \"$t\"\n}}\n\
         trap fail EXIT\ntrap 'exit 1' HUP INT TERM\nset -e\n\
         mkdir \"$t\"/old \"$t\"/new\n{stage}\
         for f in \"$d\"/*; do if ours \"$f\"; then cp -p \"$f\" \"$t\"/old/; fi; done\n\
         : > \"$t\"/changing\ndrop_ours\n{install}{MAC_FLUSH}exit 0\n"
    )
}

#[cfg(test)]
#[path = "unix_tests.rs"]
mod tests;
