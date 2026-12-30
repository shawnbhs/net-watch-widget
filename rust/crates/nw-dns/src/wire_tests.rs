use std::net::{IpAddr, Ipv4Addr, SocketAddr, UdpSocket};
use std::thread;
use std::time::Duration;

use crate::wire::{parse_reply, query_at};
use crate::{Kind, ProbeError, parse_servers, presets, valid_domain};

const HOST: &str = "example.com";
const WAIT: Duration = Duration::from_millis(400);

/// Header + question for `name`, with `answers` records appended raw.
fn reply(id: u16, flags: u16, name: &str, answers: &[&[u8]]) -> Vec<u8> {
    let mut p = Vec::new();
    for word in [id, flags, 1, answers.len() as u16, 0, 0] {
        p.extend(word.to_be_bytes());
    }
    for label in name.split('.') {
        p.push(label.len() as u8);
        p.extend(label.bytes());
    }
    p.extend([0, 0, 1, 0, 1]);
    answers.iter().for_each(|a| p.extend(*a));
    p
}

/// A record owned by a pointer to the question name (offset 12).
const A: &[u8] = &[0xC0, 12, 0, 1, 0, 1, 0, 0, 0, 60, 0, 4, 93, 184, 216, 34];
const CNAME: &[u8] = &[0xC0, 12, 0, 5, 0, 1, 0, 0, 0, 60, 0, 2, 0xC0, 12];
const OK: u16 = 0x8180;

#[test]
fn presets_match_the_contract() {
    let all = presets();
    let ids: Vec<&str> = all.iter().map(|r| r.id.as_str()).collect();
    assert_eq!(
        ids,
        [
            "shecan",
            "electro",
            "begzar",
            "radar",
            "403",
            "cloudflare",
            "google",
            "quad9",
            "adguard",
            "opendns",
            "controld",
        ]
    );
    let servers: Vec<String> = all
        .iter()
        .flat_map(|r| r.servers.iter().map(IpAddr::to_string))
        .collect();
    assert_eq!(
        servers,
        [
            "178.22.122.100",
            "185.51.200.2",
            "78.157.42.100",
            "78.157.42.101",
            "185.55.226.26",
            "185.55.224.24",
            "10.202.10.10",
            "10.202.10.11",
            "10.202.10.202",
            "10.202.10.102",
            "1.1.1.1",
            "1.0.0.1",
            "8.8.8.8",
            "8.8.4.4",
            "9.9.9.9",
            "149.112.112.112",
            "94.140.14.14",
            "94.140.15.15",
            "208.67.222.222",
            "208.67.220.220",
            "76.76.2.0",
            "76.76.10.0",
        ]
    );
    let doh: Vec<Option<&str>> = all.iter().map(|r| r.doh.as_deref()).collect();
    assert_eq!(
        doh,
        [
            Some("https://free.shecan.ir/dns-query"),
            None,
            None,
            None,
            None,
            Some("https://cloudflare-dns.com/dns-query"),
            Some("https://dns.google/dns-query"),
            Some("https://dns.quad9.net/dns-query"),
            Some("https://dns.adguard-dns.com/dns-query"),
            Some("https://doh.opendns.com/dns-query"),
            Some("https://freedns.controld.com/p0"),
        ]
    );
    assert!(
        all[..5]
            .iter()
            .all(|r| r.kind == Kind::Unblock && !r.custom)
    );
    assert!(all[5..].iter().all(|r| r.kind == Kind::Public && !r.custom));
}

#[test]
fn valid_domain_normalizes_hosts() {
    assert_eq!(
        valid_domain(" WWW.Example.COM. ").as_deref(),
        Some("www.example.com")
    );
    assert_eq!(valid_domain("xn--mgb.ir").as_deref(), Some("xn--mgb.ir"));
}

#[test]
fn valid_domain_rejects_anything_but_a_bare_host() {
    let long_label = format!("{}.com", "a".repeat(64));
    let long_name = format!("{}com", "abcdefg.".repeat(32));
    for bad in [
        "",
        ".",
        "localhost",
        "https://a.com",
        "a.com/x",
        "a.com:443",
        "user@a.com",
        "a b.com",
        "a..com",
        "-a.com",
        "a-.com",
        "a_b.com",
        "1.2.3.4",
        "a.com;rm",
        "a.com\"",
        "a.com'",
        "$(x).com",
        "a.com\nb.com",
        "مثال.ir",
        "\u{212A}.com",
        &long_label,
        &long_name,
    ] {
        assert_eq!(valid_domain(bad), None, "{bad:?}");
    }
}

#[test]
fn parse_servers_takes_one_or_two_addresses() {
    let two: Vec<IpAddr> = vec![
        "1.1.1.1".parse().unwrap(),
        "2606:4700::1111".parse().unwrap(),
    ];
    assert_eq!(parse_servers("1.1.1.1, 2606:4700::1111"), Ok(two.clone()));
    assert_eq!(parse_servers("  1.1.1.1 2606:4700::1111 "), Ok(two));
    assert_eq!(parse_servers("8.8.8.8").map(|v| v.len()), Ok(1));
}

#[test]
fn parse_servers_rejects_bad_input() {
    for bad in [
        "",
        " , ",
        "1.1.1.1 8.8.8.8 9.9.9.9",
        "dns.google",
        "1.1.1.1;x",
        "1.1.1.256",
        "0.0.0.0",
        "::",
        "224.0.0.1",
        "255.255.255.255",
    ] {
        assert!(parse_servers(bad).is_err(), "{bad:?}");
    }
}

#[test]
fn reply_parsing_reads_a_records_past_a_cname() {
    let p = reply(7, OK, "Example.COM", &[CNAME, A]);
    let (rcode, ips) = parse_reply(&p, 7, HOST).unwrap().unwrap();
    assert_eq!((rcode, ips), (0, vec![Ipv4Addr::new(93, 184, 216, 34)]));
}

#[test]
fn reply_parsing_reports_rcode() {
    let p = reply(7, 0x8183, HOST, &[]);
    assert_eq!(parse_reply(&p, 7, HOST), Ok(Some((3, vec![]))));
}

#[test]
fn packets_that_are_not_our_reply_are_ignored() {
    for p in [
        reply(8, OK, HOST, &[A]),
        reply(7, 0x0100, HOST, &[A]),
        reply(7, OK, "other.com", &[A]),
        vec![0, 7],
        vec![],
    ] {
        assert_eq!(parse_reply(&p, 7, HOST), Ok(None), "{p:?}");
    }
}

#[test]
fn hostile_replies_are_malformed() {
    let question_end = reply(7, OK, HOST, &[]).len() as u8;
    // Owner name that points at itself, and two pointers forming a loop.
    let self_loop = [0xC0, question_end, 0, 1, 0, 1, 0, 0, 0, 0, 0, 0];
    let pair_loop = [0xC0, question_end + 2, 0xC0, question_end, 0, 1, 0, 1, 0, 0];
    let long_rdata = [0xC0, 12, 0, 1, 0, 1, 0, 0, 0, 0, 0xFF, 0xFF, 1];
    let reserved_label = [0x80, 0, 0, 1];
    for bad in [
        &self_loop[..],
        &pair_loop,
        &long_rdata,
        &reserved_label,
        &A[..7],
    ] {
        let p = reply(7, OK, HOST, &[bad]);
        assert_eq!(
            parse_reply(&p, 7, HOST),
            Err(ProbeError::Malformed),
            "{bad:?}"
        );
    }
}

#[test]
fn no_truncation_or_byte_flip_panics() {
    let good = reply(7, OK, HOST, &[CNAME, A]);
    for end in 0..good.len() {
        let _ = parse_reply(&good[..end], 7, HOST);
    }
    for at in 0..good.len() {
        for value in [0, 1, 0x3F, 0x40, 0x80, 0xC0, 0xFF] {
            let mut p = good.clone();
            p[at] = value;
            let _ = parse_reply(&p, 7, HOST);
        }
    }
}

/// Loopback resolver: hands the query id to `respond`, sends each returned packet.
/// `true` in a pair means "send from a different socket".
fn fake_server(respond: impl Fn(u16) -> Vec<(bool, Vec<u8>)> + Send + 'static) -> SocketAddr {
    let server = UdpSocket::bind("127.0.0.1:0").unwrap();
    let addr = server.local_addr().unwrap();
    thread::spawn(move || {
        let other = UdpSocket::bind("127.0.0.1:0").unwrap();
        let mut buf = [0; 512];
        let Ok((n, from)) = server.recv_from(&mut buf) else {
            return;
        };
        assert!(n > 12);
        for (spoofed, packet) in respond(u16::from_be_bytes([buf[0], buf[1]])) {
            let via = if spoofed { &other } else { &server };
            via.send_to(&packet, from).unwrap();
        }
    });
    addr
}

#[test]
fn query_returns_the_answer() {
    let addr = fake_server(|id| vec![(false, reply(id, OK, HOST, &[A]))]);
    let answer = query_at(addr, HOST, WAIT).unwrap();
    assert_eq!(answer.ips, [Ipv4Addr::new(93, 184, 216, 34)]);
    assert_eq!(answer.rcode, 0);
}

#[test]
fn query_skips_spoofed_source_and_wrong_id() {
    let addr = fake_server(|id| {
        vec![
            (true, reply(id, 0x8183, HOST, &[])),
            (false, reply(id.wrapping_add(1), 0x8183, HOST, &[])),
            (false, reply(id, OK, HOST, &[A])),
        ]
    });
    assert_eq!(query_at(addr, HOST, WAIT).unwrap().rcode, 0);
}

#[test]
fn query_times_out_when_only_junk_arrives() {
    let addr = fake_server(|_| vec![(false, vec![0xFF; 40])]);
    assert_eq!(query_at(addr, HOST, WAIT), Err(ProbeError::Timeout));
}

#[test]
fn query_rejects_an_unencodable_host() {
    let addr: SocketAddr = "127.0.0.1:9".parse().unwrap();
    let result = query_at(addr, &"a".repeat(64), WAIT);
    assert!(matches!(result, Err(ProbeError::Io(_))), "{result:?}");
}
