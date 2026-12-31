//! nw-lookup: public-IP / geo HTTP lookups and the network refresh cycle.
//!
//! Ported from `core.py:2261-2430` (fetch helpers, `_valid_ip`, `dns_leak`,
//! `net_score`), `core.py:4941` (`tehran_now`) and `sidecar.py:123-283`
//! (`_state`, `refresh_once`, `checks_once`). HTTP sits behind [`HttpJson`],
//! country labels behind [`GeoTables`] and ping/route probes behind [`Probes`],
//! so every decision here is pure and testable. Side effects the Python did
//! inline (log line, toast, `ai_set_egress`, geo-cache invalidation, spawning
//! the quick checks) are returned in [`Cycle`] for the app shell to perform.

use std::collections::VecDeque;
use std::net::{IpAddr, Ipv6Addr};
use std::time::Duration;

use nw_core::{HIST_MAX, clock12};
use serde::Serialize;
use serde_json::Value;
use time::OffsetDateTime;

// ---------------------------------------------------------------- seams

/// HTTP GET. core.py:2283 `jget` contract: any failure (scheme, network,
/// non-2xx, bad body) is `None`, never an error.
pub trait HttpJson: Send + Sync {
    fn get_text(&self, url: &str, timeout_s: u64) -> Option<String>;
    fn get_json(&self, url: &str, timeout_s: u64) -> Option<Value> {
        serde_json::from_str(&self.get_text(url, timeout_s)?).ok()
    }
}

/// Country labels; the controller wires nw-geo in.
pub trait GeoTables: Send + Sync {
    /// core.py:2197 `flag(cc)`.
    fn flag(&self, cc: &str) -> String;
    /// core.py:2202 `clabel(cc, ip)` -> (flag, name, code); an Iran-range IP wins.
    fn clabel(&self, cc: &str, ip: &str) -> (String, String, String);
}

/// Local probes run beside the two HTTP lookups; the controller wires nw-netprobe in.
pub trait Probes: Send + Sync {
    /// core.py:2356 `ping(host)` -> ("12ms" | "Timeout" | "Err", loss %).
    fn ping(&self, host: &str) -> (String, u32);
    /// core.py:2333 `local_ip()`.
    fn local_ip(&self) -> String;
    /// core.py:2339 `gateway()`.
    fn gateway(&self) -> String;
}

// ---------------------------------------------------------------- http

/// core.py:2285 — every lookup sends this User-Agent.
pub const USER_AGENT: &str = "Mozilla/5.0";
/// core.py:2283 `jget(url, t=6)` default timeout (s).
pub const JGET_TIMEOUT_S: u64 = 6;
/// core.py:2305 — public IP sources, in fallback order.
pub const IP_URLS: [&str; 2] = ["https://myip.wtf/json", "https://ipwho.is/"];
/// core.py:2318 — plain http: the free tier has no https (core.py:2267-2270).
/// DISPLAY-ONLY: unauthenticated and spoofable, so its answer (`ip2`) may only
/// feed the shown address and the VPN hint, never `Cycle::egress` (the geo gate).
/// Hard cap on any probe response body.
pub const MAX_BODY: u64 = 64 * 1024;

pub const RF_URL: &str = "http://api.runflare.com/ip";

/// core.py:2271-2280 `_urlopen` scheme guard: only http(s) is ever opened.
pub fn scheme_allowed(url: &str) -> bool {
    let u = url.get(..8).unwrap_or(url).to_ascii_lowercase();
    u.starts_with("http://") || u.starts_with("https://")
}

/// Real client. core.py:2273 `_NO_PROXY_OPENER`: proxy explicitly off, so an
/// env/OS proxy can never make geo evidence describe a different egress than
/// the one AI traffic uses (tests/ai_transport_regression.py:154).
pub struct UreqHttp {
    agent: ureq::Agent,
}

impl UreqHttp {
    pub fn new() -> Self {
        Self::with_idle(3)
    }

    /// Never reuses a connection, so every answer describes the DNS and route
    /// of this moment.
    pub fn fresh() -> Self {
        Self::with_idle(0)
    }

    fn with_idle(idle: usize) -> Self {
        let cfg = ureq::Agent::config_builder()
            .proxy(None)
            .user_agent(USER_AGENT)
            .max_idle_connections_per_host(idle)
            .build();
        Self {
            agent: ureq::Agent::new_with_config(cfg),
        }
    }

    /// The configured agent (tests and the shell can inspect `config().proxy()`).
    pub fn agent(&self) -> &ureq::Agent {
        &self.agent
    }
}

impl Default for UreqHttp {
    fn default() -> Self {
        Self::new()
    }
}

impl HttpJson for UreqHttp {
    // ponytail: timeout_global bounds the whole call; urllib's timeout was per
    // socket op, so a slow-drip server is cut off sooner (stricter, never looser).
    fn get_text(&self, url: &str, timeout_s: u64) -> Option<String> {
        if !scheme_allowed(url) {
            return None;
        }
        let resp = self
            .agent
            .get(url)
            .config()
            .timeout_global(Some(Duration::from_secs(timeout_s)))
            .build()
            .call()
            .ok()?;
        resp.into_body()
            .with_config()
            .limit(MAX_BODY)
            .read_to_string()
            .ok()
    }
}

// ---------------------------------------------------------------- helpers

/// Python truthiness of a JSON value.
fn truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64() != Some(0.0),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(a)) => !a.is_empty(),
        Some(Value::Object(o)) => !o.is_empty(),
    }
}

/// Python `a or b` over JSON values.
fn or<'a>(a: Option<&'a Value>, b: Option<&'a Value>) -> Option<&'a Value> {
    if truthy(a) { a } else { b }
}

/// String field; a non-string is treated as absent (it can never be a valid
/// IP or display value, and in Python it crashed the caller).
fn s(v: Option<&Value>) -> String {
    v.and_then(Value::as_str).unwrap_or("").to_string()
}

/// core.py:2290 `_valid_ip`: canonical text of an IP address, or "" for
/// anything else. The gate between hostile third-party JSON and toast text /
/// URL paths.
pub fn valid_ip(value: &str) -> String {
    value
        .trim()
        .parse::<IpAddr>()
        .map(|a| a.to_string())
        .unwrap_or_default()
}

/// core.py:2371 `pms("12ms") -> 12`; anything else None.
pub fn pms(v: &str) -> Option<i64> {
    v.replace("ms", "").trim().parse().ok()
}

fn in_net(a: u128, net: u128, prefix: u32, bits: u32) -> bool {
    let shift = bits - prefix;
    shift >= bits || (a >> shift) == (net >> shift)
}

/// Python 3.14 `ipaddress.ip_address(x).is_private`, which core.py:2412 uses
/// (IANA "not globally reachable" lists minus their exceptions; note
/// 100.64.0.0/10 is NOT private there).
pub fn py_is_private(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v) => {
            const NETS: [(u32, u32); 14] = [
                (0x0000_0000, 8),
                (0x0A00_0000, 8),
                (0x7F00_0000, 8),
                (0xA9FE_0000, 16),
                (0xAC10_0000, 12),
                (0xC000_0000, 24),
                (0xC000_00AA, 31),
                (0xC000_0200, 24),
                (0xC0A8_0000, 16),
                (0xC612_0000, 15),
                (0xC633_6400, 24),
                (0xCB00_7100, 24),
                (0xF000_0000, 4),
                (0xFFFF_FFFF, 32),
            ];
            const EXC: [(u32, u32); 2] = [(0xC000_0009, 32), (0xC000_000A, 32)];
            let a = u128::from(u32::from(v));
            NETS.iter().any(|&(n, p)| in_net(a, n.into(), p, 32))
                && !EXC.iter().any(|&(n, p)| in_net(a, n.into(), p, 32))
        }
        IpAddr::V6(v) => {
            if let Some(m) = v.to_ipv4_mapped() {
                return py_is_private(IpAddr::V4(m));
            }
            const NETS: [(&str, u32); 11] = [
                ("::1", 128),
                ("::", 128),
                ("::ffff:0:0", 96),
                ("64:ff9b:1::", 48),
                ("100::", 64),
                ("2001::", 23),
                ("2001:db8::", 32),
                ("2002::", 16),
                ("3fff::", 20),
                ("fc00::", 7),
                ("fe80::", 10),
            ];
            const EXC: [(&str, u32); 6] = [
                ("2001:1::1", 128),
                ("2001:1::2", 128),
                ("2001:3::", 32),
                ("2001:4:112::", 48),
                ("2001:20::", 28),
                ("2001:30::", 28),
            ];
            let p = |s: &str| u128::from(s.parse::<Ipv6Addr>().unwrap_or(Ipv6Addr::UNSPECIFIED));
            let a = u128::from(v);
            NETS.iter().any(|&(n, l)| in_net(a, p(n), l, 128))
                && !EXC.iter().any(|&(n, l)| in_net(a, p(n), l, 128))
        }
    }
}

// ---------------------------------------------------------------- lookups

/// core.py:2313 `{"ip","cc","isp"}`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IpInfo {
    pub ip: String,
    pub cc: String,
    pub isp: String,
}

impl IpInfo {
    fn missing(ip: &str) -> Self {
        Self {
            ip: ip.into(),
            cc: "?".into(),
            isp: String::new(),
        }
    }
}

/// core.py:2304 `fetch_ip`: myip.wtf, then ipwho.is. A response whose IP field
/// is not an IP address falls through to the next source; none -> `"Error"`.
pub fn fetch_ip(http: &dyn HttpJson) -> IpInfo {
    for url in IP_URLS {
        let Some(d) = http.get_json(url, JGET_TIMEOUT_S) else {
            continue;
        };
        // A non-object body crashed the Python thread; here it falls through.
        let Some(d) = d.as_object().filter(|o| !o.is_empty()) else {
            continue;
        };
        let ip = valid_ip(&s(or(d.get("YourFuckingIPAddress"), d.get("ip"))));
        if ip.is_empty() {
            continue;
        }
        let cc = match or(d.get("YourFuckingCountryCode"), d.get("country_code")) {
            Some(Value::String(c)) => c.clone(),
            _ => "?".into(),
        };
        let conn_isp = d.get("connection").and_then(|c| c.get("isp"));
        let isp = s(or(d.get("YourFuckingISP"), conn_isp));
        return IpInfo { ip, cc, isp };
    }
    IpInfo::missing("Error")
}

/// core.py:2316 `fetch_rf`: the second, independent IP path (runflare, 6 s).
pub fn fetch_rf(http: &dyn HttpJson) -> String {
    let ip = http
        .get_json(RF_URL, 6)
        .map(|d| valid_ip(&s(d.get("ip"))))
        .unwrap_or_default();
    if ip.is_empty() { "Error".into() } else { ip }
}

/// core.py:2323 ip-api.com answer (`fields=status,proxy,hosting,org,isp,as,countryCode`).
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct VpnInfo {
    pub asn: String,
    pub isp: String,
    pub org: String,
    pub proxy: bool,
    pub hosting: bool,
    pub country_code: String,
}

/// core.py:2323 `fetch_vpn(ip)` (ip-api.com, 8 s); None unless `status == "success"`.
pub fn fetch_vpn(http: &dyn HttpJson, ip: &str) -> Option<VpnInfo> {
    let ip = valid_ip(ip); // defence in depth: only an address may reach the URL path
    if ip.is_empty() {
        return None;
    }
    let url =
        format!("http://ip-api.com/json/{ip}?fields=status,proxy,hosting,org,isp,as,countryCode");
    let d = http.get_json(&url, 8)?;
    if d.get("status").and_then(Value::as_str) != Some("success") {
        return None;
    }
    Some(VpnInfo {
        asn: s(d.get("as")),
        isp: s(d.get("isp")),
        org: s(d.get("org")),
        proxy: truthy(d.get("proxy")),
        hosting: truthy(d.get("hosting")),
        country_code: d
            .get("countryCode")
            .and_then(Value::as_str)
            .unwrap_or("?")
            .to_string(),
    })
}

/// core.py:2328 `fetch_host(ip)` (ipinfo.io, 6 s) -> (hostname, city), "" when unknown.
pub fn fetch_host(http: &dyn HttpJson, ip: &str) -> (String, String) {
    let ip = valid_ip(ip);
    if ip.is_empty() {
        return (String::new(), String::new());
    }
    match http.get_json(&format!("https://ipinfo.io/{ip}/json"), 6) {
        Some(d) => (s(d.get("hostname")), s(d.get("city"))),
        None => (String::new(), String::new()),
    }
}

/// core.py:2406 `dns_leak(ip_cc, servers)`: looks at the first two resolvers;
/// private ones are labelled `"x (private)"`, public ones
/// `"1.2.3.4 <flag> Germany"` (ip-api.com, 4 s), unknown ones raw. A resolver
/// in another country than the egress is a leak.
pub fn dns_leak(
    http: &dyn HttpJson,
    geo: &dyn GeoTables,
    ip_cc: &str,
    servers: &[String],
) -> (bool, Vec<String>) {
    if servers.is_empty() || ip_cc.is_empty() || ip_cc == "?" {
        return (false, vec![]);
    }
    let mut info = vec![];
    let mut leak = false;
    for srv in servers.iter().take(2) {
        let Ok(a) = srv.parse::<IpAddr>() else {
            info.push(srv.clone());
            continue;
        };
        if py_is_private(a) {
            info.push(format!("{srv} (private)"));
            continue;
        }
        let url = format!("http://ip-api.com/json/{a}?fields=status,countryCode,country");
        match http.get_json(&url, 4) {
            Some(d) if d.get("status").and_then(Value::as_str) == Some("success") => {
                let dc = d.get("countryCode").and_then(Value::as_str).unwrap_or("?");
                let dn = d.get("country").and_then(Value::as_str).unwrap_or("?");
                info.push(format!("{srv} {} {dn}", geo.flag(dc)));
                if ![ip_cc, "?", ""].contains(&dc) {
                    leak = true;
                }
            }
            _ => info.push(srv.clone()),
        }
    }
    (leak, info)
}

/// core.py:2422-2430 `net_score` — exact table.
pub fn net_score(ms: Option<i64>, loss: i64, dleak: bool) -> i64 {
    let mut s = 100;
    match ms {
        None => s -= 30,
        Some(m) if m > 250 => s -= 35,
        Some(m) if m > 150 => s -= 20,
        Some(m) if m > 80 => s -= 8,
        _ => {}
    }
    s -= loss.saturating_mul(4).min(40);
    if dleak {
        s -= 15;
    }
    s.clamp(0, 100)
}

// ---------------------------------------------------------------- clocks

/// Local wall-clock now (UTC if the offset cannot be determined).
pub fn local_now() -> OffsetDateTime {
    OffsetDateTime::now_local().unwrap_or_else(|_| OffsetDateTime::now_utc())
}

/// core.py:4941 + sidecar.py:233 — Tehran is fixed UTC+03:30 (no DST since
/// 2022), shown as `clock12` without seconds ("1:30 pm").
pub fn tehran_clock(unix: i64) -> String {
    let t = (unix + 12_600).rem_euclid(86_400);
    clock12((t / 3600) as u32, (t / 60 % 60) as u32, 0, false)
}

/// sidecar.py:186 `time.strftime("%Y-%m-%d %H:%M:%S")`.
pub fn stamp(now: OffsetDateTime) -> String {
    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}:{:02}",
        now.year(),
        u8::from(now.month()),
        now.day(),
        now.hour(),
        now.minute(),
        now.second()
    )
}

// ---------------------------------------------------------------- messages
// Field names are the sidecar JSON's (F2 §4). The `t` kind tag is the
// transport's job: net / tehran / hist / checks.

/// sidecar.py:222-230 `net` message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct NetMsg {
    pub ip: String,
    pub ip2: String,
    pub local: String,
    pub gw: String,
    pub flag: String,
    pub country: String,
    pub code: String,
    pub flag2: String,
    pub country2: String,
    pub code2: String,
    pub isp: String,
    pub vpn: bool,
    pub changed: bool,
    pub ping1: String,
    pub ping2: String,
    pub loss1: u32,
    pub loss2: u32,
    pub ping1_ms: Option<i64>,
    pub ping2_ms: Option<i64>,
    pub host1: String,
    pub host2: String,
    pub clock: String,
}

/// sidecar.py:233 `tehran` message.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct TehranMsg {
    pub time: String,
}

/// sidecar.py:192 `hist` item.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HistItem {
    pub at: String,
    pub ip: String,
}

/// sidecar.py:192 `hist` message (<= HIST_MAX items, oldest first, memory only).
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct HistMsg {
    pub items: Vec<HistItem>,
}

/// sidecar.py:263 / :267 / :273-281 `checks` message — three shapes.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
#[serde(untagged)]
pub enum ChecksMsg {
    Loading {
        loading: bool,
    },
    Failed {
        failed: bool,
    },
    Done {
        asn: String,
        isp: String,
        proxy: bool,
        hosting: bool,
        host: String,
        dns: Vec<String>,
        dns_leak: bool,
        score: i64,
    },
}

impl ChecksMsg {
    pub const LOADING: Self = Self::Loading { loading: true };
    pub const FAILED: Self = Self::Failed { failed: true };
}

// ---------------------------------------------------------------- cycle

/// The six parallel results of sidecar.py:154-164.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Lookups {
    pub ip: IpInfo,
    pub ip2: String,
    pub p1: (String, u32),
    pub p2: (String, u32),
    pub local: String,
    pub gw: String,
}

/// sidecar.py:161-174: run the six lookups at once and join them. Each call
/// carries its own timeout (HTTP 6 s per source, ping its own); a worker that
/// panics yields the Python default for a missing result.
pub fn gather(http: &dyn HttpJson, probes: &dyn Probes, host1: &str, host2: &str) -> Lookups {
    let lost = || ("?".to_string(), 100);
    std::thread::scope(|sc| {
        let i = sc.spawn(|| fetch_ip(http));
        let i2 = sc.spawn(|| fetch_rf(http));
        let p1 = sc.spawn(|| probes.ping(host1));
        let p2 = sc.spawn(|| probes.ping(host2));
        let lo = sc.spawn(|| probes.local_ip());
        let gw = sc.spawn(|| probes.gateway());
        Lookups {
            ip: i.join().unwrap_or_else(|_| IpInfo::missing("?")),
            ip2: i2.join().unwrap_or_else(|_| "?".into()),
            p1: p1.join().unwrap_or_else(|_| lost()),
            p2: p2.join().unwrap_or_else(|_| lost()),
            local: lo.join().unwrap_or_else(|_| "?".into()),
            gw: gw.join().unwrap_or_else(|_| "?".into()),
        }
    })
}

/// An IP change: the shell appends `log_line()` to LOG_FILE and shows `toast()`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct IpChange {
    pub old: String,
    pub new: String,
    pub at: String,
}

impl IpChange {
    /// core.py:2599-2601 `log(old, new)` line.
    pub fn log_line(&self) -> String {
        format!("[{}] {} -> {}\n", self.at, self.old, self.new)
    }
    /// sidecar.py:191 toast (title, message).
    pub fn toast(&self) -> (&'static str, String) {
        ("IP Changed", format!("{} -> {}", self.old, self.new))
    }
}

/// Everything one cycle produced. The shell performs the effects in this
/// order (sidecar.py:178-233): `ai_set_egress(egress)`; if `change`: log line,
/// toast, emit `hist`; if `geo_invalidate`: drop the geo verdict; if
/// `run_checks`: spawn [`checks_once`]; emit `net`; emit `tehran`.
/// (`ai_revoke_egress` runs before [`gather`], sidecar.py:151.)
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cycle {
    /// sidecar.py:178 `ai_set_egress(nip, c1)` — always, even when discovery failed.
    pub egress: (String, String),
    pub change: Option<IpChange>,
    pub hist: Option<HistMsg>,
    /// sidecar.py:195-200.
    pub geo_invalidate: bool,
    /// sidecar.py:208-210: the IP to run the quick checks against.
    pub run_checks: Option<String>,
    pub net: NetMsg,
    pub tehran: TehranMsg,
}

fn bad(ip: &str) -> bool {
    ip == "?" || ip == "Error"
}

/// sidecar.py:123-134 `_state` (network part). History is memory only.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct NetState {
    pub ip: Option<String>,
    pub ip2: Option<String>,
    pub checks_ip: Option<String>,
    pub code: String,
    pub hist: VecDeque<(String, String)>,
    pub p1: String,
    pub loss1: u32,
}

impl Default for NetState {
    fn default() -> Self {
        Self {
            ip: None,
            ip2: None,
            checks_ip: None,
            code: "?".into(),
            hist: VecDeque::new(),
            p1: "?".into(),
            loss1: 0,
        }
    }
}

impl NetState {
    /// sidecar.py:166-237 `refresh_once` minus the I/O. `now` is local time.
    pub fn apply(
        &mut self,
        l: Lookups,
        geo: &dyn GeoTables,
        host1: &str,
        host2: &str,
        now: OffsetDateTime,
    ) -> Cycle {
        let nip = l.ip.ip;
        let nip2 = l.ip2;
        let (f1, n1, c1) = geo.clabel(&l.ip.cc, &nip);
        // sidecar.py:177 labelled ip2 with the PRIMARY lookup's country (bug,
        // F2 §7). runflare reports no country of its own, so ip2 borrows the
        // primary cc only when it is the same address; otherwise its label
        // rests on Iran-range evidence alone and is "?" when that says nothing.
        let cc2 = if nip2 == nip { l.ip.cc.as_str() } else { "" };
        let (f2, n2, c2) = geo.clabel(cc2, &nip2);

        // sidecar.py:183 — the first reading after launch is not a change.
        let changed = self.ip.is_some() && self.ip.as_deref() != Some(nip.as_str()) && !bad(&nip);
        let (mut change, mut hist) = (None, None);
        if changed {
            let at = stamp(now);
            self.hist.push_back((at.clone(), nip.clone()));
            while self.hist.len() > HIST_MAX {
                self.hist.pop_front();
            }
            change = Some(IpChange {
                old: self.ip.clone().unwrap_or_default(),
                new: nip.clone(),
                at,
            });
            hist = Some(HistMsg {
                items: self
                    .hist
                    .iter()
                    .map(|(a, i)| HistItem {
                        at: a.clone(),
                        ip: i.clone(),
                    })
                    .collect(),
            });
        }

        let (mut geo_invalidate, mut run_checks) = (false, None);
        if !bad(&nip) {
            geo_invalidate = self.ip.as_deref() != Some(nip.as_str()) || c1 != self.code;
            self.ip = Some(nip.clone());
            // A failed lookup keeps the last country, like the last address.
            self.code = c1.clone();
            if self.checks_ip.as_deref() != Some(nip.as_str()) {
                self.checks_ip = Some(nip.clone());
                run_checks = Some(nip.clone());
            }
        }
        if !bad(&nip2) {
            self.ip2 = Some(nip2.clone());
        }
        self.p1 = l.p1.0.clone();
        self.loss1 = l.p1.1;

        // sidecar.py:219 — two independent paths disagreeing is the VPN signal.
        let vpn = !bad(&nip) && !bad(&nip2) && nip != nip2;
        let net = NetMsg {
            ip: nip.clone(),
            ip2: nip2,
            local: l.local,
            gw: l.gw,
            flag: f1,
            country: n1,
            code: c1.clone(),
            flag2: f2,
            country2: n2,
            code2: c2,
            isp: l.ip.isp,
            vpn,
            changed,
            ping1_ms: pms(&l.p1.0),
            ping2_ms: pms(&l.p2.0),
            ping1: l.p1.0,
            ping2: l.p2.0,
            loss1: l.p1.1,
            loss2: l.p2.1,
            host1: host1.into(),
            host2: host2.into(),
            clock: clock12(
                now.hour().into(),
                now.minute().into(),
                now.second().into(),
                true,
            ),
        };
        Cycle {
            egress: (nip, c1),
            change,
            hist,
            geo_invalidate,
            run_checks,
            net,
            tehran: TehranMsg {
                time: tehran_clock(now.unix_timestamp()),
            },
        }
    }

    /// sidecar.py:2407-2412 `checks` command: the IP to check, or None (the
    /// shell then emits [`ChecksMsg::FAILED`]).
    pub fn checks_target(&self) -> Option<String> {
        self.ip.clone().filter(|ip| !bad(ip))
    }
}

/// sidecar.py:252-281 `checks_once` (the shell emits [`ChecksMsg::LOADING`]
/// first). `dns_servers` (nw-netprobe) runs only once ip-api succeeded;
/// `p1`/`loss1` are the latest [`NetState`] ping values.
pub fn checks_once(
    http: &dyn HttpJson,
    geo: &dyn GeoTables,
    ip: &str,
    p1: &str,
    loss1: u32,
    dns_servers: impl FnOnce() -> Vec<String>,
) -> ChecksMsg {
    let res = fetch_vpn(http, ip);
    let (hostname, _city) = fetch_host(http, ip); // W6: hostname only, no city fallback
    let Some(res) = res else {
        return ChecksMsg::FAILED;
    };
    let (leak, dns) = dns_leak(http, geo, &res.country_code, &dns_servers());
    ChecksMsg::Done {
        asn: res.asn,
        isp: if res.isp.is_empty() { res.org } else { res.isp },
        proxy: res.proxy,
        hosting: res.hosting,
        host: hostname,
        dns,
        dns_leak: leak,
        score: net_score(pms(p1), loss1.into(), leak),
    }
}

#[cfg(test)]
mod tests;
