use std::collections::HashMap;
use std::io::{self, Read, Write};
use std::net::{IpAddr, Ipv4Addr, SocketAddr, TcpListener};
use std::sync::Mutex;
use std::thread;
use std::time::Duration;

use crate::net::{Live, Net, Reach, http_status};
use crate::{
    Answer, BenchRow, Cause, Diagnosis, ProbeError, Resolver, SiteRow, Verdict, bench, diagnose,
    presets, site,
};

const PUBLIC: Ipv4Addr = Ipv4Addr::new(93, 184, 216, 34);
const SYSTEM: IpAddr = IpAddr::V4(Ipv4Addr::new(192, 168, 1, 1));
const GATEWAY: Option<IpAddr> = Some(SYSTEM);

type Dns = Result<(u8, Vec<Ipv4Addr>, u32), ProbeError>;

fn answers(ip: Ipv4Addr) -> Dns {
    Ok((0, vec![ip], 10))
}

struct Fake {
    /// Scripted replies per server, used in order; the last one repeats.
    dns: Mutex<HashMap<IpAddr, Vec<Dns>>>,
    reach: Reach,
    tcp: bool,
    reached: Mutex<Vec<SocketAddr>>,
}

impl Fake {
    fn new(reach: Reach) -> Self {
        Self {
            dns: Mutex::default(),
            reach,
            tcp: true,
            reached: Mutex::default(),
        }
    }

    fn server(self, ip: IpAddr, replies: Vec<Dns>) -> Self {
        self.dns.lock().unwrap().insert(ip, replies);
        self
    }

    /// Every preset's primary server gives `reply`.
    fn outside(mut self, reply: Dns) -> Self {
        for r in presets() {
            self = self.server(r.servers[0], vec![reply.clone()]);
        }
        self
    }
}

impl Net for Fake {
    fn resolve(&self, server: IpAddr, _: &str, _: Duration) -> Result<Answer, ProbeError> {
        let mut dns = self.dns.lock().unwrap();
        let Some(replies) = dns.get_mut(&server) else {
            return Err(ProbeError::Timeout);
        };
        let reply = if replies.len() > 1 {
            replies.remove(0)
        } else {
            replies[0].clone()
        };
        reply.map(|(rcode, ips, ms)| Answer { ips, rcode, ms })
    }

    fn reach(&self, addr: SocketAddr, _: &str) -> Reach {
        self.reached.lock().unwrap().push(addr);
        self.reach
    }

    fn connects(&self, _: SocketAddr) -> bool {
        self.tcp
    }
}

fn one_resolver() -> Vec<Resolver> {
    presets()[5..6].to_vec()
}

fn site_row(net: &Fake, host: &str, rs: &[Resolver]) -> SiteRow {
    let rows = Mutex::new(Vec::new());
    site::run(net, host, rs, &|row| rows.lock().unwrap().push(row));
    let mut rows = rows.into_inner().unwrap();
    assert_eq!(rows.len(), 1);
    rows.remove(0)
}

fn verdict_for(reply: Dns, reach: Reach) -> (SiteRow, usize) {
    let rs = one_resolver();
    let net = Fake::new(reach).server(rs[0].servers[0], vec![reply]);
    let row = site_row(&net, "example.com", &rs);
    let connections = net.reached.lock().unwrap().len();
    (row, connections)
}

#[test]
fn site_verdicts_follow_the_http_and_tls_outcome() {
    for (reach, verdict, http) in [
        (Reach::Status(200), Verdict::Opens, Some(200)),
        (Reach::Status(302), Verdict::Opens, Some(302)),
        (Reach::Status(403), Verdict::Sanctioned, Some(403)),
        (Reach::Status(451), Verdict::Sanctioned, Some(451)),
        (Reach::ResetAfterHello, Verdict::Filtered, None),
        (Reach::Failed, Verdict::ConnectFailed, None),
    ] {
        let (row, _) = verdict_for(answers(PUBLIC), reach);
        assert_eq!((row.verdict, row.http), (verdict, http), "{reach:?}");
        assert_eq!(row.ms.is_some(), http.is_some());
        assert_eq!(row.id, "cloudflare");
    }
}

#[test]
fn site_dns_failures_never_connect() {
    for reply in [
        Err(ProbeError::Timeout),
        Ok((3, vec![], 5)),
        Ok((0, vec![], 5)),
    ] {
        let (row, connections) = verdict_for(reply, Reach::Status(200));
        assert_eq!((row.verdict, connections), (Verdict::DnsFailed, 0));
    }
}

#[test]
fn block_page_answer_is_filtered_without_connecting() {
    let block_page = answers(Ipv4Addr::new(10, 10, 34, 36));
    let (row, connections) = verdict_for(block_page, Reach::Status(200));
    assert_eq!((row.verdict, connections), (Verdict::Filtered, 0));
}

#[test]
fn local_answers_are_never_connected_to() {
    for ip in [
        "127.0.0.1",
        "10.0.0.5",
        "172.16.0.1",
        "192.168.1.1",
        "169.254.1.1",
        "0.0.0.0",
        "100.64.0.1",
        "224.0.0.1",
        "255.255.255.255",
    ] {
        let (row, connections) = verdict_for(answers(ip.parse().unwrap()), Reach::Status(200));
        assert_eq!((row.verdict, connections), (Verdict::DnsFailed, 0), "{ip}");
    }
}

#[test]
fn site_test_falls_back_to_the_second_server() {
    let rs = one_resolver();
    let net = Fake::new(Reach::Status(200)).server(rs[0].servers[1], vec![answers(PUBLIC)]);
    assert_eq!(site_row(&net, "example.com", &rs).verdict, Verdict::Opens);
    assert_eq!(
        *net.reached.lock().unwrap(),
        [SocketAddr::from((PUBLIC, 443))]
    );
}

#[test]
fn an_invalid_host_is_never_resolved_or_contacted() {
    let net = Fake::new(Reach::Status(200)).outside(answers(PUBLIC));
    let row = site_row(&net, "a.com\r\nX: y", &one_resolver());
    assert_eq!(row.verdict, Verdict::DnsFailed);
    assert!(net.reached.lock().unwrap().is_empty());
}

fn bench_row(replies: Vec<Dns>) -> BenchRow {
    let rs = one_resolver();
    let net = Fake::new(Reach::Failed).server(rs[0].servers[0], replies);
    let rows = Mutex::new(Vec::new());
    bench::run(&net, &rs, &|row| rows.lock().unwrap().push(row));
    rows.into_inner().unwrap().pop().unwrap()
}

fn timed(ms: u32) -> Dns {
    Ok((0, vec![PUBLIC], ms))
}

#[test]
fn bench_takes_the_median_of_five() {
    let row = bench_row([50, 10, 900, 30, 20].map(timed).to_vec());
    assert_eq!((row.ms, row.loss), (Some(30), 0));
}

#[test]
fn bench_counts_lost_and_refused_queries() {
    let refused = Ok((5, vec![], 1));
    let lost = Err(ProbeError::Timeout);
    let row = bench_row(vec![timed(10), lost.clone(), refused, timed(30), timed(20)]);
    assert_eq!((row.ms, row.loss), (Some(20), 40));
    let dead = bench_row(vec![lost]);
    assert_eq!((dead.ms, dead.loss), (None, 100));
}

#[test]
fn bench_reports_every_resolver() {
    let net = Fake::new(Reach::Failed);
    let ids = Mutex::new(Vec::new());
    bench::run(&net, &presets(), &|row| ids.lock().unwrap().push(row.id));
    assert_eq!(ids.into_inner().unwrap().len(), presets().len());
}

fn run_diagnosis(net: &Fake, host: Option<&str>, gateway: Option<IpAddr>) -> Diagnosis {
    diagnose::run(net, host, &[SYSTEM], gateway)
}

fn healthy_net(reach: Reach) -> Fake {
    Fake::new(reach)
        .outside(answers(PUBLIC))
        .server(SYSTEM, vec![answers(PUBLIC)])
}

fn failed_steps(d: &Diagnosis) -> Vec<&str> {
    d.steps
        .iter()
        .filter(|s| !s.ok)
        .map(|s| s.name.as_str())
        .collect()
}

#[test]
fn diagnosis_of_a_working_network() {
    let d = run_diagnosis(&healthy_net(Reach::Status(200)), None, GATEWAY);
    assert_eq!(d.cause, Cause::Healthy);
    assert!(failed_steps(&d).is_empty() && d.steps.len() >= 3);
}

#[test]
fn diagnosis_of_a_site() {
    for (reach, cause) in [
        (Reach::Status(200), Cause::Healthy),
        (Reach::Status(403), Cause::Sanctioned),
        (Reach::ResetAfterHello, Cause::Filtered),
        (Reach::Failed, Cause::SiteDown),
    ] {
        let d = run_diagnosis(&healthy_net(reach), Some("example.com"), GATEWAY);
        assert_eq!(d.cause, cause, "{reach:?}");
    }
}

#[test]
fn diagnosis_without_network() {
    let mut net = Fake::new(Reach::Failed);
    net.tcp = false;
    assert_eq!(run_diagnosis(&net, None, None).cause, Cause::NoLink);
    assert_eq!(run_diagnosis(&net, None, GATEWAY).cause, Cause::NoInternet);
}

#[test]
fn diagnosis_of_broken_system_dns() {
    let net = Fake::new(Reach::Status(200)).outside(answers(PUBLIC));
    assert_eq!(run_diagnosis(&net, None, GATEWAY).cause, Cause::DnsBroken);
}

#[test]
fn diagnosis_of_a_block_page_answer() {
    let block_page = answers(Ipv4Addr::new(10, 10, 34, 35));
    let net = healthy_net(Reach::Status(200)).server(SYSTEM, vec![block_page]);
    let d = run_diagnosis(&net, Some("example.com"), GATEWAY);
    assert_eq!(d.cause, Cause::Filtered);
    assert!(net.reached.lock().unwrap().is_empty());
}

#[test]
fn diagnosis_of_a_name_nobody_knows() {
    let gone: Dns = Ok((3, vec![], 5));
    let net = Fake::new(Reach::Failed)
        .outside(gone.clone())
        .server(SYSTEM, vec![gone]);
    let d = run_diagnosis(&net, Some("nothing.example"), GATEWAY);
    assert_eq!(d.cause, Cause::SiteDown);
}

#[test]
fn blocked_outside_dns_is_visible_and_not_a_fault_by_itself() {
    let net = Fake::new(Reach::Status(200)).server(SYSTEM, vec![answers(PUBLIC)]);
    let d = run_diagnosis(&net, None, GATEWAY);
    assert_eq!(d.cause, Cause::Healthy);
    assert_eq!(failed_steps(&d), ["Outside DNS is blocked on this network"]);
}

#[test]
fn diagnosis_of_an_invalid_site_name_contacts_nothing() {
    let net = healthy_net(Reach::Status(200));
    let d = run_diagnosis(&net, Some("http://a.com/x"), GATEWAY);
    assert_eq!(failed_steps(&d), ["Site name is valid"]);
    assert!(net.reached.lock().unwrap().is_empty());
}

/// Accepts one connection, waits for the ClientHello, then hands the socket over.
fn tls_peer(then: impl FnOnce(std::net::TcpStream) + Send + 'static) -> SocketAddr {
    let listener = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = listener.local_addr().unwrap();
    thread::spawn(move || {
        let (stream, _) = listener.accept().unwrap();
        stream.peek(&mut [0]).unwrap();
        then(stream);
    });
    addr
}

#[test]
fn a_reset_after_client_hello_is_detected() {
    // Closing with unread input makes the kernel send RST.
    let addr = tls_peer(drop);
    assert_eq!(Live.reach(addr, "example.com"), Reach::ResetAfterHello);
}

#[test]
fn a_peer_that_is_not_tls_is_only_a_failure() {
    let addr = tls_peer(|mut stream| {
        let mut buf = [0; 4096];
        let _ = stream.read(&mut buf);
        let _ = stream.write_all(b"HTTP/1.1 400 Bad Request\r\n\r\n");
        let _ = stream.read(&mut buf);
    });
    assert_eq!(Live.reach(addr, "example.com"), Reach::Failed);
}

struct Pipe {
    reply: io::Cursor<Vec<u8>>,
    sent: Vec<u8>,
}

impl Read for Pipe {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.reply.read(buf)
    }
}

impl Write for Pipe {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.sent.extend(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

#[test]
fn http_status_reads_only_a_valid_status_line() {
    let status = |reply: &[u8]| {
        let mut pipe = Pipe {
            reply: io::Cursor::new(reply.to_vec()),
            sent: Vec::new(),
        };
        let code = http_status(&mut pipe, "example.com");
        assert!(
            pipe.sent
                .starts_with(b"GET / HTTP/1.1\r\nHost: example.com\r\n")
        );
        code
    };
    assert_eq!(
        status(b"HTTP/1.1 451 Unavailable\r\nX: y\r\n\r\n"),
        Some(451)
    );
    for bad in [
        &b""[..],
        b"SSH-2.0\r\n",
        b"HTTP/1.1 abc\r\n",
        b"HTTP/1.1 99999\r\n",
        b"HTTP/1.1 200",
        &[b'H'; 5000],
        &[0xFF, 0x0A],
    ] {
        assert_eq!(status(bad), None);
    }
}
