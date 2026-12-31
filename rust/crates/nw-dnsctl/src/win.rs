//! Windows backend. Owner: T2.
//!
//! Only IPv4 DNS is changed. IPv6 DNS servers on the same adapter are left as
//! they are (Windows may still use them); `read` reports that through `caps().note`.
//! Link names never enter a script: links are addressed by interface GUID and
//! turned into an index inside the script (an index can move to another adapter).

use std::net::IpAddr;
use std::sync::atomic::{AtomicBool, Ordering};

use crate::{
    Caps, Change, DnsBackend, DohChange, DohEntry, EXIT_ROLLED_BACK, LinkDns, MARKER, SiteRule,
    Snapshot, Target,
};
use nw_netcut::{ELEVATED_TIMEOUT, Elevated, PS_TIMEOUT, Powershell};

const TEST_NAME: &str = "www.microsoft.com";
/// An elevated script could not undo everything.
const EXIT_PARTIAL: i32 = 11;
/// None of the saved adapters exists now; nothing was changed.
const EXIT_NO_ADAPTER: i32 = 12;
/// `-EncodedCommand` is UTF-16 base64 (x2.7) on a 32767 character command line.
// ponytail: caps per-site rules at about 200; a script file would lift it, but others can write it.
const MAX_SCRIPT: usize = 12_000;
const NOTE_V6: &str = "This adapter also has IPv6 DNS servers. They are not changed and not encrypted, so some lookups may not use the DNS you pick.";
const NOTE_DOH: &str = "Encryption uses Windows automatic DoH upgrade. Windows Settings may still call it unencrypted.";

const READ_SCRIPT: &str = "$ErrorActionPreference='Stop'; [Console]::OutputEncoding=[System.Text.Encoding]::UTF8; \
$doh = $null; try { $doh = @(Get-DnsClientDohServerAddress | Where-Object { $_.ServerAddress -notlike '*:*' } | ForEach-Object { \
[pscustomobject]@{ s = [string]$_.ServerAddress; t = [string]$_.DohTemplate; f = [bool]$_.AllowFallbackToUdp; u = [bool]$_.AutoUpgrade } }) } catch { }; \
ConvertTo-Json -Compress -Depth 5 -InputObject ([pscustomobject]@{ d = $doh; a = @(Get-NetAdapter -Physical | Where-Object { $_.Status -eq 'Up' } | ForEach-Object { \
$p = Get-ItemProperty -LiteralPath ('HKLM:\\SYSTEM\\CurrentControlSet\\Services\\Tcpip\\Parameters\\Interfaces\\' + $_.InterfaceGuid); \
[pscustomobject]@{ n = [string]$_.Name; s = [string]$_.Status; d = [string]$_.InterfaceDescription; g = [string]$_.InterfaceGuid; ns = [string]$p.NameServer; \
v = @((Get-DnsClientServerAddress -InterfaceIndex $_.ifIndex -AddressFamily IPv4).ServerAddresses); \
v6 = @((Get-DnsClientServerAddress -InterfaceIndex $_.ifIndex -AddressFamily IPv6).ServerAddresses) } }) })";

pub struct WinDns<P: Powershell> {
    pub skip: Vec<String>,
    pub ps: P,
    v6: AtomicBool,
}

/// Single-quoted PowerShell literal (PS 5.1 also ends strings at typographic quotes).
fn ps_quote(s: &str) -> String {
    let mut out = String::from("'");
    for c in s.chars() {
        if matches!(c, '\'' | '\u{2018}'..='\u{201B}') {
            out.push(c);
        }
        out.push(c);
    }
    out.push('\'');
    out
}

fn ip_list(ips: &[IpAddr]) -> String {
    let v: Vec<String> = ips.iter().map(|i| ps_quote(&i.to_string())).collect();
    v.join(",")
}

/// Interface GUID and the static IPv4 servers to put back (empty = DHCP).
type Link = (String, Vec<IpAddr>);

fn valid_guid(s: &str) -> bool {
    s.len() == 38
        && s.strip_prefix('{')
            .and_then(|s| s.strip_suffix('}'))
            .is_some_and(|s| s.chars().all(|c| c.is_ascii_hexdigit() || c == '-'))
}

fn links(s: &Snapshot) -> Result<Vec<Link>, Change> {
    if s.links.is_empty() || !s.links.iter().all(|l| valid_guid(&l.id)) {
        return Err(Change::Failed(
            "The saved network adapters are not usable.".into(),
        ));
    }
    Ok(s.links
        .iter()
        .map(|l| {
            let mut servers = l.servers.clone();
            servers.retain(|i| !l.auto && i.is_ipv4());
            (l.id.clone(), servers)
        })
        .collect())
}

/// Sets `$nic0`, `$nic1`, ... to the current index of each link (empty = gone).
fn find_nics(links: &[Link]) -> String {
    let mut s = String::from(
        "$nics = @(Get-NetAdapter -Physical | Where-Object { $_.Status -ne 'Not Present' })\n",
    );
    for (n, (guid, _)) in links.iter().enumerate() {
        s += &format!(
            "$nic{n} = ($nics | Where-Object {{ $_.InterfaceGuid -eq {} }}).ifIndex\n",
            ps_quote(guid)
        );
    }
    let any: Vec<String> = (0..links.len()).map(|n| format!("$nic{n}")).collect();
    s + &format!(
        "if (-not ({})) {{ exit {EXIT_NO_ADAPTER} }}\n",
        any.join(" -or ")
    )
}

fn set_static(n: usize, servers: &[IpAddr]) -> String {
    format!(
        "if ($nic{n}) {{ Set-DnsClientServerAddress -InterfaceIndex $nic{n} -ServerAddresses {} }}",
        ip_list(servers)
    )
}

/// Each link is tried even if an earlier one fails; failures set `$partial`.
fn restore_lines(links: &[Link]) -> String {
    links
        .iter()
        .enumerate()
        .map(|(n, (_, servers))| {
            let cmd = if servers.is_empty() {
                // Not -ResetServerAddresses: that would reset IPv6 too.
                format!("if ($nic{n}) {{ & \"$env:SystemRoot\\System32\\netsh.exe\" interface ipv4 set dnsservers name=$nic{n} source=dhcp | Out-Null; if ($LASTEXITCODE -ne 0) {{ throw 'netsh' }} }}")
            } else {
                set_static(n, servers)
            };
            format!("try {{ {cmd} }} catch {{ $partial = $true }}\n")
        })
        .collect()
}

/// Makes the DoH list hold exactly `entry` for this server.
fn doh_line(server: &IpAddr, entry: Option<&DohEntry>) -> String {
    let a = ps_quote(&server.to_string());
    let has =
        format!("Get-DnsClientDohServerAddress -ServerAddress {a} -ErrorAction SilentlyContinue");
    match entry {
        Some(e) => {
            let args = format!(
                "-ServerAddress {a} -DohTemplate {} -AllowFallbackToUdp ${} -AutoUpgrade ${}",
                ps_quote(&e.template),
                e.fallback,
                e.upgrade
            );
            format!(
                "if ({has}) {{ Set-DnsClientDohServerAddress {args} | Out-Null }} else {{ Add-DnsClientDohServerAddress {args} | Out-Null }}"
            )
        }
        None => format!(
            "if ({has}) {{ Remove-DnsClientDohServerAddress -ServerAddress {a} -Confirm:$false | Out-Null }}"
        ),
    }
}

fn restore_script(links: &[Link], doh: &[DohChange]) -> String {
    let doh: String = doh
        .iter()
        .map(|c| {
            let line = doh_line(&c.server, c.new.as_ref());
            format!("try {{ {line} }} catch {{ $partial = $true }}\n")
        })
        .collect();
    format!(
        "$ErrorActionPreference='Stop'; $partial = $false\n{}{doh}{}try {{ Clear-DnsClientCache }} catch {{ }}\nif ($partial) {{ exit {EXIT_PARTIAL} }}\nexit 0\n",
        find_nics(links),
        restore_lines(links)
    )
}

/// `servers` are IPv4 only; new DoH templates have passed `valid_template`.
fn apply_script(servers: &[IpAddr], doh: &[DohChange], before: &[Link], encrypt: bool) -> String {
    // `-Server` may go out as plain DNS, so also look up the way programs do:
    // without fallback a blocked DoH address would leave them with no DNS.
    let system = if encrypt {
        format!(
            "if ($ok) {{ Clear-DnsClientCache; try {{ $ok = [bool](Resolve-DnsName -Name '{TEST_NAME}' -Type A -DnsOnly -NoHostsFile) }} catch {{ $ok = $false }} }}\n    "
        )
    } else {
        String::new()
    };
    let (mut set, mut undo) = (String::new(), String::new());
    for c in doh {
        set += &format!("  {}\n", doh_line(&c.server, c.new.as_ref()));
        undo += &format!(
            "try {{ {} }} catch {{ $partial = $true }}\n",
            doh_line(&c.server, c.old.as_ref())
        );
    }
    for n in 0..before.len() {
        set += &format!("  {}\n", set_static(n, servers));
    }
    format!(
        "$ErrorActionPreference='Stop'; $partial = $false; $ok = $false\n\
{nics}try {{\n{set}  Clear-DnsClientCache\n  \
for ($i = 0; $i -lt 3 -and -not $ok; $i++) {{\n    \
foreach ($s in {list}) {{ try {{ if (Resolve-DnsName -Name '{TEST_NAME}' -Type A -Server $s -DnsOnly -NoHostsFile -QuickTimeout) {{ $ok = $true; break }} }} catch {{ }} }}\n    \
{system}if (-not $ok) {{ Start-Sleep -Seconds 1 }}\n  \
}}\n\
}} catch {{ $ok = $false }}\n\
if ($ok) {{ exit 0 }}\n\
{restore}{undo}try {{ Clear-DnsClientCache }} catch {{ }}\n\
if ($partial) {{ exit {EXIT_PARTIAL} }}\n\
exit {EXIT_ROLLED_BACK}\n",
        nics = find_nics(before),
        list = ip_list(servers),
        restore = restore_lines(before),
    )
}

fn valid_template(t: &str) -> bool {
    t.len() <= 300
        && t.strip_prefix("https://").is_some_and(|r| !r.is_empty())
        && t.chars()
            .all(|c| c.is_ascii_graphic() && !"'\"`".contains(c))
}

fn bad_template(doh: &[DohChange]) -> Option<Change> {
    doh.iter()
        .filter_map(|c| c.new.as_ref())
        .any(|e| !valid_template(&e.template))
        .then(|| Change::Failed("The encrypted DNS address is not a valid https address.".into()))
}

type Rule = (String, Vec<IpAddr>);

fn check_rules(
    rules: &[SiteRule],
    valid: impl Fn(&str) -> Option<String>,
) -> Result<Vec<Rule>, Change> {
    rules
        .iter()
        .map(|r| match valid(&r.domain) {
            Some(d) if !r.servers.is_empty() => Ok((d, r.servers.clone())),
            _ => Err(Change::Failed(
                "A site rule has a bad domain or no DNS server.".into(),
            )),
        })
        .collect()
}

/// Replaces the rules commented with our marker; puts the old ones back on any error.
fn rules_script(rules: &[Rule]) -> String {
    let add: String = rules
        .iter()
        .map(|(d, s)| format!("  N {} {}\n", ps_quote(d), ip_list(s)))
        .collect();
    let m = ps_quote(MARKER);
    format!(
        "$ErrorActionPreference='Stop'\n\
function Ours {{ @(Get-DnsClientNrptRule | Where-Object {{ $_.Comment -eq {m} }}) }}\n\
function Drop-Ours {{ Ours | ForEach-Object {{ Remove-DnsClientNrptRule -Name $_.Name -Force }} }}\n\
function N($d, $s) {{ Add-DnsClientNrptRule -Namespace $d,\".$d\" -NameServers $s -Comment {m} }}\n\
try {{ $old = Ours }} catch {{ exit 1 }}\n\
try {{\n  Drop-Ours\n{add}  Clear-DnsClientCache\n  exit 0\n}} catch {{\n  \
try {{ Drop-Ours; foreach ($r in $old) {{ Add-DnsClientNrptRule -Namespace $r.Namespace -NameServers @($r.NameServers | ForEach-Object {{ \"$_\" }}) -Comment {m} }} }} catch {{ exit {EXIT_PARTIAL} }}\n  \
exit {EXIT_ROLLED_BACK}\n}}\n"
    )
}

/// The parsed snapshot and whether any adapter has real IPv6 DNS servers.
fn parse(json: &str, skip: &[String]) -> Option<(Snapshot, bool)> {
    let root: serde_json::Value = serde_json::from_str(json.trim()).ok()?;
    let rows = root.get("a")?.as_array()?;
    let doh = root.get("d").and_then(|d| d.as_array()).and_then(|d| {
        d.iter()
            .map(|e| {
                Some(DohEntry {
                    server: e.get("s")?.as_str()?.parse().ok()?,
                    template: e.get("t")?.as_str()?.into(),
                    fallback: e.get("f")?.as_bool()?,
                    upgrade: e.get("u")?.as_bool()?,
                })
            })
            .collect()
    });
    let (mut out, mut v6) = (Vec::new(), false);
    for r in rows {
        let text = |k: &str| r.get(k)?.as_str();
        let list = |k: &str| {
            let a = r.get(k)?.as_array()?;
            Some(a.iter().filter_map(|x| x.as_str()))
        };
        let (name, desc) = (text("n")?, text("d")?);
        let hay = format!("{name}\n{desc}").to_lowercase();
        if text("s")? != "Up" || skip.iter().any(|s| hay.contains(s.as_str())) {
            continue;
        }
        // fec0:0:0:ffff::1-3 are Windows placeholders, not configured servers.
        v6 |= list("v6")?.any(|a| !a.to_lowercase().starts_with("fec0:0:0:ffff:"));
        let fixed: Vec<&str> = text("ns")?
            .split([',', ' '])
            .filter(|s| !s.is_empty())
            .collect();
        let auto = fixed.is_empty();
        let raw: Vec<&str> = if auto { list("v")?.collect() } else { fixed };
        // An unreadable address would make "restore" lossy, so it fails the read.
        let servers = raw
            .iter()
            .map(|s| s.parse().ok())
            .collect::<Option<Vec<IpAddr>>>()?;
        out.push(LinkDns {
            id: text("g")?.to_string(),
            name: name.to_string(),
            servers,
            auto,
            extra: false,
            ignore_auto: None,
        });
    }
    Some((Snapshot { links: out, doh }, v6))
}

impl<P: Powershell> WinDns<P> {
    pub fn new(skip: Vec<String>, ps: P) -> Self {
        Self {
            skip,
            ps,
            v6: AtomicBool::new(false),
        }
    }

    fn elevate(&self, script: &str) -> Change {
        let fail = |m: &str| Change::Failed(m.into());
        if script.len() > MAX_SCRIPT {
            return fail("Too many changes for one step. Remove some site rules.");
        }
        match self.ps.run_elevated(script, ELEVATED_TIMEOUT) {
            Elevated::Exit(0) => Change::Applied,
            Elevated::Exit(EXIT_ROLLED_BACK) => Change::RolledBack,
            Elevated::Cancelled => Change::NeedsAdmin,
            Elevated::Exit(EXIT_PARTIAL) => {
                fail("The change failed and the old settings could not be fully restored.")
            }
            Elevated::Exit(EXIT_NO_ADAPTER) => {
                fail("The network adapter these settings belong to is not connected.")
            }
            Elevated::Exit(-1) => fail("Windows did not finish in time. Check the DNS settings."),
            Elevated::Exit(_) => fail("The change failed. Check the DNS settings."),
            Elevated::LaunchFailed(_) => fail("Windows could not start the administrator step."),
        }
    }

    fn put_back(&self, s: &Snapshot, doh: &[DohChange]) -> Change {
        if let Some(bad) = bad_template(doh) {
            return bad;
        }
        match links(s) {
            Ok(l) => self.elevate(&restore_script(&l, doh)),
            Err(e) => e,
        }
    }
}

impl<P: Powershell> DnsBackend for WinDns<P> {
    fn read(&self) -> Result<Snapshot, String> {
        let err = || "Could not read the DNS settings.".to_string();
        let (rc, out) = self.ps.run(READ_SCRIPT, PS_TIMEOUT);
        if rc != 0 {
            return Err(err());
        }
        let (snapshot, v6) = parse(&out, &self.skip).ok_or_else(err)?;
        self.v6.store(v6, Ordering::Relaxed);
        Ok(snapshot)
    }

    fn apply(&self, t: &Target, before: &Snapshot, doh: &[DohChange]) -> Change {
        let servers: Vec<IpAddr> = t.servers.iter().copied().filter(IpAddr::is_ipv4).collect();
        if servers.is_empty() {
            return Change::Unsupported("Only IPv4 DNS servers can be set on Windows.");
        }
        if let Some(bad) = bad_template(doh) {
            return bad;
        }
        match links(before) {
            Ok(l) => self.elevate(&apply_script(&servers, doh, &l, t.doh.is_some())),
            Err(e) => e,
        }
    }

    fn auto(&self, before: &Snapshot, doh: &[DohChange]) -> Change {
        let mut s = before.clone();
        s.links.iter_mut().for_each(|l| l.auto = true);
        self.put_back(&s, doh)
    }

    fn restore(&self, s: &Snapshot, doh: &[DohChange]) -> Change {
        self.put_back(s, doh)
    }

    fn set_rules(&self, rules: &[SiteRule]) -> Change {
        match check_rules(rules, nw_dns::valid_domain) {
            Ok(r) => self.elevate(&rules_script(&r)),
            Err(e) => e,
        }
    }

    fn caps(&self) -> Caps {
        Caps {
            doh: true,
            rules: true,
            note: Some(if self.v6.load(Ordering::Relaxed) {
                NOTE_V6
            } else {
                NOTE_DOH
            }),
        }
    }
}

#[cfg(test)]
#[path = "win_tests.rs"]
mod tests;
