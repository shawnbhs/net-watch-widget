//! A-record queries over UDP (RFC 1035). Every byte of a reply is untrusted.

use std::io;
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, UdpSocket};
use std::time::{Duration, Instant};

use crate::{Answer, ProbeError};

const HEADER: usize = 12;
const MAX_NAME: usize = 253;
/// `QTYPE=A, QCLASS=IN`.
const A_IN: [u8; 4] = [0, 1, 0, 1];

type Reply = (u8, Vec<Ipv4Addr>);

fn io_error(e: io::Error) -> ProbeError {
    ProbeError::Io(e.kind().to_string())
}

fn encode_query(id: u16, host: &str) -> Result<Vec<u8>, ProbeError> {
    let invalid = || ProbeError::Io("invalid host name".into());
    if host.len() > MAX_NAME {
        return Err(invalid());
    }
    let mut packet = Vec::with_capacity(HEADER + host.len() + 6);
    packet.extend(id.to_be_bytes());
    // Recursion desired, one question.
    packet.extend([1, 0, 0, 1, 0, 0, 0, 0, 0, 0]);
    for label in host.split('.') {
        if !(1..=63).contains(&label.len()) {
            return Err(invalid());
        }
        packet.push(label.len() as u8);
        packet.extend(label.bytes());
    }
    packet.push(0);
    packet.extend(A_IN);
    Ok(packet)
}

fn word(p: &[u8], at: usize) -> Option<u16> {
    let bytes = p.get(at..at.checked_add(2)?)?;
    Some(u16::from_be_bytes([bytes[0], bytes[1]]))
}

/// Dotted name at `start` and the offset just past it. A compression pointer must
/// jump strictly before the run of labels it ends, so no chain of them can loop.
fn read_name(p: &[u8], start: usize) -> Option<(Vec<u8>, usize)> {
    let mut name = Vec::new();
    let (mut at, mut run_start, mut end) = (start, start, None);
    loop {
        let len = usize::from(*p.get(at)?);
        match len & 0xC0 {
            0xC0 => {
                let target = usize::from(word(p, at)? & 0x3FFF);
                if target >= run_start {
                    return None;
                }
                end.get_or_insert(at + 2);
                (at, run_start) = (target, target);
            }
            0 if len == 0 => return Some((name, end.unwrap_or(at + 1))),
            0 => {
                if !name.is_empty() {
                    name.push(b'.');
                }
                name.extend(p.get(at + 1..at + 1 + len)?);
                if name.len() > MAX_NAME {
                    return None;
                }
                at += 1 + len;
            }
            _ => return None,
        }
    }
}

/// Offset of the answer section, if `p` is a response to our question.
fn answers_offset(p: &[u8], id: u16, host: &str) -> Option<usize> {
    let is_response = p.get(2)? & 0x80 != 0;
    if word(p, 0)? != id || !is_response || word(p, 4)? != 1 {
        return None;
    }
    let (name, end) = read_name(p, HEADER)?;
    let ours = name.eq_ignore_ascii_case(host.as_bytes()) && p.get(end..end + 4)? == A_IN;
    ours.then_some(end + 4)
}

fn read_addresses(p: &[u8], mut at: usize, count: u16) -> Option<Vec<Ipv4Addr>> {
    let mut ips = Vec::new();
    for _ in 0..count {
        let (_, fixed) = read_name(p, at)?;
        let length = usize::from(word(p, fixed + 8)?);
        let data = p.get(fixed + 10..fixed + 10 + length)?;
        if p.get(fixed..fixed + 4)? == A_IN {
            ips.push(Ipv4Addr::from(<[u8; 4]>::try_from(data).ok()?));
        }
        at = fixed + 10 + length;
    }
    Some(ips)
}

/// `Ok(None)`: not the reply to this query, keep waiting.
pub(crate) fn parse_reply(p: &[u8], id: u16, host: &str) -> Result<Option<Reply>, ProbeError> {
    let Some(at) = answers_offset(p, id, host) else {
        return Ok(None);
    };
    let ips = word(p, 6)
        .and_then(|count| read_addresses(p, at, count))
        .ok_or(ProbeError::Malformed)?;
    Ok(Some((p[3] & 0x0F, ips)))
}

/// A socket on a random source port; the OS picks one if every guess is taken.
fn bind_random(server: IpAddr) -> Result<UdpSocket, ProbeError> {
    let any: IpAddr = match server {
        IpAddr::V4(_) => Ipv4Addr::UNSPECIFIED.into(),
        IpAddr::V6(_) => Ipv6Addr::UNSPECIFIED.into(),
    };
    (0..8)
        .find_map(|_| UdpSocket::bind((any, fastrand::u16(49152..))).ok())
        .map_or_else(|| UdpSocket::bind((any, 0)).map_err(io_error), Ok)
}

pub(crate) fn query_at(
    server: SocketAddr,
    host: &str,
    timeout: Duration,
) -> Result<Answer, ProbeError> {
    let id = fastrand::u16(..);
    let query = encode_query(id, host)?;
    let socket = bind_random(server.ip())?;
    let started = Instant::now();
    socket.send_to(&query, server).map_err(io_error)?;
    let mut buf = [0; 1500];
    loop {
        let left = timeout
            .checked_sub(started.elapsed())
            .filter(|left| !left.is_zero())
            .ok_or(ProbeError::Timeout)?;
        socket.set_read_timeout(Some(left)).map_err(io_error)?;
        let (length, from) = match socket.recv_from(&mut buf) {
            Ok(received) => received,
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                ) =>
            {
                return Err(ProbeError::Timeout);
            }
            Err(e) => return Err(io_error(e)),
        };
        if (from.ip(), from.port()) != (server.ip(), server.port()) {
            continue;
        }
        if let Some((rcode, ips)) = parse_reply(&buf[..length], id, host)? {
            let ms = u32::try_from(started.elapsed().as_millis()).unwrap_or(u32::MAX);
            return Ok(Answer { ips, rcode, ms });
        }
    }
}
