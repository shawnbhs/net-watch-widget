//! nw-transport: the AI-only HTTPS boundary. Port of `aitransport.py` (129 lines).
//!
//! "User-space checks, not a packet-level kill switch. No proxy, redirects,
//! pooling or IPv6 fallback." (aitransport.py:1-4)
//!
//! DIVERGENCE (hardening): the OS resolver is never asked. An unblocking DNS
//! answers AI names with its own proxy, so names are resolved over HTTPS at a
//! literal address, and each connection proves its own country before a token
//! is sent on it.
//!
//! Hand-rolled HTTP/1.1 over `std::net::TcpStream` + `rustls` so the geo
//! re-check sits between the TLS handshake and sending the request
//! (aitransport.py:104-108). Every failure returns a [`Response`] with
//! `status == 0`; nothing here panics or echoes the URL, headers or body.

use std::cell::Cell;
use std::collections::BTreeMap;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{IpAddr, Ipv4Addr, TcpStream};
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::{Duration, Instant};

use nw_core::Clock;

/// Host allowlist `_HOSTS` (aitransport.py:14-19). Exact, lowercase.
pub const HOSTS: [&str; 13] = [
    "api.anthropic.com",
    "platform.claude.com",
    "chatgpt.com",
    "auth.openai.com",
    "api2.cursor.sh",
    "cursor.com",
    "api.github.com",
    "server.codeium.com",
    "api.kimi.com",
    "api.cline.bot",
    "api.z.ai",
    "open.bigmodel.cn",
    "backboard.railway.com",
];

/// `raw` of the denied tuple `(0, None, 'geo_blocked', {})` (aitransport.py:21).
/// aiproviders.py:350 maps `status 0 + raw == "geo_blocked"` to `transport_denied`.
pub const GEO_BLOCKED: &str = "geo_blocked";

/// Default timeout of `ai_request` (aitransport.py:85).
pub const DEFAULT_TIMEOUT_S: f64 = 20.0;

/// Max evidence age in seconds (aitransport.py:43).
pub const MAX_EVIDENCE_AGE_S: f64 = 10.0;

/// http.client `_MAXLINE` / `_MAXHEADERS`.
const MAX_LINE: usize = 65536;
const MAX_HEADERS: usize = 100;

/// One geo observation, the dict the Python provider returns (aitransport.py:30-46).
#[derive(Debug, Clone, PartialEq)]
pub struct Evidence {
    /// `gen` is a reserved keyword in edition 2024, hence `r#gen`.
    pub r#gen: u64,
    pub ok: bool,
    pub blocked: bool,
    pub iran: bool,
    pub cc: String,
    pub ip: String,
    pub current_ip: String,
    /// Epoch seconds of the observation.
    pub ts: f64,
}

/// Process-local evidence supplier (`register_geo_provider`, aitransport.py:24-27).
/// `None` = no authority = deny.
pub trait GeoEvidenceProvider: Send + Sync {
    fn evidence(&self) -> Option<Evidence>;
}

/// `(status, json_or_None, raw, headers_lowercase)` (aitransport.py:86).
/// `status == 0` means the vendor was never reached.
#[derive(Clone, PartialEq)]
pub struct Response {
    pub status: u16,
    pub json: Option<serde_json::Value>,
    pub raw: String,
    /// Lower-cased names; duplicates collapse like a Python dict (first
    /// position, last value).
    pub headers: Vec<(String, String)>,
}

/// Body may carry vendor tokens (refresh responses): Debug never prints it.
impl std::fmt::Debug for Response {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Response")
            .field("status", &self.status)
            .field("raw_len", &self.raw.len())
            .field("headers", &self.headers.len())
            .finish()
    }
}

impl Response {
    fn failed(raw: &str) -> Self {
        Self {
            status: 0,
            json: None,
            raw: raw.to_string(),
            headers: Vec::new(),
        }
    }
    /// The denied tuple (aitransport.py:21).
    pub fn denied() -> Self {
        Self::failed(GEO_BLOCKED)
    }
    /// True for a local transport refusal (aiproviders.py:350).
    pub fn is_denied(&self) -> bool {
        self.status == 0 && self.raw == GEO_BLOCKED
    }
    /// Lower-cased header lookup.
    pub fn header(&self, name: &str) -> Option<&str> {
        let name = name.to_ascii_lowercase();
        self.headers
            .iter()
            .find(|(k, _)| *k == name)
            .map(|(_, v)| v.as_str())
    }
}

// ------------------------------------------------------------ geo evidence

/// `_allowed_generation` validity rules (aitransport.py:37-43).
fn valid_generation(ev: &Evidence, now: f64) -> Option<u64> {
    let age = now - ev.ts;
    let cc = ev.cc.as_bytes();
    let ok = ev.ok
        && !ev.blocked
        && !ev.iran
        && cc.len() == 2
        && cc.iter().all(u8::is_ascii_alphabetic)
        && !ev.cc.eq_ignore_ascii_case("IR")
        && ev.ip == ev.current_ip
        && ev.ip.parse::<Ipv4Addr>().is_ok()
        && age.is_finite()
        && (0.0..=MAX_EVIDENCE_AGE_S).contains(&age);
    ok.then_some(ev.r#gen)
}

/// Fresh evidence each call; a panicking provider denies like a Python
/// exception does (aitransport.py:30-46).
fn evidence(geo: &dyn GeoEvidenceProvider) -> Option<Evidence> {
    catch_unwind(AssertUnwindSafe(|| geo.evidence()))
        .ok()
        .flatten()
}

fn valid_now(ev: &Evidence, clock: &dyn Clock) -> Option<u64> {
    let now = catch_unwind(AssertUnwindSafe(|| clock.now())).ok()?;
    valid_generation(ev, now)
}

fn allowed_generation(geo: &dyn GeoEvidenceProvider, clock: &dyn Clock) -> Option<u64> {
    valid_now(&evidence(geo)?, clock)
}

/// After the request is sent only a proven bad route ends it. The answer may
/// hold a rotated login token; dropping it because a check is merely due would
/// lose the account and protect nothing.
fn route_lost(geo: &dyn GeoEvidenceProvider, ip: &str) -> bool {
    evidence(geo).is_none_or(|e| {
        e.blocked
            || e.iran
            || e.cc.eq_ignore_ascii_case("IR")
            || (e.current_ip != ip && e.current_ip.parse::<Ipv4Addr>().is_ok())
    })
}

/// `allowed(generation=None)` (aitransport.py:49-52): evidence valid now and,
/// when `generation` is given, the same observation as before DNS/TCP/TLS.
/// Used standalone by `aiacct usage` (tools/aiacct.py:640-641).
pub fn allowed(geo: &dyn GeoEvidenceProvider, clock: &dyn Clock, generation: Option<u64>) -> bool {
    match allowed_generation(geo, clock) {
        Some(cur) => generation.is_none_or(|g| g == cur),
        None => false,
    }
}

// ------------------------------------------------------------ URL guard

#[derive(Debug)]
enum Stop {
    Denied,
    /// Python exception type name; never a message.
    Err(&'static str),
}

/// URL check (aitransport.py:92-97) + path rebuild (aitransport.py:111).
/// Returns the allowlisted host (the constant itself) and the request target.
/// Deliberately stricter than `urlsplit`: any control char, space or
/// non-ASCII host denies instead of being stripped/normalised.
fn parse_url(url: &str) -> Result<(&'static str, String), Stop> {
    if url.chars().any(|c| c == '\\' || c.is_control() || c == ' ') {
        return Err(Stop::Denied); // covers \r \n \t \\ (aitransport.py:96)
    }
    let (scheme, rest) = url.split_once(':').ok_or(Stop::Denied)?;
    if !scheme.eq_ignore_ascii_case("https") {
        return Err(Stop::Denied);
    }
    let rest = rest.strip_prefix("//").ok_or(Stop::Denied)?;
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (netloc, tail) = rest.split_at(end);
    if netloc.contains('[') || netloc.contains(']') {
        return Err(Stop::Denied);
    }
    // hostname = after last '@', before first ':' (urllib _hostinfo).
    let hostinfo = netloc.rsplit_once('@').map_or(netloc, |(_, h)| h);
    let (hostname, port) = hostinfo.split_once(':').unwrap_or((hostinfo, ""));
    let host = HOSTS
        .iter()
        .copied()
        .find(|h| hostname.is_ascii() && h.eq_ignore_ascii_case(hostname))
        .ok_or(Stop::Denied)?;
    if !port.is_empty() {
        // urllib .port: non-digit or out of range raises ValueError.
        if !port.bytes().all(|b| b.is_ascii_digit()) {
            return Err(Stop::Err("ValueError"));
        }
        match port.parse::<u32>() {
            Ok(443) => {}
            Ok(p) if p <= 65535 => return Err(Stop::Denied),
            _ => return Err(Stop::Err("ValueError")),
        }
    }
    if netloc.contains('@') {
        return Err(Stop::Denied); // username/password (even empty) present
    }
    let (before_frag, fragment) = tail.split_once('#').unwrap_or((tail, ""));
    if !fragment.is_empty() {
        return Err(Stop::Denied);
    }
    let (path, query) = before_frag.split_once('?').unwrap_or((before_frag, ""));
    // urlunsplit(('', '', path or '/', query, '')): a '//' path gains '//'.
    let mut target = String::new();
    if path.starts_with("//") {
        target.push_str("//");
    }
    target.push_str(if path.is_empty() { "/" } else { path });
    if !query.is_empty() {
        target.push('?');
        target.push_str(query);
    }
    Ok((host, target))
}

// ------------------------------------------------------------ request bytes

fn is_tchar(b: u8) -> bool {
    b.is_ascii_alphanumeric() || b"!#$%&'*+-.^_`|~".contains(&b)
}

/// latin-1 encode like http.client `putheader` (UnicodeEncodeError above U+00FF).
fn push_latin1(out: &mut Vec<u8>, s: &str) -> Result<(), Stop> {
    for c in s.chars() {
        let b = u8::try_from(u32::from(c)).map_err(|_| Stop::Err("UnicodeEncodeError"))?;
        out.push(b);
    }
    Ok(())
}

/// http.client `_send_request` order: request line, Accept-Encoding: identity,
/// Content-Length, caller headers (minus Host/Connection), Host, Connection: close
/// (aitransport.py:98-101, 112). Validated before connecting.
fn build_request(
    method: &str,
    target: &str,
    host: &str,
    headers: &[(String, String)],
    body: Option<&[u8]>,
) -> Result<Vec<u8>, Stop> {
    if method.is_empty() || !method.bytes().all(is_tchar) {
        return Err(Stop::Err("ValueError"));
    }
    if !target.is_ascii() {
        return Err(Stop::Err("UnicodeEncodeError"));
    }
    if target.bytes().any(|b| b <= 0x20 || b == 0x7f) {
        return Err(Stop::Err("InvalidURL"));
    }
    let kept: Vec<&(String, String)> = headers
        .iter()
        .filter(|(k, _)| !k.eq_ignore_ascii_case("host") && !k.eq_ignore_ascii_case("connection"))
        .collect();
    let has = |n: &str| kept.iter().any(|(k, _)| k.eq_ignore_ascii_case(n));
    let mut lines: Vec<(&str, String)> = Vec::new();
    if !has("accept-encoding") {
        lines.push(("Accept-Encoding", "identity".into()));
    }
    if !has("content-length") && !has("transfer-encoding") {
        let expects_body = ["PATCH", "POST", "PUT"]
            .iter()
            .any(|m| m.eq_ignore_ascii_case(method));
        match body {
            Some(b) => lines.push(("Content-Length", b.len().to_string())),
            None if expects_body => lines.push(("Content-Length", "0".into())),
            None => {}
        }
    }
    for (k, v) in &kept {
        if k.is_empty() || !k.bytes().all(is_tchar) || v.contains(['\r', '\n', '\0']) {
            return Err(Stop::Err("ValueError"));
        }
        lines.push((k.as_str(), v.clone()));
    }
    lines.push(("Host", host.to_string()));
    lines.push(("Connection", "close".into()));

    let mut out = format!("{method} {target} HTTP/1.1\r\n").into_bytes();
    for (k, v) in lines {
        out.extend_from_slice(k.as_bytes());
        out.extend_from_slice(b": ");
        push_latin1(&mut out, &v)?;
        out.extend_from_slice(b"\r\n");
    }
    out.extend_from_slice(b"\r\n");
    if let Some(b) = body {
        out.extend_from_slice(b);
    }
    Ok(out)
}

// ------------------------------------------------------------ errors

/// Python exception type name for an io error; never the message.
fn io_name(e: &io::Error) -> &'static str {
    if let Some(tls) = e.get_ref().and_then(|x| x.downcast_ref::<rustls::Error>()) {
        return match tls {
            rustls::Error::InvalidCertificate(_) => "SSLCertVerificationError",
            _ => "SSLError",
        };
    }
    match e.kind() {
        io::ErrorKind::TimedOut | io::ErrorKind::WouldBlock => "TimeoutError",
        io::ErrorKind::ConnectionRefused => "ConnectionRefusedError",
        io::ErrorKind::ConnectionReset => "ConnectionResetError",
        io::ErrorKind::ConnectionAborted => "ConnectionAbortedError",
        io::ErrorKind::BrokenPipe => "BrokenPipeError",
        io::ErrorKind::UnexpectedEof => "SSLEOFError",
        _ => "OSError",
    }
}

// ------------------------------------------------------------ connect

/// Bidirectional byte stream (TLS in prod, in-memory in tests).
trait Stream: Read + Write {}
impl<T: Read + Write> Stream for T {}

/// DNS + TCP + TLS handshake. Internal seam so tests drive the whole state
/// machine without a network.
trait Dialer {
    fn dial(&self, host: &'static str, timeout: Duration) -> Result<Box<dyn Stream>, &'static str>;
}

/// DNS over HTTPS by literal address: the system DNS has no say in it.
const DOH_SERVERS: [(Ipv4Addr, &str); 2] = [
    (Ipv4Addr::new(1, 1, 1, 1), "1.1.1.1"),
    (Ipv4Addr::new(1, 0, 0, 1), "1.0.0.1"),
];
const DOH_TIMEOUT: Duration = Duration::from_secs(5);
const DOH_KEEP: Duration = Duration::from_secs(300);
static RESOLVED: Mutex<BTreeMap<&str, (Ipv4Addr, Instant)>> = Mutex::new(BTreeMap::new());

fn resolved() -> std::sync::MutexGuard<'static, BTreeMap<&'static str, (Ipv4Addr, Instant)>> {
    RESOLVED.lock().unwrap_or_else(|e| e.into_inner())
}

/// First IPv4 answer; the caller never retries other A records. No answer is
/// an error: there is no fallback to the system DNS.
fn resolve(host: &'static str) -> Result<Ipv4Addr, &'static str> {
    if let Some((ip, at)) = resolved().get(host)
        && at.elapsed() < DOH_KEEP
    {
        return Ok(*ip);
    }
    let path = format!("/dns-query?name={host}&type=A");
    let ip = DOH_SERVERS
        .iter()
        .find_map(|(addr, name)| {
            let mut s = connect(*addr, name, DOH_TIMEOUT).ok()?;
            first_a(&plain_get(&mut s, name, &path, "application/dns-json").ok()?)
        })
        .ok_or("gaierror")?;
    resolved().insert(host, (ip, Instant::now()));
    Ok(ip)
}

fn first_a(r: &Response) -> Option<Ipv4Addr> {
    let answers = r.json.as_ref().filter(|_| r.status == 200)?.get("Answer")?;
    answers
        .as_array()?
        .iter()
        .filter(|a| a["type"] == 1)
        .find_map(|a| a["data"].as_str()?.parse().ok())
}

/// A GET without credentials that leaves the connection usable.
fn plain_get(
    s: &mut (impl Read + Write),
    host: &str,
    path: &str,
    accept: &str,
) -> Result<Response, &'static str> {
    let req = format!(
        "GET {path} HTTP/1.1\r\nHost: {host}\r\nUser-Agent: Mozilla/5.0\r\nAccept: {accept}\r\nAccept-Encoding: identity\r\n\r\n"
    );
    s.write_all(req.as_bytes()).map_err(|e| io_name(&e))?;
    s.flush().map_err(|e| io_name(&e))?;
    let mut r = BufReader::new(s);
    let res = read_response(&mut r, "GET").map_err(|e| match e {
        Stop::Err(name) => name,
        Stop::Denied => GEO_BLOCKED,
    })?;
    // Bytes nobody asked for would be read as the answer to the real request.
    if r.buffer().is_empty() {
        Ok(res)
    } else {
        Err("BadStatusLine")
    }
}

/// Hosts behind Cloudflare: its edge tells which country a connection came from.
// The other hosts serve no trace (checked 2026-12-30), see `same_route`. If one
// of these leaves Cloudflare its requests are refused until it is removed here.
const TRACED: [&str; 6] = [
    "api.anthropic.com",
    "platform.claude.com",
    "chatgpt.com",
    "auth.openai.com",
    "api.kimi.com",
    "backboard.railway.com",
];

/// Ask on this very connection which country it leaves from. Split tunnels and
/// proxies can send one host another way than the geo gate's own checks.
fn check_route(s: &mut (impl Read + Write), host: &str, cc: &str) -> Result<(), &'static str> {
    let r = plain_get(s, host, "/cdn-cgi/trace", "*/*")?;
    let loc = r.raw.lines().find_map(|l| l.strip_prefix("loc="));
    let same = loc.is_some_and(|l| l.trim().eq_ignore_ascii_case(cc));
    if r.status == 200 && same && !cc.eq_ignore_ascii_case("IR") {
        Ok(())
    } else {
        Err(GEO_BLOCKED)
    }
}

/// Prove the route of a fresh connection before anything secret is written.
fn prove(
    s: &mut (impl Read + Write),
    host: &str,
    cc: &str,
    untraced: impl FnOnce() -> Result<(), &'static str>,
) -> Result<(), &'static str> {
    if TRACED.contains(&host) {
        check_route(s, host, cc)
    } else {
        untraced()
    }
}

/// For hosts without a trace: a connection that does prove its country must
/// leave from the same local address, so a split tunnel is caught.
// ponytail: a proxy app that picks the exit by site name behind one adapter
// looks the same from here; nothing on this machine can tell.
fn same_route(local: IpAddr, cc: &str) -> Result<(), &'static str> {
    let (mut s, name) = DOH_SERVERS
        .iter()
        .find_map(|(ip, name)| Some((connect(*ip, name, DOH_TIMEOUT).ok()?, *name)))
        .ok_or(GEO_BLOCKED)?;
    check_route(&mut s, name, cc)?;
    match s.sock.local_addr() {
        Ok(a) if a.ip() == local => Ok(()),
        _ => Err(GEO_BLOCKED),
    }
}

/// `ssl.create_default_context()` equivalent: webpki roots, TLS 1.2+, hostname
/// verification; no session resumption (one fresh context per call in Python).
fn tls_config() -> Result<Arc<rustls::ClientConfig>, &'static str> {
    static CFG: OnceLock<Option<Arc<rustls::ClientConfig>>> = OnceLock::new();
    CFG.get_or_init(|| {
        let roots = rustls::RootCertStore {
            roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
        };
        // ponytail: workspace rustls enables only `ring` (no aws-lc-rs), whose provider is
        // deprecated for lacking post-quantum KX. Same suites Python's ssl offers; switch to
        // aws-lc-rs when the workspace enables it.
        #[allow(deprecated)]
        let provider = Arc::new(rustls::crypto::ring::default_provider());
        let mut cfg = rustls::ClientConfig::builder_with_provider(provider)
            .with_safe_default_protocol_versions()
            .ok()?
            .with_root_certificates(roots)
            .with_no_client_auth();
        cfg.resumption = rustls::client::Resumption::disabled();
        Some(Arc::new(cfg))
    })
    .clone()
    .ok_or("SSLError")
}

type Tls = rustls::StreamOwned<rustls::ClientConnection, TcpStream>;

/// Direct socket (no proxy, env never read) + TLS handshake; SNI and
/// certificate identity = `name` (aitransport.py:74-82).
fn connect(ip: Ipv4Addr, name: &'static str, timeout: Duration) -> Result<Tls, &'static str> {
    let mut tcp =
        TcpStream::connect_timeout(&(ip, 443).into(), timeout).map_err(|e| io_name(&e))?;
    tcp.set_read_timeout(Some(timeout))
        .map_err(|e| io_name(&e))?;
    tcp.set_write_timeout(Some(timeout))
        .map_err(|e| io_name(&e))?;
    let name = rustls::pki_types::ServerName::try_from(name).map_err(|_| "SSLError")?;
    let mut tls = rustls::ClientConnection::new(tls_config()?, name).map_err(|_| "SSLError")?;
    while tls.is_handshaking() {
        tls.complete_io(&mut tcp).map_err(|e| io_name(&e))?;
    }
    Ok(rustls::StreamOwned::new(tls, tcp))
}

/// Real dialer: IPv4 only, resolved without the system DNS, route proven.
struct TlsDialer<'a> {
    geo: &'a dyn GeoEvidenceProvider,
}

impl Dialer for TlsDialer<'_> {
    fn dial(&self, host: &'static str, timeout: Duration) -> Result<Box<dyn Stream>, &'static str> {
        let mut tls = connect(resolve(host)?, host, timeout).inspect_err(|_| {
            resolved().remove(host);
        })?;
        let cc = self.geo.evidence().ok_or(GEO_BLOCKED)?.cc;
        let local = tls.sock.local_addr().map_err(|e| io_name(&e))?.ip();
        prove(&mut tls, host, &cc, || same_route(local, &cc))?;
        // Slice reads so `Checked` gets between-chunk checkpoints.
        tls.sock
            .set_read_timeout(Some(timeout.min(READ_SLICE)))
            .map_err(|e| io_name(&e))?;
        Ok(Box::new(tls))
    }
}

// ------------------------------------------------------------ response

/// Python ssl `suppress_ragged_eofs=True`: peer close without close_notify = EOF.
struct RaggedEof<S>(S);
impl<S: Read> Read for RaggedEof<S> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        match self.0.read(buf) {
            Err(e) if e.kind() == io::ErrorKind::UnexpectedEof => Ok(0),
            r => r,
        }
    }
}

fn read_line<R: BufRead>(r: &mut R) -> Result<Vec<u8>, Stop> {
    let mut line = Vec::new();
    r.by_ref()
        .take(MAX_LINE as u64 + 1)
        .read_until(b'\n', &mut line)
        .map_err(|e| Stop::Err(io_name(&e)))?;
    if line.len() > MAX_LINE {
        return Err(Stop::Err("LineTooLong"));
    }
    Ok(line)
}

/// Status line (http.client `_read_status`).
fn read_status<R: BufRead>(r: &mut R) -> Result<u16, Stop> {
    let line = read_line(r)?;
    if line.is_empty() {
        return Err(Stop::Err("RemoteDisconnected"));
    }
    let text = String::from_utf8_lossy(&line);
    let mut parts = text.split_ascii_whitespace();
    let version = parts.next().unwrap_or("");
    if !version.starts_with("HTTP/") {
        return Err(Stop::Err("BadStatusLine"));
    }
    let code = parts.next().unwrap_or("");
    match code.parse::<u16>() {
        Ok(s)
            if code.len() == 3
                && code.bytes().all(|b| b.is_ascii_digit())
                && (100..=999).contains(&s) =>
        {
            Ok(s)
        }
        _ => Err(Stop::Err("BadStatusLine")),
    }
}

/// Header block until blank line; folds continuation lines; iso-8859-1 decode.
fn read_headers<R: BufRead>(r: &mut R) -> Result<Vec<(String, String)>, Stop> {
    let mut out: Vec<(String, String)> = Vec::new();
    loop {
        let line = read_line(r)?;
        let t = line.trim_ascii();
        if t.is_empty() {
            return Ok(out);
        }
        if out.len() >= MAX_HEADERS {
            return Err(Stop::Err("HTTPException"));
        }
        let latin1: String = t.iter().map(|&b| char::from(b)).collect();
        if matches!(line.first(), Some(b' ' | b'\t')) {
            if let Some(last) = out.last_mut() {
                last.1.push(' ');
                last.1.push_str(&latin1);
            }
            continue;
        }
        if let Some((k, v)) = latin1.split_once(':') {
            out.push((k.trim().to_ascii_lowercase(), v.trim().to_string()));
        }
    }
}

fn find_header<'a>(h: &'a [(String, String)], name: &str) -> Option<&'a str> {
    h.iter().find(|(k, _)| k == name).map(|(_, v)| v.as_str())
}

/// Largest response body accepted; vendor/MITM-controlled lengths never size an allocation past it.
const MAX_BODY: usize = 8 << 20;

fn read_exact_or_incomplete<R: Read>(r: &mut R, n: usize, out: &mut Vec<u8>) -> Result<(), Stop> {
    let start = out.len();
    if n > MAX_BODY.saturating_sub(start) {
        return Err(Stop::Err("BodyTooLarge"));
    }
    out.resize(start + n, 0);
    r.read_exact(&mut out[start..]).map_err(|e| match e.kind() {
        io::ErrorKind::UnexpectedEof => Stop::Err("IncompleteRead"),
        _ => Stop::Err(io_name(&e)),
    })
}

/// http.client `_read_chunked`: hex size (`;ext` ignored), data, CRLF; trailers
/// after the 0 chunk are discarded. Malformed size -> IncompleteRead.
fn read_chunked<R: BufRead>(r: &mut R) -> Result<Vec<u8>, Stop> {
    let mut body = Vec::new();
    loop {
        let line = read_line(r)?;
        let size_txt = line.split(|&b| b == b';').next().unwrap_or(&[]);
        let size = std::str::from_utf8(size_txt.trim_ascii())
            .ok()
            .filter(|s| !s.is_empty() && s.bytes().all(|b| b.is_ascii_hexdigit()))
            .and_then(|s| usize::from_str_radix(s, 16).ok())
            .ok_or(Stop::Err("IncompleteRead"))?;
        if size == 0 {
            loop {
                let t = read_line(r)?;
                if t.is_empty() || t.trim_ascii().is_empty() {
                    return Ok(body);
                }
            }
        }
        read_exact_or_incomplete(r, size, &mut body)?;
        let mut crlf = Vec::new();
        read_exact_or_incomplete(r, 2, &mut crlf)?;
    }
}

/// `conn.getresponse()` + `read()` + header lower-casing (aitransport.py:113-120).
fn read_response<R: BufRead>(r: &mut R, method: &str) -> Result<Response, Stop> {
    let (status, raw_headers) = loop {
        let status = read_status(r)?;
        let headers = read_headers(r)?;
        if status != 100 {
            break (status, headers); // http.client skips only 100 Continue
        }
    };
    // Python dict semantics: first position, last value.
    let mut headers: Vec<(String, String)> = Vec::new();
    for (k, v) in raw_headers {
        match headers.iter_mut().find(|(hk, _)| *hk == k) {
            Some(slot) => slot.1 = v,
            None => headers.push((k, v)),
        }
    }
    let chunked = find_header(&headers, "transfer-encoding")
        .is_some_and(|v| v.eq_ignore_ascii_case("chunked"));
    let length =
        find_header(&headers, "content-length").and_then(|v| v.trim().parse::<usize>().ok());
    let no_body = method.eq_ignore_ascii_case("HEAD")
        || status == 204
        || status == 304
        || (100..200).contains(&status);
    let body = if no_body {
        Vec::new()
    } else if chunked {
        read_chunked(r)?
    } else if let Some(n) = length {
        let mut b = Vec::new();
        read_exact_or_incomplete(r, n, &mut b)?;
        b
    } else {
        let mut b = Vec::new();
        r.take(MAX_BODY as u64 + 1)
            .read_to_end(&mut b)
            .map_err(|e| Stop::Err(io_name(&e)))?;
        if b.len() > MAX_BODY {
            return Err(Stop::Err("BodyTooLarge"));
        }
        b
    };
    let raw = String::from_utf8_lossy(&body).into_owned();
    // json.loads('null') is None in Python: JSON null maps to None too.
    let json = serde_json::from_str(&raw)
        .ok()
        .filter(|v: &serde_json::Value| !v.is_null());
    Ok(Response {
        status,
        json,
        raw,
        headers,
    })
}

// ------------------------------------------------------------ ai_request

struct Call<'a> {
    method: &'a str,
    url: &'a str,
    headers: &'a [(String, String)],
    body: Option<&'a [u8]>,
    timeout_s: f64,
}

/// Check sequence (aitransport.py:89-120): evidence -> URL -> request build ->
/// `allowed(gen)` -> DNS+TCP+TLS -> `allowed(gen)` -> send -> read.
fn run(
    dialer: &dyn Dialer,
    c: &Call,
    geo: &dyn GeoEvidenceProvider,
    clock: &dyn Clock,
) -> Result<Response, Stop> {
    let start = evidence(geo).ok_or(Stop::Denied)?;
    let generation = valid_now(&start, clock).ok_or(Stop::Denied)?;
    let (host, target) = parse_url(c.url)?;
    let request = build_request(c.method, &target, host, c.headers, c.body)?;
    let timeout = Duration::try_from_secs_f64(c.timeout_s)
        .ok()
        .filter(|d| !d.is_zero())
        .ok_or(Stop::Err("ValueError"))?;
    if !allowed(geo, clock, Some(generation)) {
        return Err(Stop::Denied);
    }
    let mut stream = dialer.dial(host, timeout).map_err(Stop::Err)?;
    if !allowed(geo, clock, Some(generation)) {
        return Err(Stop::Denied); // stream dropped = closed; nothing sent
    }
    stream
        .write_all(&request)
        .map_err(|e| Stop::Err(io_name(&e)))?;
    stream.flush().map_err(|e| Stop::Err(io_name(&e)))?;
    let revoked = Cell::new(false);
    let check = || !route_lost(geo, &start.ip);
    let guard = Checked {
        inner: RaggedEof(stream),
        check: &check,
        deadline: Instant::now() + timeout,
        revoked: &revoked,
    };
    let mut reader = BufReader::new(guard);
    let res = read_response(&mut reader, c.method);
    if revoked.get() {
        return Err(Stop::Denied); // reader (and socket) dropped on return
    }
    res
}

/// Short socket read timeout so a read returns control between chunks.
const READ_SLICE: Duration = Duration::from_millis(250);

/// Re-checks the route before every read and on every socket
/// read-timeout slice; enforces the overall deadline. On a lost route it sets
/// `revoked` and fails the read so the caller drops the socket.
struct Checked<'a, S> {
    inner: S,
    check: &'a dyn Fn() -> bool,
    deadline: Instant,
    revoked: &'a Cell<bool>,
}

impl<S: Read> Read for Checked<'_, S> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            if !(self.check)() {
                self.revoked.set(true);
                return Err(io::Error::other("geo evidence changed"));
            }
            match self.inner.read(buf) {
                Err(e)
                    if matches!(
                        e.kind(),
                        io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                    ) =>
                {
                    if Instant::now() >= self.deadline {
                        return Err(io::Error::from(io::ErrorKind::TimedOut));
                    }
                }
                r => return r,
            }
        }
    }
}

fn request_with(
    dialer: &dyn Dialer,
    c: &Call,
    geo: &dyn GeoEvidenceProvider,
    clock: &dyn Clock,
) -> Response {
    match catch_unwind(AssertUnwindSafe(|| run(dialer, c, geo, clock))) {
        Ok(Ok(r)) => r,
        Ok(Err(Stop::Denied)) => Response::denied(),
        // Never echo request, URL, token, or exception message (aitransport.py:121-123).
        Ok(Err(Stop::Err(name))) => Response::failed(name),
        Err(_) => Response::failed("Exception"),
    }
}

/// `ai_request(method, url, headers, body=None, timeout=20)` (aitransport.py:85-129).
/// One connection, no proxy, no redirect, no reconnect, no pooling. Never panics.
/// Blocking: call from a worker thread.
pub fn ai_request(
    method: &str,
    url: &str,
    headers: &[(String, String)],
    body: Option<&[u8]>,
    timeout_s: f64,
    geo: &dyn GeoEvidenceProvider,
    clock: &dyn Clock,
) -> Response {
    let call = Call {
        method,
        url,
        headers,
        body,
        timeout_s,
    };
    // Look the name up first: `run` must fit between two network observations.
    if allowed(geo, clock, None)
        && let Ok((host, _)) = parse_url(url)
    {
        let _ = resolve(host);
    }
    request_with(&TlsDialer { geo }, &call, geo, clock)
}

#[cfg(test)]
mod tests;
