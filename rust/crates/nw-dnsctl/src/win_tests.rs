use super::*;
use crate::LinkDns;
use std::sync::Mutex;
use std::time::Duration;

struct Fake {
    out: (i32, String),
    res: Elevated,
    ran: Mutex<Vec<String>>,
}

impl Powershell for Fake {
    fn run(&self, _s: &str, _t: Duration) -> (i32, String) {
        self.out.clone()
    }
    fn run_elevated(&self, s: &str, _t: Duration) -> Elevated {
        self.ran.lock().unwrap().push(s.to_string());
        self.res
    }
}

fn dns(res: Elevated, out: &str) -> WinDns<Fake> {
    WinDns::new(
        vec!["vethernet".into(), "wireguard".into()],
        Fake {
            out: (0, out.into()),
            res,
            ran: Mutex::new(Vec::new()),
        },
    )
}

fn ran(d: &WinDns<Fake>) -> Vec<String> {
    d.ps.ran.lock().unwrap().clone()
}

fn ip(s: &str) -> IpAddr {
    s.parse().unwrap()
}

fn snap() -> Snapshot {
    let link = |id: &str, servers: &[&str], auto| LinkDns {
        id: id.into(),
        name: "x'; evil".into(),
        servers: servers.iter().map(|s| ip(s)).collect(),
        auto,
        extra: false,
        ignore_auto: None,
    };
    Snapshot {
        doh: None,
        links: vec![
            link(G5, &["4.2.2.2", "4.2.2.1"], false),
            link(G9, &["192.168.1.1"], true),
        ],
    }
}

/// Our DoH entry for 1.1.1.1, which had none before.
fn doh(template: &str) -> Vec<DohChange> {
    vec![DohChange {
        server: ip("1.1.1.1"),
        old: None,
        new: Some(DohEntry {
            server: ip("1.1.1.1"),
            template: template.into(),
            fallback: false,
            upgrade: true,
        }),
    }]
}

fn target(doh: Option<&str>) -> Target {
    Target {
        servers: vec![ip("1.1.1.1"), ip("2606:4700:4700::1111"), ip("1.0.0.1")],
        doh: doh.map(String::from),
    }
}

const G5: &str = "{00000000-0000-0000-0000-000000000005}";
const G9: &str = "{00000000-0000-0000-0000-000000000009}";
const STATIC5: &str =
    "Set-DnsClientServerAddress -InterfaceIndex $nic0 -ServerAddresses '4.2.2.2','4.2.2.1'";
const DHCP9: &str = "ipv4 set dnsservers name=$nic1 source=dhcp";

#[test]
fn read_keeps_physical_up_links_and_tells_static_from_dhcp() {
    let json = r#"{"d":[{"s":"1.1.1.1","t":"https://x/q","f":false,"u":true}],"a":[
      {"n":"Wi-Fi","s":"Up","d":"Intel","g":"{00000000-0000-0000-0000-000000000005}","v":["9.9.9.9"],"ns":"4.2.2.2,4.2.2.1","v6":["fec0:0:0:ffff::1"]},
      {"n":"Ethernet","s":"Up","d":"Realtek","g":"{00000000-0000-0000-0000-000000000009}","v":["192.168.1.1"],"ns":"","v6":[]},
      {"n":"Ethernet 2","s":"Disconnected","d":"Realtek","g":"{00000000-0000-0000-0000-000000000010}","v":[],"ns":"","v6":[]},
      {"n":"vEthernet (WSL)","s":"Up","d":"Hyper-V","g":"{00000000-0000-0000-0000-000000000011}","v":[],"ns":"","v6":[]}]}"#;
    let d = dns(Elevated::Cancelled, json);
    let s = d.read().unwrap();
    let got: Vec<_> = s
        .links
        .iter()
        .map(|l| (l.id.as_str(), l.servers.clone(), l.auto))
        .collect();
    assert_eq!(
        got,
        vec![
            (G5, vec![ip("4.2.2.2"), ip("4.2.2.1")], false),
            (G9, vec![ip("192.168.1.1")], true),
        ]
    );
    assert_eq!(
        s.doh.unwrap()[0],
        doh("https://x/q")[0].new.clone().unwrap()
    );
    assert!(ran(&d).is_empty());
    assert!(!d.caps().note.unwrap().contains("IPv6"), "placeholders");
}

#[test]
fn read_surfaces_ipv6_dns_and_rejects_failure() {
    let json = r#"{"d":null,"a":[{"n":"Wi-Fi","s":"Up","d":"Intel","g":"{00000000-0000-0000-0000-000000000005}","v":[],"ns":"","v6":["2001:db8::1"]}]}"#;
    let d = dns(Elevated::Cancelled, json);
    d.read().unwrap();
    assert!(d.caps().note.unwrap().contains("IPv6"));
    assert!(dns(Elevated::Cancelled, "garbage").read().is_err());
    let bad = r#"{"d":null,"a":[{"n":"Wi-Fi","s":"Up","d":"Intel","g":"{00000000-0000-0000-0000-000000000005}","v":[],"ns":"junk","v6":[]}]}"#;
    assert!(dns(Elevated::Cancelled, bad).read().is_err());
}

#[test]
fn apply_is_one_script_that_verifies_and_restores() {
    let d = dns(Elevated::Exit(0), "");
    assert_eq!(d.apply(&target(None), &snap(), &[]), Change::Applied);
    let s = ran(&d);
    assert_eq!(s.len(), 1);
    let s = &s[0];
    assert!(s.contains("-InterfaceIndex $nic0 -ServerAddresses '1.1.1.1','1.0.0.1'"));
    assert!(s.contains("-InterfaceIndex $nic1 -ServerAddresses '1.1.1.1','1.0.0.1'"));
    assert!(s.contains(STATIC5) && s.contains(DHCP9));
    assert!(s.contains("Clear-DnsClientCache") && s.contains("Resolve-DnsName"));
    assert!(s.contains("$i -lt 3") && s.contains("exit 10") && s.contains("exit 11"));
    assert!(!s.contains("2606:") && !s.contains("evil") && !s.contains("-ResetServerAddresses"));
    // Plain DNS must not depend on the DoH cmdlets existing.
    assert!(!s.contains("DohServerAddress") && !s.contains("-Type A -DnsOnly"));
}

#[test]
fn apply_doh_registers_and_undoes() {
    let d = dns(Elevated::Exit(0), "");
    let t = "https://dns.example/dns-query{?dns}";
    d.apply(&target(Some(t)), &snap(), &doh(t));
    let s = &ran(&d)[0];
    assert!(s.contains("Add-DnsClientDohServerAddress -ServerAddress '1.1.1.1' -DohTemplate 'https://dns.example/dns-query{?dns}' -AllowFallbackToUdp $false -AutoUpgrade $true"));
    assert!(s.contains("Remove-DnsClientDohServerAddress -ServerAddress '1.1.1.1'"));
    assert!(s.contains("-Type A -DnsOnly"), "system path is checked");
}

#[test]
fn bad_input_never_reaches_an_elevated_script() {
    let d = dns(Elevated::Exit(0), "");
    for t in ["http://x/q", "https://x/ q", "https://x/\u{2019};calc"] {
        assert!(matches!(
            d.apply(&target(Some(t)), &snap(), &doh(t)),
            Change::Failed(_)
        ));
    }
    let mut s = snap();
    s.links[0].id = "5; calc".into();
    assert!(matches!(d.apply(&target(None), &s, &[]), Change::Failed(_)));
    assert!(matches!(d.restore(&s, &[]), Change::Failed(_)));
    assert!(matches!(
        d.restore(&snap(), &doh("http://x")),
        Change::Failed(_)
    ));
    assert!(matches!(
        d.auto(&Snapshot::default(), &[]),
        Change::Failed(_)
    ));
    let v6 = Target {
        servers: vec![ip("::1")],
        doh: None,
    };
    assert!(matches!(d.apply(&v6, &snap(), &[]), Change::Unsupported(_)));
    assert!(ran(&d).is_empty());
    assert_eq!(ps_quote("a'\u{2019}b"), "'a''\u{2019}\u{2019}b'");
}

#[test]
fn restore_is_exact_and_auto_is_all_dhcp() {
    let d = dns(Elevated::Exit(0), "");
    assert_eq!(d.restore(&snap(), &[]), Change::Applied);
    assert_eq!(d.auto(&snap(), &[]), Change::Applied);
    let s = ran(&d);
    assert_eq!(s.len(), 2);
    assert!(s[0].contains(STATIC5) && s[0].contains(DHCP9));
    assert!(s[1].contains("ipv4 set dnsservers name=$nic0 source=dhcp") && s[1].contains(DHCP9));
    assert!(!s[1].contains("Set-DnsClientServerAddress"));
}

#[test]
fn exit_codes_map_to_changes() {
    let go = |r| dns(r, "").apply(&target(None), &snap(), &[]);
    assert_eq!(go(Elevated::Cancelled), Change::NeedsAdmin);
    assert_eq!(go(Elevated::Exit(10)), Change::RolledBack);
    for r in [
        Elevated::Exit(-1),
        Elevated::Exit(11),
        Elevated::Exit(12),
        Elevated::Exit(1),
        Elevated::LaunchFailed(2),
    ] {
        assert!(matches!(go(r), Change::Failed(_)), "{r:?}");
    }
}

#[test]
fn rules_are_validated_then_only_ours_are_replaced() {
    let rule = |d: &str, s: &[&str]| SiteRule {
        domain: d.into(),
        servers: s.iter().map(|x| ip(x)).collect(),
    };
    let lower = |d: &str| (!d.contains('\'')).then(|| d.to_lowercase());
    let ok = check_rules(&[rule("Example.COM", &["1.1.1.1"])], lower).unwrap();
    assert!(check_rules(&[rule("a'b", &["1.1.1.1"])], lower).is_err());
    assert!(check_rules(&[rule("a.com", &[])], lower).is_err());
    let s = rules_script(&ok);
    assert!(s.contains("-Comment 'NetWatch'") && s.contains("N 'example.com' '1.1.1.1'"));
    assert!(s.contains("Where-Object { $_.Comment -eq 'NetWatch' }"));
    assert!(s.contains("exit 10"));
    let d = dns(Elevated::Exit(0), "");
    assert_eq!(d.set_rules(&[]), Change::Applied);
    assert_eq!(ran(&d).len(), 1);
}

#[test]
fn oversized_script_is_refused() {
    let many: Vec<_> = (0..500)
        .map(|i| (format!("site{i}.example.com"), vec![ip("1.1.1.1")]))
        .collect();
    let d = dns(Elevated::Exit(0), "");
    assert!(matches!(d.elevate(&rules_script(&many)), Change::Failed(_)));
    assert!(ran(&d).is_empty());
}

/// The generated scripts run in a real PowerShell. Every command that could
/// touch the system is replaced by a stub that only prints.
#[cfg(windows)]
#[test]
fn scripts_run_in_powershell_against_stubs() {
    use std::io::Write as _;
    const STUBS: &str = r#"
function Get-NetAdapter { param([switch]$Physical) $adapters }
function Set-DnsClientServerAddress { param($InterfaceIndex, $ServerAddresses) [Console]::WriteLine("set $InterfaceIndex $ServerAddresses") }
function Netsh-Stub { $global:LASTEXITCODE = 0; [Console]::WriteLine("netsh $args") }
function Clear-DnsClientCache { }
function Start-Sleep { param($Seconds) }
function Resolve-DnsName { param($Name, $Type, $Server, [switch]$DnsOnly, [switch]$NoHostsFile, [switch]$QuickTimeout) if ($Server -or -not $blocked) { $answers } }
function Get-DnsClientDohServerAddress { param($ServerAddress) $false }
function Set-DnsClientDohServerAddress { throw 'unexpected' }
function Add-DnsClientDohServerAddress { param($ServerAddress, $DohTemplate, $AllowFallbackToUdp, $AutoUpgrade) [Console]::WriteLine("doh $ServerAddress $AutoUpgrade") }
function Remove-DnsClientDohServerAddress { throw 'unexpected' }
"#;
    let run_with = |script: &str, adapters: &[(&str, u32)], answers: bool, blocked: bool| {
        let rows: Vec<String> = adapters
            .iter()
            .map(|(g, i)| {
                format!("[pscustomobject]@{{InterfaceGuid='{g}';ifIndex={i};Status='Up'}}")
            })
            .collect();
        let netsh = "& \"$env:SystemRoot\\System32\\netsh.exe\"";
        let body = format!(
            "$adapters = @({}); $answers = ${answers}; $blocked = ${blocked}\n{STUBS}{}",
            rows.join(","),
            script.replace(netsh, "Netsh-Stub")
        );
        assert!(!body.contains("netsh.exe"));
        let mut file = tempfile::Builder::new().suffix(".ps1").tempfile().unwrap();
        file.write_all(body.as_bytes()).unwrap();
        let path = file.into_temp_path();
        let out = std::process::Command::new("powershell.exe")
            .args([
                "-NoProfile",
                "-NonInteractive",
                "-ExecutionPolicy",
                "Bypass",
                "-File",
            ])
            .arg(&path)
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout).replace("\r\n", "\n");
        (out.status.code().unwrap(), text)
    };
    let d = dns(Elevated::Exit(0), "");
    d.apply(&target(None), &snap(), &doh("https://x/q"));
    d.restore(&snap(), &[]);
    d.apply(&target(Some("https://x/q")), &snap(), &doh("https://x/q"));
    let scripts = ran(&d);
    let run = |s: &str, a: &[(&str, u32)], answers| run_with(s, a, answers, false);
    // Windows gave both adapters new numbers since the snapshot.
    let both = [(G9, 90), (G5, 50)];
    let set = "doh 1.1.1.1 True\nset 50 1.1.1.1 1.0.0.1\nset 90 1.1.1.1 1.0.0.1\n";
    let back = "set 50 4.2.2.2 4.2.2.1\nnetsh interface ipv4 set dnsservers name=90 source=dhcp\n";
    assert_eq!(run(&scripts[0], &both, true), (0, set.into()));
    assert_eq!(run(&scripts[0], &both, false), (10, format!("{set}{back}")));
    assert_eq!(run(&scripts[1], &both, true), (0, back.into()));
    // Encrypted: the server answers, but the system cannot use it.
    assert_eq!(run(&scripts[2], &both, true), (0, set.into()));
    assert_eq!(
        run_with(&scripts[2], &both, true, true),
        (10, format!("{set}{back}"))
    );
    // The adapter is gone and its old number belongs to another one.
    let other = "{00000000-0000-0000-0000-000000000077}";
    assert_eq!(
        run(&scripts[1], &[(other, 5)], true),
        (EXIT_NO_ADAPTER, String::new())
    );
}
