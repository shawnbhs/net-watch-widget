//! Linux/macOS side of nw-netprobe. Mirrors `win.rs`: every function is total
//! (failures become `None`/`Err`/`false`, never a panic).
//!
//! ICMP: unprivileged `SOCK_DGRAM`/`IPPROTO_ICMP` socket. Linux needs
//! `net.ipv4.ping_group_range` to include the gid; when the socket cannot be
//! opened we fall back to `ping -c 1 -W <secs>` and parse its output.

use std::io::Read;
use std::net::Ipv4Addr;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

use crate::{GATEWAY_PAYLOAD, PING_PAYLOAD};

const PING_FALLBACK_SLACK: Duration = Duration::from_millis(1500);

/// Default route via netdev: (next hop, interface index). `dest` is unused:
/// netdev resolves the system default route.
pub(crate) fn best_route(_dest: Ipv4Addr) -> (Option<String>, Option<u32>) {
    let Ok(iface) = netdev::get_default_interface() else {
        return (None, None);
    };
    let gw = iface
        .gateway
        .as_ref()
        .and_then(|g| g.ipv4.iter().find(|ip| !ip.is_unspecified()))
        .map(|ip| ip.to_string());
    (gw, Some(iface.index))
}

/// Interface index -> friendly name (falls back to the OS name).
pub(crate) fn adapter_alias(if_index: u32) -> Option<String> {
    netdev::get_interfaces()
        .into_iter()
        .find(|i| i.index == if_index)
        .and_then(|i| i.friendly_name.filter(|s| !s.is_empty()).or(Some(i.name)))
        .filter(|s| !s.is_empty())
}

/// No `route print` on unix; netdev already covers the gateway.
pub(crate) fn route_print() -> Option<String> {
    None
}

/// One entry per operational adapter: its first DNS server if IPv4.
pub(crate) fn first_dns_per_up_adapter() -> Vec<Option<Ipv4Addr>> {
    netdev::get_interfaces()
        .into_iter()
        .filter(|i| i.is_up() && !i.is_loopback())
        .map(|i| {
            i.dns_servers.iter().find_map(|ip| match ip {
                std::net::IpAddr::V4(v4) => Some(*v4),
                std::net::IpAddr::V6(_) => None,
            })
        })
        .collect()
}

/// RFC 792 checksum.
pub(crate) fn checksum(data: &[u8]) -> u16 {
    let mut sum: u32 = 0;
    for c in data.chunks(2) {
        let w = if c.len() == 2 {
            u16::from_be_bytes([c[0], c[1]])
        } else {
            u16::from_be_bytes([c[0], 0])
        };
        sum += u32::from(w);
    }
    while sum >> 16 != 0 {
        sum = (sum & 0xffff) + (sum >> 16);
    }
    !(sum as u16)
}

/// Echo request packet (type 8, code 0).
pub(crate) fn build_echo(id: u16, seq: u16, payload: &[u8]) -> Vec<u8> {
    let mut p = vec![8, 0, 0, 0];
    p.extend_from_slice(&id.to_be_bytes());
    p.extend_from_slice(&seq.to_be_bytes());
    p.extend_from_slice(payload);
    let c = checksum(&p).to_be_bytes();
    p[2] = c[0];
    p[3] = c[1];
    p
}

/// Is `buf` an echo reply (type 0) for `seq`? macOS includes the IP header,
/// Linux does not; strip it when the first nibble is 4.
pub(crate) fn is_echo_reply(buf: &[u8], seq: u16) -> bool {
    let icmp = match buf.first() {
        Some(b) if b >> 4 == 4 => {
            let ihl = usize::from(b & 0x0f) * 4;
            match buf.get(ihl..) {
                Some(s) => s,
                None => return false,
            }
        }
        _ => buf,
    };
    icmp.len() >= 8 && icmp[0] == 0 && u16::from_be_bytes([icmp[6], icmp[7]]) == seq
}

/// Datagram send must be all-or-nothing: a short count is a failure (B13 #27).
fn sent_complete(sent: isize, len: usize) -> bool {
    usize::try_from(sent).is_ok_and(|n| n == len)
}

fn poll_interrupted() -> bool {
    std::io::Error::last_os_error().kind() == std::io::ErrorKind::Interrupted
}

#[cfg(test)]
mod eintr_tests {
    use super::*;

    #[test]
    fn short_or_failed_send_rejected() {
        // red before: only  was rejected, a short send passed.
        assert!(sent_complete(16, 16));
        assert!(!sent_complete(8, 16));
        assert!(!sent_complete(-1, 16));
    }

    #[test]
    fn eintr_detected() {
        // SAFETY: errno location is thread-local; setting it is sound.
        #[cfg(target_os = "linux")]
        unsafe {
            *libc::__errno_location() = libc::EINTR;
        }
        #[cfg(target_os = "linux")]
        assert!(poll_interrupted());
    }
}

struct DgramIcmp(libc::c_int);

impl DgramIcmp {
    fn open() -> Option<Self> {
        // SAFETY: plain socket(2) call, no pointers.
        let fd = unsafe { libc::socket(libc::AF_INET, libc::SOCK_DGRAM, libc::IPPROTO_ICMP) };
        (fd >= 0).then_some(Self(fd))
    }

    fn echo(&self, dest: Ipv4Addr, seq: u16, payload: &[u8], timeout_ms: u32) -> Option<u32> {
        let pkt = build_echo(0x4e57, seq, payload);
        // SAFETY: zeroed sockaddr_in is a valid initial value; fields set below.
        let mut sa: libc::sockaddr_in = unsafe { std::mem::zeroed() };
        sa.sin_family = libc::AF_INET as libc::sa_family_t;
        sa.sin_addr = libc::in_addr {
            s_addr: u32::from_ne_bytes(dest.octets()),
        };
        let start = Instant::now();
        // SAFETY: `pkt` is valid for its length; `sa` is a valid sockaddr_in
        // and its size is passed.
        let sent = unsafe {
            libc::sendto(
                self.0,
                pkt.as_ptr().cast(),
                pkt.len(),
                0,
                (&raw const sa).cast(),
                std::mem::size_of::<libc::sockaddr_in>() as libc::socklen_t,
            )
        };
        if !sent_complete(sent, pkt.len()) {
            return None;
        }
        let deadline = start + Duration::from_millis(u64::from(timeout_ms));
        let mut buf = [0u8; 512];
        loop {
            let left = deadline.checked_duration_since(Instant::now())?;
            let mut pfd = libc::pollfd {
                fd: self.0,
                events: libc::POLLIN,
                revents: 0,
            };
            let ms = left.as_millis().min(i32::MAX as u128) as libc::c_int;
            // SAFETY: one valid pollfd, nfds = 1.
            let rc = unsafe { libc::poll(&mut pfd, 1, ms.max(1)) };
            if rc < 0 && poll_interrupted() {
                continue; // EINTR: retry with the recomputed remaining time
            }
            if rc <= 0 {
                return None;
            }
            // SAFETY: `buf` is writable for its full length.
            let n = unsafe { libc::recv(self.0, buf.as_mut_ptr().cast(), buf.len(), 0) };
            if n < 0 {
                return None;
            }
            if is_echo_reply(&buf[..n as usize], seq) {
                return Some((start.elapsed().as_millis() as u32).max(1));
            }
        }
    }
}

impl Drop for DgramIcmp {
    fn drop(&mut self) {
        // SAFETY: fd came from socket() and is closed exactly once.
        unsafe { libc::close(self.0) };
    }
}

/// `ping -c 1` args: Linux `-W` is seconds, macOS `-W` is milliseconds.
pub(crate) fn ping_args(dest: Ipv4Addr, timeout_ms: u32) -> Vec<String> {
    let w = if cfg!(target_os = "macos") {
        timeout_ms.max(1).to_string()
    } else {
        timeout_ms.div_ceil(1000).max(1).to_string()
    };
    vec!["-c".into(), "1".into(), "-W".into(), w, dest.to_string()]
}

/// Parse `time=12.3 ms` -> whole ms, minimum 1.
pub(crate) fn parse_ping_time(out: &str) -> Option<u32> {
    let i = out.find("time=")? + 5;
    let num: String = out[i..]
        .chars()
        .take_while(|c| c.is_ascii_digit() || *c == '.')
        .collect();
    let v: f64 = num.parse().ok()?;
    Some((v.round() as u32).max(1))
}

fn ping_cmd(dest: Ipv4Addr, timeout_ms: u32) -> Option<u32> {
    let mut child = Command::new("ping")
        .args(ping_args(dest, timeout_ms))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .ok()?;
    let mut stdout = child.stdout.take()?;
    let (tx, rx) = crossbeam_channel::bounded(1);
    std::thread::spawn(move || {
        let mut s = String::new();
        let _ = stdout.read_to_string(&mut s);
        let _ = tx.send(s);
    });
    let wait = Duration::from_millis(u64::from(timeout_ms)) + PING_FALLBACK_SLACK;
    let out = rx.recv_timeout(wait).ok();
    if out.is_none() {
        let _ = child.kill();
    }
    let _ = child.wait();
    parse_ping_time(&out?)
}

fn one_echo(
    sock: Option<&DgramIcmp>,
    dest: Ipv4Addr,
    seq: u16,
    payload: &[u8],
    t: u32,
) -> Option<u32> {
    match sock {
        Some(s) => s.echo(dest, seq, payload, t),
        None => ping_cmd(dest, t),
    }
}

/// netfast.py:313 `_icmp_probe`.
pub(crate) fn icmp_probe(dest: Ipv4Addr, timeout_ms: u32) -> (bool, String) {
    let sock = DgramIcmp::open();
    match one_echo(sock.as_ref(), dest, 1, GATEWAY_PAYLOAD, timeout_ms) {
        Some(ms) => (true, format!("rtt {ms} ms")),
        None => (false, "no reply".into()),
    }
}

/// `count` echoes; never Err (the `ping` fallback covers a missing socket).
pub(crate) fn echo_series(
    dest: Ipv4Addr,
    count: u32,
    timeout_ms: u32,
) -> Result<Vec<Option<u32>>, String> {
    let sock = DgramIcmp::open();
    Ok((0..count.max(1))
        .map(|i| {
            one_echo(
                sock.as_ref(),
                dest,
                (i + 1) as u16,
                PING_PAYLOAD,
                timeout_ms,
            )
        })
        .collect())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn checksum_verifies_to_zero() {
        let p = build_echo(1, 2, b"abcd");
        assert_eq!(checksum(&p), 0);
    }

    #[test]
    fn reply_detection() {
        let mut r = vec![0, 0, 0, 0, 0, 1, 0, 7];
        assert!(is_echo_reply(&r, 7));
        assert!(!is_echo_reply(&r, 8));
        let mut with_ip = vec![0x45];
        with_ip.extend([0u8; 19]);
        with_ip.append(&mut r);
        assert!(is_echo_reply(&with_ip, 7));
        assert!(!is_echo_reply(&[], 7));
    }

    #[test]
    fn parses_linux_and_mac_ping() {
        let l = "64 bytes from 1.1.1.1: icmp_seq=1 ttl=57 time=12.3 ms\n";
        assert_eq!(parse_ping_time(l), Some(12));
        let m = "64 bytes from 1.1.1.1: icmp_seq=0 ttl=57 time=0.412 ms";
        assert_eq!(parse_ping_time(m), Some(1));
        assert_eq!(parse_ping_time("100% packet loss"), None);
    }

    #[test]
    fn ping_args_units() {
        let a = ping_args(Ipv4Addr::LOCALHOST, 1500);
        assert_eq!(&a[..3], ["-c", "1", "-W"]);
        let w = if cfg!(target_os = "macos") {
            "1500"
        } else {
            "2"
        };
        assert_eq!(a[3], w);
    }
}
