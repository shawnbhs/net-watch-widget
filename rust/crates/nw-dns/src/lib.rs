//! nw-dns: resolver presets, validation, DNS wire probes, speed test, site test
//! and diagnosis. Read-only: nothing here changes the machine.

mod bench;
mod diagnose;
mod net;
mod site;
mod wire;

#[cfg(test)]
mod logic_tests;
#[cfg(test)]
mod wire_tests;

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::time::Duration;

use serde::Serialize;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    /// Opens sanctioned sites through its own proxy servers.
    Unblock,
    Public,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Resolver {
    pub id: String,
    pub name: String,
    pub servers: Vec<IpAddr>,
    /// https DoH template.
    pub doh: Option<String>,
    pub kind: Kind,
    pub custom: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Answer {
    pub ips: Vec<Ipv4Addr>,
    pub rcode: u8,
    pub ms: u32,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ProbeError {
    Timeout,
    Io(String),
    Malformed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct BenchRow {
    pub id: String,
    pub ms: Option<u32>,
    /// Percent, 0..=100.
    pub loss: u8,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Verdict {
    Opens,
    Filtered,
    Sanctioned,
    DnsFailed,
    ConnectFailed,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct SiteRow {
    pub id: String,
    pub verdict: Verdict,
    pub ms: Option<u32>,
    pub http: Option<u16>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum Cause {
    Healthy,
    NoLink,
    NoInternet,
    DnsBroken,
    Filtered,
    Sanctioned,
    SiteDown,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Step {
    pub name: String,
    pub ok: bool,
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize)]
pub struct Diagnosis {
    pub cause: Cause,
    pub steps: Vec<Step>,
}

fn preset(id: &str, name: &str, servers: [[u8; 4]; 2], doh: Option<&str>, kind: Kind) -> Resolver {
    Resolver {
        id: id.into(),
        name: name.into(),
        servers: servers.map(|s| IpAddr::V4(s.into())).to_vec(),
        doh: doh.map(Into::into),
        kind,
        custom: false,
    }
}

pub fn presets() -> Vec<Resolver> {
    use Kind::{Public, Unblock};
    vec![
        preset(
            "shecan",
            "Shecan",
            [[178, 22, 122, 100], [185, 51, 200, 2]],
            Some("https://free.shecan.ir/dns-query"),
            Unblock,
        ),
        preset(
            "electro",
            "Electro",
            [[78, 157, 42, 100], [78, 157, 42, 101]],
            None,
            Unblock,
        ),
        // 185.55.225.25 is listed too, but it did not answer (2026-12-30).
        preset(
            "begzar",
            "Begzar",
            [[185, 55, 226, 26], [185, 55, 224, 24]],
            None,
            Unblock,
        ),
        preset(
            "radar",
            "Radar",
            [[10, 202, 10, 10], [10, 202, 10, 11]],
            None,
            Unblock,
        ),
        // No DoH: secondary sources disagree on whether 403 supports it.
        preset(
            "403",
            "403",
            [[10, 202, 10, 202], [10, 202, 10, 102]],
            None,
            Unblock,
        ),
        preset(
            "cloudflare",
            "Cloudflare",
            [[1, 1, 1, 1], [1, 0, 0, 1]],
            Some("https://cloudflare-dns.com/dns-query"),
            Public,
        ),
        preset(
            "google",
            "Google",
            [[8, 8, 8, 8], [8, 8, 4, 4]],
            Some("https://dns.google/dns-query"),
            Public,
        ),
        preset(
            "quad9",
            "Quad9",
            [[9, 9, 9, 9], [149, 112, 112, 112]],
            Some("https://dns.quad9.net/dns-query"),
            Public,
        ),
        preset(
            "adguard",
            "AdGuard",
            [[94, 140, 14, 14], [94, 140, 15, 15]],
            Some("https://dns.adguard-dns.com/dns-query"),
            Public,
        ),
        preset(
            "opendns",
            "OpenDNS",
            [[208, 67, 222, 222], [208, 67, 220, 220]],
            Some("https://doh.opendns.com/dns-query"),
            Public,
        ),
        preset(
            "controld",
            "Control D",
            [[76, 76, 2, 0], [76, 76, 10, 0]],
            Some("https://freedns.controld.com/p0"),
            Public,
        ),
    ]
}

/// The lowercase form of `s` if it is a bare ASCII host name with a dot.
pub fn valid_domain(s: &str) -> Option<String> {
    let s = s.trim();
    let host = s.strip_suffix('.').unwrap_or(s).to_ascii_lowercase();
    let labels: Vec<&str> = host.split('.').collect();
    let label_ok = |label: &&str| {
        (1..=63).contains(&label.len())
            && label
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-')
            && !label.starts_with('-')
            && !label.ends_with('-')
    };
    // An all-digit last label is an IPv4 address, not a name.
    let is_name = host.len() <= 253
        && labels.len() >= 2
        && labels.iter().all(label_ok)
        && !labels.last()?.bytes().all(|b| b.is_ascii_digit());
    is_name.then_some(host)
}

pub fn parse_servers(s: &str) -> Result<Vec<IpAddr>, String> {
    let words: Vec<&str> = s
        .split(|c: char| c == ',' || c.is_whitespace())
        .filter(|word| !word.is_empty())
        .collect();
    if !(1..=2).contains(&words.len()) {
        return Err("Enter one or two server addresses".into());
    }
    words.into_iter().map(parse_server).collect()
}

fn parse_server(word: &str) -> Result<IpAddr, String> {
    let ip: IpAddr = word
        .parse()
        .map_err(|_| format!("{word} is not an IP address"))?;
    let broadcast = ip == IpAddr::V4(Ipv4Addr::BROADCAST);
    if ip.is_unspecified() || ip.is_multicast() || broadcast {
        return Err(format!("{word} cannot be a DNS server"));
    }
    Ok(ip)
}

pub fn query_a(server: IpAddr, host: &str, timeout: Duration) -> Result<Answer, ProbeError> {
    wire::query_at(SocketAddr::new(server, 53), host, timeout)
}

/// Calls `each` once per resolver, as each one finishes.
pub fn bench(rs: &[Resolver], each: &(dyn Fn(BenchRow) + Sync)) {
    bench::run(&net::Live, rs, each);
}

/// Calls `each` once per resolver, as each one finishes.
pub fn site_test(host: &str, rs: &[Resolver], each: &(dyn Fn(SiteRow) + Sync)) {
    site::run(&net::Live, host, rs, each);
}

pub fn diagnose(host: Option<&str>, system: &[IpAddr], gateway: Option<IpAddr>) -> Diagnosis {
    diagnose::run(&net::Live, host, system, gateway)
}
