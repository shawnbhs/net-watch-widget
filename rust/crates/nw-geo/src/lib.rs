//! nw-geo: Iran CIDR table, country labels, time-zone tables, IP
//! canonicalisation and the fail-closed AI geo gate.
//!
//! Ported from `core.py` (Net Watch Python sidecar). Every unit cites its
//! source line. The HTTP fetch of the Cloudflare trace endpoints sits behind
//! [`TraceFetch`] so the decision logic is pure and testable; the app shell
//! supplies the real (no-proxy, http/https-only) implementation later.

use std::net::{IpAddr, Ipv4Addr};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock};
use std::thread::JoinHandle;
use std::time::Duration;

use nw_core::{Clock, REFRESH_SECS};

mod tables;
pub use tables::{CNAMES, SUSPECT, TZ_CC};

// ---------------------------------------------------------------- constants

/// core.py:2670 `AI_GEO_TTL` — geo verdict cache lifetime (seconds).
pub const AI_GEO_TTL: f64 = 90.0;
/// core.py:2754 `REFRESH + 2` — max age of the egress observation (seconds).
/// One wait plus a slow lookup. Route events and the 2 s trace watch revoke sooner.
pub const EGRESS_MAX_AGE: f64 = (REFRESH_SECS + 7) as f64;
/// core.py:2769 `_trace_cc(url, timeout=6)`.
pub const TRACE_TIMEOUT_S: u64 = 6;
/// core.py:2852 then 2854 — trace endpoints, in fallback order.
pub const TRACE_URLS: [&str; 2] = [
    "https://www.cloudflare.com/cdn-cgi/trace",
    "https://one.one.one.one/cdn-cgi/trace",
];
/// The same trace by literal address. An unblocking DNS (Shecan, Electro) can
/// answer the names above with its own proxy abroad; it cannot redirect these.
pub const DIRECT_TRACE_URLS: [&str; 2] = [
    "https://1.1.1.1/cdn-cgi/trace",
    "https://1.0.0.1/cdn-cgi/trace",
];
/// core.py:2729 `_GEO_NO_IP` — placeholder values that mean "no IP known".
pub const GEO_NO_IP: [&str; 4] = ["?", "Error", "", "\u{2026}"];
/// core.py:2198 globe fallback for [`flag`].
pub const GLOBE: &str = "\u{1f30d}";

// ---------------------------------------------------------------- Iran table

/// core.py:256-2184 `IRAN_RAW`: 1927 IPv4 CIDRs, copied verbatim
/// (core.py lines 257-2183, first `2.57.3.0/24`, last `196.3.91.0/24`).
const IRAN_RAW: &str = include_str!("../data/iran_cidrs.txt");

struct IranTable {
    /// Sorted, merged, inclusive `(start, end)` ranges.
    ranges: Vec<(u32, u32)>,
    /// Number of CIDR lines that parsed (Python `len(IRAN_NETS)`).
    nets: usize,
}

/// core.py:2186-2189: parse each line, silently skip bad ones. Python's
/// `ip_network` is strict, so a CIDR with host bits set is skipped too.
fn iran_table() -> &'static IranTable {
    static T: OnceLock<IranTable> = OnceLock::new();
    T.get_or_init(|| {
        let mut raw: Vec<(u32, u32)> = IRAN_RAW
            .lines()
            .filter_map(|l| {
                let n: ipnet::Ipv4Net = l.trim().parse().ok()?;
                (n.addr() == n.network())
                    .then(|| (u32::from(n.network()), u32::from(n.broadcast())))
            })
            .collect();
        let nets = raw.len();
        raw.sort_unstable();
        let mut ranges: Vec<(u32, u32)> = Vec::with_capacity(raw.len());
        for (s, e) in raw {
            match ranges.last_mut() {
                Some(last) if s <= last.1.saturating_add(1) => last.1 = last.1.max(e),
                _ => ranges.push((s, e)),
            }
        }
        IranTable { ranges, nets }
    })
}

/// Number of CIDRs loaded from the embedded table (1927).
pub fn iran_net_count() -> usize {
    iran_table().nets
}

fn ipv4_in_iran(a: Ipv4Addr) -> bool {
    let x = u32::from(a);
    let r = &iran_table().ranges;
    let i = r.partition_point(|&(s, _)| s <= x);
    i > 0 && x <= r[i - 1].1
}

/// core.py:2191-2195 `is_iran`. IPv6 (including IPv4-mapped, as in Python) is
/// never in the IPv4 table; anything that does not parse is `false`
/// (no trimming, like `ipaddress.ip_address`). O(log n).
pub fn is_iran(ip: &str) -> bool {
    match ip.parse::<IpAddr>() {
        Ok(IpAddr::V4(a)) => ipv4_in_iran(a),
        _ => false,
    }
}

// ---------------------------------------------------------------- labels

/// core.py:2197-2200 `flag`: two regional-indicator symbols, or the globe when
/// `cc` is not exactly two characters (or a char has no valid symbol).
pub fn flag(cc: &str) -> String {
    let chars: Vec<char> = cc.chars().collect();
    if chars.len() != 2 {
        return GLOBE.to_string();
    }
    let mut out = String::new();
    for c in chars {
        let mut up = c.to_uppercase();
        let (Some(u), None) = (up.next(), up.next()) else {
            return GLOBE.to_string();
        };
        match char::from_u32(127_397 + u as u32) {
            Some(ch) => out.push(ch),
            None => return GLOBE.to_string(),
        }
    }
    out
}

/// core.py:196-254 `CNAMES.get(cc)`.
pub fn cname(cc: &str) -> Option<&'static str> {
    CNAMES
        .binary_search_by(|(k, _)| (*k).cmp(cc))
        .ok()
        .map(|i| CNAMES[i].1)
}

/// core.py:2202-2205 `clabel` -> `(flag, name, code)`. An Iranian IP forces
/// Iran. Otherwise upper-case, `UK`->`GB` (Python `str.replace`, so substring),
/// name from [`CNAMES`] else the code else `?`.
pub fn clabel(cc: &str, ip: &str) -> (String, String, String) {
    if !ip.is_empty() && is_iran(ip) {
        return (flag("IR"), "Iran".into(), "IR".into());
    }
    let cc = cc.to_uppercase().replace("UK", "GB");
    let code = if cc.is_empty() {
        "?".to_string()
    } else {
        cc.clone()
    };
    let name = cname(&cc)
        .map(str::to_string)
        .unwrap_or_else(|| code.clone());
    (flag(&cc), name, code)
}

/// core.py:179-191 `TZ_CC.get(tz)`.
pub fn tz_cc(tz: &str) -> Option<&'static str> {
    TZ_CC.iter().find(|(k, _)| *k == tz).map(|(_, v)| *v)
}

/// core.py:192-194 `tz in SUSPECT`.
pub fn is_suspect_tz(tz: &str) -> bool {
    SUSPECT.contains(&tz)
}

/// core.py:2290-2301 `_valid_ip`: canonical address text or `""`.
///
/// Matches Python `str(ipaddress.ip_address(str(value).strip()))`: IPv4 dotted
/// quad, leading zeros rejected; IPv6 lower-case RFC 5952, `::ffff:a.b.c.d`
/// kept dotted. DIVERGENCE (hardening): Python accepts an IPv6 scope id
/// (`fe80::1%eth0`, even `::1%$(calc)`) and echoes it back; this port rejects
/// any `%` because the value later reaches PowerShell strings and URLs.
pub fn valid_ip(value: &str) -> String {
    value
        .trim()
        .parse::<IpAddr>()
        .map(|a| a.to_string())
        .unwrap_or_default()
}

/// core.py:2880-2887 `_geo_blocked_body`: provider-side country block
/// (caller then trips the latch).
pub fn geo_blocked_body(code: u16, body: &str) -> bool {
    if code != 403 && code != 451 {
        return false;
    }
    let b = body.chars().take(2000).collect::<String>().to_lowercase();
    [
        "unsupported_country",
        "country",
        "region",
        "not available in your",
        "unsupported region",
        "restricted",
    ]
    .iter()
    .any(|k| b.contains(k))
}

// ---------------------------------------------------------------- trace

/// HTTP GET of a Cloudflare trace URL, body decoded UTF-8 (lossy). The real
/// impl must ignore env/OS proxies, refuse non-http(s) schemes
/// (core.py:2271-2280) and send `User-Agent: Mozilla/5.0` (core.py:2773).
/// Any failure -> `None`.
pub trait TraceFetch: Send + Sync {
    fn fetch(&self, url: &str, timeout_s: u64) -> Option<String>;
}

/// Python `str.splitlines` separators.
fn is_line_break(c: char) -> bool {
    matches!(
        c,
        '\n' | '\r'
            | '\x0b'
            | '\x0c'
            | '\x1c'
            | '\x1d'
            | '\x1e'
            | '\u{85}'
            | '\u{2028}'
            | '\u{2029}'
    )
}

/// core.py:2774-2777 body parse of `_trace_cc`: first line starting with
/// `loc=`, value stripped and upper-cased (may be empty or invalid; the
/// verdict validates it).
pub fn trace_cc(body: &str) -> Option<String> {
    body.split(is_line_break)
        .find_map(|l| l.strip_prefix("loc="))
        .map(|v| v.trim().to_uppercase())
}

fn fetch_trace(f: &dyn TraceFetch, url: &str) -> Option<String> {
    f.fetch(url, TRACE_TIMEOUT_S).as_deref().and_then(trace_cc)
}

/// `len(s)==2 and s.isascii() and s.isalpha()`.
fn is_cc(s: &str) -> bool {
    s.len() == 2 && s.bytes().all(|b| b.is_ascii_alphabetic())
}

/// core.py:2793-2809 `_geo_local_block`: `(cc, why)` when the already-resolved
/// IP or country is Iranian or not verifiable, else `None`. No I/O.
pub fn geo_local_block(
    known_ip: Option<&str>,
    known_cc: Option<&str>,
) -> Option<(&'static str, &'static str)> {
    if known_ip.is_some_and(|ip| !GEO_NO_IP.contains(&ip) && is_iran(ip)) {
        return Some(("IR", "ip in Iranian range"));
    }
    if known_cc.is_some_and(|c| c.to_uppercase() == "IR") {
        return Some(("IR", "geoip says IR"));
    }
    if known_ip
        .and_then(|ip| ip.parse::<Ipv4Addr>().ok())
        .is_none()
    {
        return Some(("?", "verified IPv4 required"));
    }
    if !known_cc.is_some_and(is_cc) {
        return Some(("?", "verified country required"));
    }
    None
}

/// core.py:2856-2870 decision after the trace lookup (`loc` = parsed trace
/// country, `None` when both endpoints failed).
pub fn trace_decision(loc: Option<String>, known_cc: Option<&str>) -> (bool, String, String) {
    let Some(loc) = loc else {
        return (false, "?".into(), "geo check failed".into());
    };
    if !is_cc(&loc) {
        return (false, "?".into(), "invalid trace country".into());
    }
    if loc == "IR" {
        return (false, "IR".into(), "cloudflare says IR".into());
    }
    let known = match known_cc {
        Some(k) if !k.is_empty() && k != "?" => k.to_uppercase(),
        _ => return (false, loc, "verified country required".into()),
    };
    if known != loc {
        let why = format!("geo mismatch {known}/{loc}");
        return (false, loc, why);
    }
    (true, loc, "ok".into())
}

/// Final step of an otherwise good verdict: the DNS-independent trace must
/// name the same country. Unreachable = denied (fail closed).
pub fn direct_decision(direct: Option<String>, loc: &str) -> (bool, String, String) {
    match direct {
        Some(d) if d == loc => (true, d, "ok".into()),
        Some(d) if d == "IR" => (false, d, "direct route is in Iran".into()),
        Some(d) if is_cc(&d) => {
            let why = format!("direct route mismatch {loc}/{d}");
            (false, d, why)
        }
        _ => (
            false,
            "?".into(),
            "1.1.1.1 is unreachable, so the route cannot be checked".into(),
        ),
    }
}

fn fetch_direct(f: &dyn TraceFetch) -> Option<String> {
    DIRECT_TRACE_URLS.iter().find_map(|u| fetch_trace(f, u))
}

// ---------------------------------------------------------------- geo gate

#[derive(Debug, Clone)]
struct GeoCache {
    ts: f64,
    ok: bool,
    cc: String,
    why: String,
    ip: Option<String>,
    known_cc: Option<String>,
}

#[derive(Debug, Clone, Default)]
struct Egress {
    ip: Option<String>,
    cc: Option<String>,
    ts: Option<f64>,
    generation: Option<u64>,
}

#[derive(Debug)]
struct Inner {
    geo: GeoCache,
    egress: Egress,
    latch_blocked: bool,
    latch_reason: String,
    /// Bumped by `invalidate`: a check that began before it proves nothing.
    epoch: u64,
}

/// Verdict handed to the AI transport (core.py:2749-2761 `_ai_egress_verdict`).
#[derive(Debug, Clone, PartialEq)]
pub struct EgressEvidence {
    /// `None` until the first [`GeoGate::set_egress`]/[`GeoGate::revoke_egress`].
    pub generation: Option<u64>,
    pub ok: bool,
    /// `AI_LATCH["blocked"]`.
    pub blocked: bool,
    /// `is_iran(current_ip)`.
    pub iran: bool,
    /// Country of the cached verdict.
    pub cc: String,
    /// IP the cached verdict was computed for.
    pub ip: Option<String>,
    /// IP currently observed by the sidecar.
    pub current_ip: Option<String>,
    /// Time of the egress observation (0 when none).
    pub ts: f64,
}

/// Fail-closed geo gate (core.py:2723-2877) plus `AI_LATCH` and the egress
/// observation. Thread-safe; the trace fetch runs outside the lock like the
/// Python original.
pub struct GeoGate {
    inner: Mutex<Inner>,
    fetch: Box<dyn TraceFetch>,
    clock: Box<dyn Clock>,
}

impl GeoGate {
    /// core.py:2726-2731 initial state: `cc "?"`, `why "not checked"`.
    pub fn new(fetch: Box<dyn TraceFetch>, clock: Box<dyn Clock>) -> Self {
        Self {
            inner: Mutex::new(Inner {
                geo: GeoCache {
                    ts: 0.0,
                    ok: false,
                    cc: "?".into(),
                    why: "not checked".into(),
                    ip: None,
                    known_cc: None,
                },
                egress: Egress::default(),
                latch_blocked: false,
                latch_reason: String::new(),
                epoch: 0,
            }),
            fetch,
            clock,
        }
    }

    fn lock(&self) -> MutexGuard<'_, Inner> {
        self.inner.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// core.py:2734-2738 `ai_set_egress`: record observed route. Grants nothing
    /// by itself. The same route seen again keeps its generation, so a request
    /// may outlive one network cycle.
    pub fn set_egress(&self, ip: &str, cc: &str) {
        let now = self.clock.now();
        let mut g = self.lock();
        let same = g.egress.ip.as_deref() == Some(ip) && g.egress.cc.as_deref() == Some(cc);
        let next = g.egress.generation.unwrap_or(0) + u64::from(!same);
        g.egress = Egress {
            ip: Some(ip.into()),
            cc: Some(cc.into()),
            ts: Some(now),
            generation: Some(next),
        };
    }

    /// core.py:2741-2746 `ai_revoke_egress`: clear observation, bump gen.
    pub fn revoke_egress(&self) {
        let mut g = self.lock();
        let next = g.egress.generation.unwrap_or(0) + 1;
        g.egress = Egress {
            generation: Some(next),
            ..Egress::default()
        };
    }

    /// core.py:2749-2761 `_ai_egress_verdict`: ok only if the cached verdict
    /// is ok AND observation age in [0, EGRESS_MAX_AGE] AND verdict age in [0, 90]
    /// AND the verdict's `known_cc` equals the observed cc.
    pub fn egress_verdict(&self) -> EgressEvidence {
        let now = self.clock.now();
        let g = self.lock();
        let e = &g.egress;
        let v = &g.geo;
        let ts = e.ts.unwrap_or(0.0);
        let fresh = (0.0..=EGRESS_MAX_AGE).contains(&(now - ts))
            && (0.0..=AI_GEO_TTL).contains(&(now - v.ts));
        EgressEvidence {
            generation: e.generation,
            ok: v.ok && fresh && v.known_cc == e.cc,
            blocked: g.latch_blocked,
            iran: e.ip.as_deref().is_some_and(is_iran),
            cc: v.cc.clone(),
            ip: v.ip.clone(),
            current_ip: e.ip.clone(),
            ts,
        }
    }

    /// core.py:2730 `AI_LATCH.update(blocked=True, reason=...)`. No clear
    /// method exists: the latch never auto-clears in-process.
    pub fn trip_latch(&self, reason: &str) {
        let mut g = self.lock();
        g.latch_blocked = true;
        g.latch_reason = reason.to_string();
    }

    /// `(AI_LATCH["blocked"], AI_LATCH["reason"])`.
    pub fn latch(&self) -> (bool, String) {
        let g = self.lock();
        (g.latch_blocked, g.latch_reason.clone())
    }

    /// core.py:2783-2790 `geo_invalidate`.
    pub fn invalidate(&self) {
        let mut g = self.lock();
        g.epoch += 1;
        g.geo.ts = 0.0;
        g.geo.ip = None;
        g.geo.known_cc = None;
    }

    /// The network under us changed: drop the observation and the verdict.
    /// Requests in flight are cut and new ones wait for a fresh check.
    pub fn reset(&self) {
        self.invalidate();
        self.revoke_egress();
    }

    /// core.py:2812-2825 `_geo_cache_hit`. DIVERGENCE (hardening): a verdict
    /// stamped in the future (clock moved back) is not reused; Python would.
    fn cache_hit(
        &self,
        known_ip: Option<&str>,
        known_cc: Option<&str>,
        now: f64,
    ) -> Option<(bool, String, String)> {
        let ip = known_ip.filter(|ip| !GEO_NO_IP.contains(ip))?;
        let g = self.lock();
        if !(0.0..AI_GEO_TTL).contains(&(now - g.geo.ts)) || g.geo.ip.as_deref() != Some(ip) {
            return None;
        }
        let cached = g.geo.known_cc.as_deref().unwrap_or("").to_uppercase();
        if cached != known_cc.unwrap_or("").to_uppercase() {
            return None;
        }
        Some((g.geo.ok, g.geo.cc.clone(), g.geo.why.clone()))
    }

    fn store(
        g: &mut Inner,
        now: f64,
        verdict: &(bool, String, String),
        ip: Option<&str>,
        cc: Option<&str>,
    ) {
        g.geo = GeoCache {
            ts: now,
            ok: verdict.0,
            cc: verdict.1.clone(),
            why: verdict.2.clone(),
            ip: ip.map(Into::into),
            known_cc: cc.map(Into::into),
        };
    }

    /// core.py:2828-2877 `geo_verdict` -> `(ok, cc, why)`. FAIL CLOSED.
    /// Order: free local block (always) -> cache (unless `force`) ->
    /// www.cloudflare.com trace, falling back to one.one.one.one -> the same
    /// trace by literal address (DNS cannot redirect it) must agree. Every
    /// computed outcome is recorded; a cache hit is returned as-is.
    pub fn verdict(
        &self,
        known_ip: Option<&str>,
        known_cc: Option<&str>,
        force: bool,
    ) -> (bool, String, String) {
        let now = self.clock.now();
        if let Some((cc, why)) = geo_local_block(known_ip, known_cc) {
            let v = (false, cc.to_string(), why.to_string());
            Self::store(&mut self.lock(), now, &v, known_ip, known_cc);
            return v;
        }
        if !force && let Some(hit) = self.cache_hit(known_ip, known_cc, now) {
            return hit;
        }
        let epoch = self.lock().epoch;
        let loc = fetch_trace(&*self.fetch, TRACE_URLS[0])
            .or_else(|| fetch_trace(&*self.fetch, TRACE_URLS[1]));
        let mut v = trace_decision(loc, known_cc);
        if v.0 {
            v = direct_decision(fetch_direct(&*self.fetch), &v.1);
        }
        let mut g = self.lock();
        if g.epoch != epoch {
            return (false, "?".into(), "network changed".into());
        }
        Self::store(&mut g, now, &v, known_ip, known_cc);
        v
    }
}

// ---------------------------------------------------------- trace watch

/// C-TRACE: poll period of the trace watcher.
pub const TRACE_WATCH_INTERVAL: Duration = Duration::from_secs(2);

/// One watcher sample. `last` = last valid cc seen. Returns the new cc when
/// it differs from `last` or is `IR` (caller revokes first, then notifies).
/// Fetch failure / invalid cc = `None` and `last` untouched (fail closed:
/// the trace alone never grants anything). First sample is a baseline.
fn trace_watch_step(
    f: &dyn TraceFetch,
    urls: &[&str],
    last: &mut Option<String>,
) -> Option<String> {
    let cc = urls
        .iter()
        .find_map(|u| fetch_trace(f, u))
        .filter(|c| is_cc(c))?;
    let changed = last.as_deref().is_some_and(|l| l != cc);
    let fire = changed || cc == "IR";
    *last = Some(cc.clone());
    fire.then_some(cc)
}

fn run_trace_watch(
    gate: &GeoGate,
    fetch: &dyn TraceFetch,
    urls: &[&str],
    stop: &(dyn Fn() -> bool + Send + Sync),
    on_change: &(dyn Fn(&str) + Send + Sync),
    interval: Duration,
) {
    let mut last = None;
    while !stop() {
        if let Some(cc) = trace_watch_step(fetch, urls, &mut last) {
            // The cached verdict is about the old route too.
            gate.reset();
            on_change(&cc);
        }
        let mut waited = Duration::ZERO;
        while waited < interval && !stop() {
            let s = (interval - waited).min(Duration::from_millis(50));
            std::thread::sleep(s);
            waited += s;
        }
    }
}

/// C-TRACE: every 2 s read the Cloudflare trace `loc`; on country change or
/// `IR` call `gate.reset()` FIRST, then `on_change(cc)`. `None` if
/// the thread cannot be spawned.
///
/// The traces by name and by address are watched side by side: either one can
/// revoke, and a blocked address never delays or hides the named one.
pub fn spawn_trace_watch(
    gate: Arc<GeoGate>,
    fetch: Box<dyn TraceFetch>,
    stop: Arc<dyn Fn() -> bool + Send + Sync>,
    on_change: Arc<dyn Fn(&str) + Send + Sync>,
) -> Option<JoinHandle<()>> {
    std::thread::Builder::new()
        .name("nw-trace-watch".into())
        .spawn(move || {
            let watch = |urls: &[&str]| {
                run_trace_watch(
                    &gate,
                    &*fetch,
                    urls,
                    &*stop,
                    &*on_change,
                    TRACE_WATCH_INTERVAL,
                )
            };
            std::thread::scope(|s| {
                s.spawn(|| watch(&DIRECT_TRACE_URLS));
                watch(&TRACE_URLS);
            });
        })
        .ok()
}

#[cfg(test)]
mod tests;
