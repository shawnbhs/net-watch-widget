//! Walks from the link up to the site and names the first thing that is wrong.

use std::net::{IpAddr, SocketAddr};
use std::thread;

use crate::net::Net;
use crate::site::{Lookup, lookup, visit};
use crate::{Cause, Diagnosis, Step, Verdict, presets, valid_domain};

/// Asked for when no site is being diagnosed.
const PROBE_HOST: &str = "www.google.com";
const INTERNET: [([u8; 4], u16); 2] = [([1, 1, 1, 1], 443), ([8, 8, 8, 8], 443)];
const OUTSIDE_BLOCKED: &str = "Outside DNS is blocked on this network";

struct Steps(Vec<Step>);

impl Steps {
    fn add(&mut self, name: &str, ok: bool) {
        self.0.push(Step {
            name: name.into(),
            ok,
        });
    }

    fn end(self, cause: Cause) -> Diagnosis {
        Diagnosis {
            cause,
            steps: self.0,
        }
    }
}

/// The best that any preset resolver says; `Silent` only if all of them are.
fn outside_lookup(net: &dyn Net, host: &str) -> Lookup {
    let replies: Vec<Lookup> = thread::scope(|scope| {
        let asked: Vec<_> = presets()
            .into_iter()
            .map(|r| scope.spawn(move || lookup(net, &r.servers[..1], host)))
            .collect();
        asked.into_iter().filter_map(|t| t.join().ok()).collect()
    });
    let rank = |reply: &Lookup| match reply {
        Lookup::Public(_) => 3,
        Lookup::Unusable => 2,
        Lookup::BlockPage => 1,
        Lookup::Silent => 0,
    };
    replies
        .into_iter()
        .max_by_key(rank)
        .unwrap_or(Lookup::Silent)
}

pub(crate) fn run(
    net: &dyn Net,
    host: Option<&str>,
    system: &[IpAddr],
    gateway: Option<IpAddr>,
) -> Diagnosis {
    let mut steps = Steps(Vec::new());
    let site = host.map(valid_domain);
    if site == Some(None) {
        steps.add("Site name is valid", false);
        return steps.end(Cause::SiteDown);
    }
    let site = site.flatten();
    let name = site.as_deref().unwrap_or(PROBE_HOST);

    let outside = outside_lookup(net, name);
    let online = outside != Lookup::Silent
        || INTERNET
            .iter()
            .any(|&addr| net.connects(SocketAddr::from(addr)));
    // A VPN link may report no gateway, so being online also proves the link.
    let linked = online || gateway.is_some();
    steps.add("Network link", linked);
    if !linked {
        return steps.end(Cause::NoLink);
    }
    steps.add("Internet connection", online);
    if !online {
        return steps.end(Cause::NoInternet);
    }

    let local = lookup(net, system, name);
    steps.add("System DNS answers", local != Lookup::Silent);
    if outside == Lookup::Silent {
        steps.add(OUTSIDE_BLOCKED, false);
    } else {
        steps.add("Outside DNS answers", true);
    }

    let ip = match local {
        Lookup::Silent => return steps.end(Cause::DnsBroken),
        Lookup::BlockPage => {
            steps.add("Site gets its real address", false);
            return steps.end(Cause::Filtered);
        }
        Lookup::Unusable => {
            steps.add("System DNS gives a usable address", false);
            let elsewhere = matches!(outside, Lookup::Public(_));
            return steps.end(if elsewhere || site.is_none() {
                Cause::DnsBroken
            } else {
                Cause::SiteDown
            });
        }
        Lookup::Public(ip) => ip,
    };
    let Some(site) = site else {
        return steps.end(Cause::Healthy);
    };
    let (verdict, _) = visit(net, ip, &site);
    steps.add("Site opens", verdict == Verdict::Opens);
    steps.end(match verdict {
        Verdict::Opens => Cause::Healthy,
        Verdict::Filtered => Cause::Filtered,
        Verdict::Sanctioned => Cause::Sanctioned,
        Verdict::DnsFailed | Verdict::ConnectFailed => Cause::SiteDown,
    })
}
