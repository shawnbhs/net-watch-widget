//! nw-dnsctl: read and change the DNS settings of this machine.
//! CONTROLLER-OWNED file: types, the backend trait and the OS picker. The two
//! backends live in `win.rs` and `unix.rs`; both compile on every OS (pure
//! logic over a fakeable launcher), so their tests run everywhere.

use std::net::IpAddr;

use serde::{Deserialize, Serialize};

pub mod unix;
pub mod win;

/// Name of every rule we create; rules without it are never touched.
pub const MARKER: &str = "NetWatch";
/// Exit code of an elevated script that verified, failed and rolled back.
pub const EXIT_ROLLED_BACK: i32 = 10;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Target {
    pub servers: Vec<IpAddr>,
    /// https DoH template; `None` = plain DNS.
    pub doh: Option<String>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct LinkDns {
    /// OS handle: interface GUID (Windows), connection UUID or link (Linux), service (macOS).
    pub id: String,
    pub name: String,
    pub servers: Vec<IpAddr>,
    /// Servers come from DHCP.
    pub auto: bool,
    /// `servers` were set by hand on top of the DHCP ones (NetworkManager).
    #[serde(default)]
    pub extra: bool,
    /// DHCP servers ignored for (IPv4, IPv6), when the two differ (NetworkManager).
    #[serde(default)]
    pub ignore_auto: Option<(bool, bool)>,
}

/// One entry of the machine-wide Windows DoH server list.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct DohEntry {
    pub server: IpAddr,
    pub template: String,
    pub fallback: bool,
    pub upgrade: bool,
}

/// A DoH entry to write (`None` = no entry), and what a rollback puts back.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DohChange {
    pub server: IpAddr,
    pub old: Option<DohEntry>,
    pub new: Option<DohEntry>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Snapshot {
    pub links: Vec<LinkDns>,
    /// IPv4 entries of the DoH list; `None` = unknown or not on this OS.
    #[serde(default)]
    pub doh: Option<Vec<DohEntry>>,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct SiteRule {
    pub domain: String,
    pub servers: Vec<IpAddr>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Change {
    Applied,
    RolledBack,
    NeedsAdmin,
    Unsupported(&'static str),
    Failed(String),
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Caps {
    pub doh: bool,
    pub rules: bool,
    pub note: Option<&'static str>,
}

pub trait DnsBackend: Send + Sync {
    /// Physical, connected links only. No elevation.
    fn read(&self) -> Result<Snapshot, String>;
    /// Set, verify, and roll back to `before` inside one elevated script.
    fn apply(&self, t: &Target, before: &Snapshot, doh: &[DohChange]) -> Change;
    /// Back to DHCP on every link of `before`.
    fn auto(&self, before: &Snapshot, doh: &[DohChange]) -> Change;
    /// The links of this snapshot, plus the DoH changes.
    fn restore(&self, s: &Snapshot, doh: &[DohChange]) -> Change;
    /// Replace OUR per-site rules with `rules`.
    fn set_rules(&self, rules: &[SiteRule]) -> Change;
    fn caps(&self) -> Caps;
}

/// The backend of this OS.
#[cfg(windows)]
pub fn system(cfg: &nw_core::Config) -> Box<dyn DnsBackend> {
    Box::new(win::WinDns::new(
        nw_netcut::net_skip(cfg),
        nw_netcut::WinPowershell::default(),
    ))
}

/// The backend of this OS.
#[cfg(unix)]
pub fn system(cfg: &nw_core::Config) -> Box<dyn DnsBackend> {
    Box::new(unix::UnixDns::new(
        nw_netcut::net_skip(cfg),
        nw_netcut::SysRunner,
        nw_netcut::Platform::current(),
    ))
}
