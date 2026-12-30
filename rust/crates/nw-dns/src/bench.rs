//! Speed and loss of each resolver.

use std::net::IpAddr;
use std::thread;
use std::time::Duration;

use crate::net::Net;
use crate::{BenchRow, Resolver};

const QUERIES: usize = 5;
const TIMEOUT: Duration = Duration::from_millis(1500);
const PROBE_HOST: &str = "www.google.com";

fn measure(net: &dyn Net, server: Option<IpAddr>) -> (Option<u32>, u8) {
    let mut times: Vec<u32> = server
        .into_iter()
        .flat_map(|server| (0..QUERIES).map(move |_| server))
        .filter_map(|server| net.resolve(server, PROBE_HOST, TIMEOUT).ok())
        .filter(|answer| answer.rcode == 0)
        .map(|answer| answer.ms)
        .collect();
    times.sort_unstable();
    let loss = (QUERIES - times.len()) * 100 / QUERIES;
    (times.get(times.len() / 2).copied(), loss as u8)
}

/// Resolvers run in parallel, so the whole run takes at most `QUERIES * TIMEOUT`.
pub(crate) fn run(net: &dyn Net, rs: &[Resolver], each: &(dyn Fn(BenchRow) + Sync)) {
    thread::scope(|scope| {
        for resolver in rs {
            scope.spawn(move || {
                // ponytail: only the primary server is timed; add a row per
                // server if a dead primary with a live secondary matters.
                let (ms, loss) = measure(net, resolver.servers.first().copied());
                each(BenchRow {
                    id: resolver.id.clone(),
                    ms,
                    loss,
                });
            });
        }
    });
}
