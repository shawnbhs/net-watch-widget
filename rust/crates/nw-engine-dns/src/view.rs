//! Pure helpers: how snapshots and links are named for the `dns` message.

use std::net::IpAddr;

use nw_dns::Resolver;
use nw_dnsctl::Snapshot;
use nw_netprobe::LinkState;

pub struct Named {
    pub id: String,
    pub name: String,
    pub servers: Vec<IpAddr>,
    pub auto: bool,
}

pub fn describe(snapshot: &Snapshot, resolvers: &[Resolver]) -> Named {
    let manual = snapshot.links.iter().find(|l| !l.auto);
    let auto = manual.is_none() && !snapshot.links.is_empty();
    let servers = manual
        .or_else(|| snapshot.links.first())
        .map(|l| l.servers.clone())
        .unwrap_or_default();
    let known = resolvers
        .iter()
        .find(|r| !servers.is_empty() && servers.iter().all(|s| r.servers.contains(s)));
    let (id, name) = match known {
        _ if auto => ("auto", "Automatic"),
        Some(r) => (r.id.as_str(), r.name.as_str()),
        None => ("unknown", "Manual DNS"),
    };
    Named {
        id: id.into(),
        name: name.into(),
        servers,
        auto,
    }
}

/// Same settings. DHCP-provided addresses may differ without a change.
pub fn same(a: &Snapshot, b: &Snapshot) -> bool {
    a.links.len() == b.links.len()
        && a.links.iter().all(|x| {
            b.links.iter().any(|y| {
                (&x.id, x.auto, x.extra, x.ignore_auto) == (&y.id, y.auto, y.extra, y.ignore_auto)
                    && (x.auto && !x.extra || x.servers == y.servers)
            })
        })
}

/// The part of `saved` about links that are connected now.
pub fn connected(saved: &Snapshot, now: &Snapshot) -> Snapshot {
    let mut s = saved.clone();
    s.links.retain(|l| now.links.iter().any(|n| n.id == l.id));
    s
}

/// `before`, plus what `old` knows about links that are not connected now, so
/// a change on one network does not forget the way back on another.
pub fn remember(old: Option<Snapshot>, mut before: Snapshot) -> Snapshot {
    let mut other = old.map(|o| o.links).unwrap_or_default();
    other.retain(|l| before.links.iter().all(|b| b.id != l.id));
    before.links.append(&mut other);
    before.links.truncate(50);
    before
}

/// FNV-1a of gateway and interface; empty when there is no network.
// ponytail: not a secret-keeping hash (private gateways can be guessed);
// use a salted SHA-256 if dns.json ever leaves the machine.
pub fn network_key(link: &LinkState) -> String {
    let Some(gateway) = link.gateway.as_deref() else {
        return String::new();
    };
    let adapter = link.adapter.as_deref().unwrap_or("");
    let hash = format!("{gateway}|{adapter}")
        .bytes()
        .fold(0xcbf2_9ce4_8422_2325_u64, |h, b| {
            (h ^ u64::from(b)).wrapping_mul(0x0100_0000_01b3)
        });
    format!("{hash:016x}")
}

/// On Windows the snapshot holds every physical adapter by alias, so a route
/// through anything else is a tunnel whatever its name (a Hyper-V switch is not).
// ponytail: elsewhere only the interface name is matched; a neutral name is missed. PPP is left out because PPPoE is not a VPN.
pub fn is_vpn(link: &LinkState, physical: &Snapshot) -> bool {
    const MARKS: [&str; 13] = [
        "tun",
        "tap",
        "wg",
        "wireguard",
        "vpn",
        "tailscale",
        "zerotier",
        "anyconnect",
        "fortinet",
        "nordlynx",
        "proton",
        "warp",
        "zt",
    ];
    link.adapter.as_deref().is_some_and(|name| {
        let tunnel = cfg!(windows)
            && !physical.links.is_empty()
            && !name.starts_with("vEthernet")
            && physical.links.iter().all(|l| l.name != name);
        let name = name.to_lowercase();
        tunnel || MARKS.iter().any(|m| name.contains(m))
    })
}
