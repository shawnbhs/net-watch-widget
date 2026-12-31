//! The only place that touches the network, behind a trait so that verdict and
//! diagnosis logic runs without it.

use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{IpAddr, SocketAddr, TcpStream};
use std::sync::{Arc, OnceLock};
use std::time::{Duration, Instant};

use rustls::pki_types::ServerName;
use rustls::{ClientConfig, ClientConnection, StreamOwned};

use crate::{Answer, ProbeError};

const CONNECT_TIMEOUT: Duration = Duration::from_secs(3);
/// Handshake, request and status line together.
const EXCHANGE_TIMEOUT: Duration = Duration::from_secs(5);
const MAX_STATUS_LINE: u64 = 1024;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Reach {
    Status(u16),
    /// TCP was accepted, then the connection was reset in answer to the SNI.
    ResetAfterHello,
    Failed,
}

pub(crate) trait Net: Sync {
    fn resolve(&self, server: IpAddr, host: &str, timeout: Duration) -> Result<Answer, ProbeError>;
    /// TLS to `addr` with `host` as SNI, then the HTTP status of `GET /`.
    fn reach(&self, addr: SocketAddr, host: &str) -> Reach;
    fn connects(&self, addr: SocketAddr) -> bool;
}

pub(crate) struct Live;

impl Net for Live {
    fn resolve(&self, server: IpAddr, host: &str, timeout: Duration) -> Result<Answer, ProbeError> {
        crate::query_a(server, host, timeout)
    }

    fn reach(&self, addr: SocketAddr, host: &str) -> Reach {
        let Ok(tcp) = TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT) else {
            return Reach::Failed;
        };
        let (Some(config), Ok(name)) = (tls_config(), ServerName::try_from(host.to_owned())) else {
            return Reach::Failed;
        };
        let Ok(mut tls) = ClientConnection::new(config, name) else {
            return Reach::Failed;
        };
        let mut tcp = Deadline {
            tcp,
            end: Instant::now() + EXCHANGE_TIMEOUT,
        };
        if let Err(e) = send_hello(&mut tls, &mut tcp) {
            log::debug!("{host} at {addr}: hello failed: {e}");
            return match e.kind() {
                io::ErrorKind::ConnectionReset => Reach::ResetAfterHello,
                _ => Reach::Failed,
            };
        }
        let mut stream = StreamOwned::new(tls, tcp);
        http_status(&mut stream, host).map_or(Reach::Failed, Reach::Status)
    }

    fn connects(&self, addr: SocketAddr) -> bool {
        TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT).is_ok()
    }
}

/// Sends the ClientHello and takes in the first bytes of the reply, so that a
/// reset at this point is told apart from a later failure.
fn send_hello(tls: &mut ClientConnection, tcp: &mut Deadline) -> io::Result<()> {
    while tls.wants_write() {
        tls.write_tls(tcp)?;
    }
    if tls.read_tls(tcp)? == 0 {
        return Err(io::ErrorKind::UnexpectedEof.into());
    }
    tls.process_new_packets()
        .map_err(|e| io::Error::new(io::ErrorKind::InvalidData, e))?;
    Ok(())
}

/// Bounds the whole exchange, so a peer that trickles bytes cannot stretch it.
struct Deadline {
    tcp: TcpStream,
    end: Instant,
}

impl Deadline {
    fn left(&self) -> io::Result<Duration> {
        Some(self.end.saturating_duration_since(Instant::now()))
            .filter(|left| !left.is_zero())
            .ok_or_else(|| io::ErrorKind::TimedOut.into())
    }
}

impl Read for Deadline {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        self.tcp.set_read_timeout(Some(self.left()?))?;
        self.tcp.read(buf)
    }
}

impl Write for Deadline {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.tcp.set_write_timeout(Some(self.left()?))?;
        self.tcp.write(buf)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.tcp.flush()
    }
}

fn tls_config() -> Option<Arc<ClientConfig>> {
    static CONFIG: OnceLock<Option<Arc<ClientConfig>>> = OnceLock::new();
    CONFIG
        .get_or_init(|| {
            let roots = rustls::RootCertStore {
                roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
            };
            // ponytail: the workspace enables only `ring`, deprecated for lacking
            // post-quantum KX (same as nw-transport). Switch when aws-lc-rs is on.
            #[allow(deprecated)]
            let provider = Arc::new(rustls::crypto::ring::default_provider());
            let config = ClientConfig::builder_with_provider(provider)
                .with_safe_default_protocol_versions()
                .ok()?
                .with_root_certificates(roots)
                .with_no_client_auth();
            Some(Arc::new(config))
        })
        .clone()
}

/// Sends `GET /` and reads no further than the status line.
pub(crate) fn http_status<S: Read + Write>(stream: &mut S, host: &str) -> Option<u16> {
    let request = format!(
        "GET / HTTP/1.1\r\nHost: {host}\r\nUser-Agent: NetWatch\r\nAccept: */*\r\nConnection: close\r\n\r\n"
    );
    stream.write_all(request.as_bytes()).ok()?;
    stream.flush().ok()?;
    let mut line = Vec::new();
    BufReader::new(stream.take(MAX_STATUS_LINE))
        .read_until(b'\n', &mut line)
        .ok()?;
    let line = std::str::from_utf8(line.strip_suffix(b"\n")?).ok()?;
    let mut words = line.split_ascii_whitespace();
    if !words.next()?.starts_with("HTTP/") {
        return None;
    }
    let status = words.next()?.parse().ok()?;
    (100..=599).contains(&status).then_some(status)
}
