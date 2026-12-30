//! Does a site open through each resolver?

use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::thread;
use std::time::{Duration, Instant};

use crate::net::{Net, Reach};
use crate::{Resolver, SiteRow, Verdict, valid_domain};

const DNS_TIMEOUT: Duration = Duration::from_secs(2);

/// What a resolver said about a name, reduced to what may be done with it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Lookup {
    /// No server replied.
    Silent,
    /// A reply without an address we are willing to connect to.
    Unusable,
    /// The national block page.
    BlockPage,
    Public(Ipv4Addr),
}

fn is_block_page(ip: Ipv4Addr) -> bool {
    ip.octets()[..3] == [10, 10, 34]
}

/// Keeps a hostile answer from steering a connection into this host or its LAN.
fn is_public(ip: Ipv4Addr) -> bool {
    let [first, second, ..] = ip.octets();
    let carrier_nat = first == 100 && (64..128).contains(&second);
    !(first == 0
        || first >= 224
        || carrier_nat
        || ip.is_loopback()
        || ip.is_link_local()
        || ip.is_private())
}

/// Asks each server in turn until one replies.
pub(crate) fn lookup(net: &dyn Net, servers: &[IpAddr], host: &str) -> Lookup {
    let Some(answer) = servers
        .iter()
        .find_map(|&server| net.resolve(server, host, DNS_TIMEOUT).ok())
    else {
        return Lookup::Silent;
    };
    if answer.rcode != 0 {
        return Lookup::Unusable;
    }
    if answer.ips.iter().any(|&ip| is_block_page(ip)) {
        return Lookup::BlockPage;
    }
    // ponytail: only the first public address is tried; try the rest if one dead
    // address of many ever gives a false ConnectFailed.
    answer
        .ips
        .into_iter()
        .find(|&ip| is_public(ip))
        .map_or(Lookup::Unusable, Lookup::Public)
}

/// The verdict for one address, with the HTTP status if the site sent one.
pub(crate) fn visit(net: &dyn Net, ip: Ipv4Addr, host: &str) -> (Verdict, Option<u16>) {
    match net.reach(SocketAddr::from((ip, 443)), host) {
        Reach::Status(status @ (403 | 451)) => (Verdict::Sanctioned, Some(status)),
        Reach::Status(status) => (Verdict::Opens, Some(status)),
        Reach::ResetAfterHello => (Verdict::Filtered, None),
        Reach::Failed => (Verdict::ConnectFailed, None),
    }
}

fn test_one(net: &dyn Net, host: Option<&str>, resolver: &Resolver) -> SiteRow {
    let row = |verdict, ms, http| SiteRow {
        id: resolver.id.clone(),
        verdict,
        ms,
        http,
    };
    let Some(host) = host else {
        return row(Verdict::DnsFailed, None, None);
    };
    match lookup(net, &resolver.servers, host) {
        Lookup::Silent | Lookup::Unusable => row(Verdict::DnsFailed, None, None),
        Lookup::BlockPage => row(Verdict::Filtered, None, None),
        Lookup::Public(ip) => {
            let started = Instant::now();
            let (verdict, http) = visit(net, ip, host);
            let ms = u32::try_from(started.elapsed().as_millis()).unwrap_or(u32::MAX);
            row(verdict, http.map(|_| ms), http)
        }
    }
}

pub(crate) fn run(net: &dyn Net, host: &str, rs: &[Resolver], each: &(dyn Fn(SiteRow) + Sync)) {
    let host = valid_domain(host);
    let host = host.as_deref();
    thread::scope(|scope| {
        for resolver in rs {
            scope.spawn(move || each(test_one(net, host, resolver)));
        }
    });
}
