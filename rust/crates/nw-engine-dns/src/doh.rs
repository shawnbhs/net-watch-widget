//! Windows keeps one machine-wide list of encrypted DNS servers. We change it
//! only while our own choice needs it and put the user's entries back after.

use std::collections::BTreeMap;
use std::net::IpAddr;

use nw_dnsctl::{DohChange, DohEntry, Snapshot};

use crate::Action;

/// Entries as they were before we touched them (`None` = there was none).
pub type Undo = BTreeMap<IpAddr, Option<DohEntry>>;

fn find(list: &[DohEntry], ip: IpAddr) -> Option<DohEntry> {
    list.iter().find(|e| e.server == ip).cloned()
}

fn fixed_servers(s: &Snapshot) -> impl Iterator<Item = IpAddr> {
    let manual = s.links.iter().filter(|l| !l.auto);
    manual.flat_map(|l| l.servers.iter().copied().filter(IpAddr::is_ipv4))
}

/// The entries to write for `action`, and what is left to undo afterwards.
pub fn plan(
    action: &Action,
    before: &Snapshot,
    undo: &Undo,
) -> Result<(Vec<DohChange>, Undo), String> {
    let Some(live) = &before.doh else {
        return match action {
            Action::Use { target, .. } if target.doh.is_some() => {
                Err("The encrypted DNS list of this system could not be read".into())
            }
            _ => Ok((Vec::new(), undo.clone())),
        };
    };
    // Whatever happens next, start from the user's own entries.
    let mut want = undo.clone();
    match action {
        Action::Auto => {}
        Action::Previous(s) => {
            if let Some(saved) = &s.doh {
                for ip in undo.keys().copied().chain(fixed_servers(s)) {
                    want.insert(ip, find(saved, ip));
                }
            }
        }
        Action::Use { target, plain } => {
            for ip in target.servers.iter().copied().filter(IpAddr::is_ipv4) {
                if let Some(template) = &target.doh {
                    want.insert(
                        ip,
                        Some(DohEntry {
                            server: ip,
                            template: template.clone(),
                            fallback: false,
                            upgrade: true,
                        }),
                    );
                } else if *plain {
                    // Asked for by name, so it also wins over the user's own entry.
                    let own = undo.get(&ip).cloned().unwrap_or_else(|| find(live, ip));
                    want.insert(
                        ip,
                        own.map(|e| DohEntry {
                            upgrade: false,
                            ..e
                        }),
                    );
                }
            }
        }
    }
    let mut left = Undo::new();
    let mut changes = Vec::new();
    for (server, new) in want {
        let old = find(live, server);
        let own = undo.get(&server).cloned().unwrap_or_else(|| old.clone());
        if own != new {
            left.insert(server, own);
        }
        if old != new {
            changes.push(DohChange { server, old, new });
        }
    }
    Ok((changes, left))
}

/// Every fixed server of this snapshot was encrypted.
pub fn encrypted(s: &Snapshot) -> bool {
    let list = s.doh.as_deref().unwrap_or_default();
    let mut servers = fixed_servers(s).peekable();
    servers.peek().is_some() && servers.all(|ip| find(list, ip).is_some_and(|e| e.upgrade))
}

#[cfg(test)]
mod tests {
    use super::*;
    use nw_dnsctl::{LinkDns, Target};

    const OURS: &str = "https://ours.example/dns-query";

    fn ip(s: &str) -> IpAddr {
        s.parse().unwrap()
    }
    fn entry(server: &str, template: &str, upgrade: bool) -> DohEntry {
        DohEntry {
            server: ip(server),
            template: template.into(),
            fallback: false,
            upgrade,
        }
    }
    fn live(server: &str, doh: &[DohEntry]) -> Snapshot {
        Snapshot {
            links: vec![LinkDns {
                id: "1".into(),
                name: "Wi-Fi".into(),
                servers: vec![ip(server)],
                auto: false,
                extra: false,
                ignore_auto: None,
            }],
            doh: Some(doh.to_vec()),
        }
    }
    fn using(server: &str, doh: bool, plain: bool) -> Action {
        Action::Use {
            target: Target {
                servers: vec![ip(server)],
                doh: doh.then(|| OURS.into()),
            },
            plain,
        }
    }

    #[test]
    fn a_plain_choice_never_turns_off_the_users_encryption() {
        let own = entry("8.8.8.8", "https://dns.google/dns-query", true);
        let s = live("4.2.2.2", &[own]);
        let (changes, undo) = plan(&using("8.8.8.8", false, false), &s, &Undo::new()).unwrap();
        assert!(changes.is_empty() && undo.is_empty());
    }

    #[test]
    fn our_entries_are_undone_when_we_leave() {
        let own = entry("8.8.8.8", "https://dns.google/dns-query", false);
        let start = live("4.2.2.2", std::slice::from_ref(&own));
        // Encrypt a listed server, then one that had no entry.
        for (server, old) in [("8.8.8.8", Some(own.clone())), ("9.9.9.9", None)] {
            let (changes, undo) = plan(&using(server, true, false), &start, &Undo::new()).unwrap();
            let ours = entry(server, OURS, true);
            assert_eq!(
                changes,
                [DohChange {
                    server: ip(server),
                    old: old.clone(),
                    new: Some(ours.clone())
                }]
            );
            assert_eq!(undo[&ip(server)], old);
            let mut list = vec![ours.clone()];
            list.extend((server != "8.8.8.8").then(|| own.clone()));
            let now = live(server, &list);
            assert!(encrypted(&now));
            for leave in [
                Action::Auto,
                using("1.1.1.1", false, false),
                Action::Previous(start.clone()),
            ] {
                let (changes, undo) = plan(&leave, &now, &undo).unwrap();
                assert_eq!(changes.len(), 1);
                assert_eq!(changes[0].new, old);
                assert!(undo.is_empty());
            }
            // "Previous" back to the encrypted state encrypts again.
            let (changes, undo) = plan(&Action::Previous(now), &start, &Undo::new()).unwrap();
            assert_eq!(changes[0].new, Some(ours));
            assert_eq!(undo[&ip(server)], old);
        }
    }

    #[test]
    fn turning_encryption_off_is_undone_too() {
        let own = entry("8.8.8.8", "https://dns.google/dns-query", true);
        let s = live("8.8.8.8", std::slice::from_ref(&own));
        let (changes, undo) = plan(&using("8.8.8.8", false, true), &s, &Undo::new()).unwrap();
        assert!(!changes[0].new.as_ref().unwrap().upgrade);
        let off = live("8.8.8.8", &[changes[0].new.clone().unwrap()]);
        let (changes, _) = plan(&Action::Auto, &off, &undo).unwrap();
        assert_eq!(changes[0].new, Some(own));
    }

    #[test]
    fn an_unreadable_list_is_left_alone() {
        let mut s = live("8.8.8.8", &[]);
        s.doh = None;
        assert!(plan(&using("8.8.8.8", true, false), &s, &Undo::new()).is_err());
        assert_eq!(
            plan(&Action::Auto, &s, &Undo::new()),
            Ok((vec![], Undo::new()))
        );
    }
}
