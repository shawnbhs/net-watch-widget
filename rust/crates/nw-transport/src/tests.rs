//! Offline tests: port of the aitransport rows of tests/ai_transport_regression.py
//! (F7-tests.md:412-432) plus URL-guard, evidence-validity, HTTP-framing and
//! no-secret-in-error tables. No DNS, no sockets: `FakeDialer` drives `run`.

use super::*;
use std::sync::Mutex;

const NOW: f64 = 1_000_000.0;

struct FixedClock(f64);
impl Clock for FixedClock {
    fn now(&self) -> f64 {
        self.0
    }
}

/// Mutable evidence so a dial hook can flip it between connect and send.
struct Geo(Mutex<Option<Evidence>>);
impl GeoEvidenceProvider for Geo {
    fn evidence(&self) -> Option<Evidence> {
        self.0.lock().unwrap().clone()
    }
}

struct PanicGeo;
impl GeoEvidenceProvider for PanicGeo {
    fn evidence(&self) -> Option<Evidence> {
        panic!("provider exploded") // Python: lambda: 1/0
    }
}

fn verdict() -> Evidence {
    Evidence {
        r#gen: 1,
        ok: true,
        blocked: false,
        iran: false,
        cc: "DE".into(),
        ip: "203.0.113.5".into(),
        current_ip: "203.0.113.5".into(),
        ts: NOW,
    }
}

fn geo(ev: Option<Evidence>) -> Geo {
    Geo(Mutex::new(ev))
}

struct FakeStream {
    input: io::Cursor<Vec<u8>>,
    sent: Arc<Mutex<Vec<u8>>>,
    ragged: bool,
}
impl Read for FakeStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        let n = self.input.read(buf)?;
        if n == 0 && self.ragged {
            return Err(io::Error::from(io::ErrorKind::UnexpectedEof));
        }
        Ok(n)
    }
}
impl Write for FakeStream {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.sent.lock().unwrap().extend_from_slice(buf);
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

type Hook = Box<dyn Fn() + Send + Sync>;

struct FakeDialer {
    reply: Vec<u8>,
    dials: Mutex<Vec<&'static str>>,
    sent: Arc<Mutex<Vec<u8>>>,
    on_dial: Option<Hook>,
    fail: Option<&'static str>,
    ragged: bool,
}

impl FakeDialer {
    fn new(reply: &[u8]) -> Self {
        Self {
            reply: reply.to_vec(),
            dials: Mutex::new(Vec::new()),
            sent: Arc::default(),
            on_dial: None,
            fail: None,
            ragged: false,
        }
    }
    fn ok() -> Self {
        Self::new(b"HTTP/1.1 200 OK\r\nRetry-After: 30\r\nContent-Length: 11\r\n\r\n{\"ok\":true}")
    }
    fn dial_count(&self) -> usize {
        self.dials.lock().unwrap().len()
    }
    fn sent(&self) -> String {
        String::from_utf8_lossy(&self.sent.lock().unwrap()).into_owned()
    }
}

impl Dialer for FakeDialer {
    fn dial(&self, host: &'static str, _t: Duration) -> Result<Box<dyn Stream>, &'static str> {
        self.dials.lock().unwrap().push(host);
        if let Some(hook) = &self.on_dial {
            hook();
        }
        if let Some(e) = self.fail {
            return Err(e);
        }
        Ok(Box::new(FakeStream {
            input: io::Cursor::new(self.reply.clone()),
            sent: self.sent.clone(),
            ragged: self.ragged,
        }))
    }
}

const USAGE: &str = "https://chatgpt.com/backend-api/wham/usage";

fn send(d: &FakeDialer, g: &dyn GeoEvidenceProvider, url: &str, body: Option<&[u8]>) -> Response {
    let method = if body.is_some() { "POST" } else { "GET" };
    send_full(d, g, method, url, &[], body)
}

fn send_full(
    d: &FakeDialer,
    g: &dyn GeoEvidenceProvider,
    method: &str,
    url: &str,
    headers: &[(String, String)],
    body: Option<&[u8]>,
) -> Response {
    let call = Call {
        method,
        url,
        headers,
        body,
        timeout_s: 1.0,
    };
    request_with(d, &call, g, &FixedClock(NOW))
}

fn h(k: &str, v: &str) -> (String, String) {
    (k.to_string(), v.to_string())
}

// ---------------------------------------------------------------- regression rows

/// ai_transport_regression.py:42 test_denials_never_construct_connection
#[test]
fn denials_never_construct_connection() {
    let cases: Vec<Option<Evidence>> = vec![
        None,
        Some(Evidence {
            cc: "IR".into(),
            ..verdict()
        }),
        Some(Evidence {
            ok: false,
            ..verdict()
        }),
        Some(Evidence {
            cc: "?".into(),
            ..verdict()
        }),
        Some(Evidence {
            iran: true,
            ..verdict()
        }),
        Some(Evidence {
            ts: f64::NAN,
            ..verdict()
        }),
        Some(Evidence {
            ts: NOW + 10.0,
            ..verdict()
        }),
        Some(Evidence {
            ts: NOW - 91.0,
            ..verdict()
        }),
        Some(Evidence {
            current_ip: "198.51.100.7".into(),
            ..verdict()
        }),
        Some(Evidence {
            ip: "2001:db8::1".into(),
            current_ip: "2001:db8::1".into(),
            ..verdict()
        }),
        Some(Evidence {
            blocked: true,
            ..verdict()
        }),
    ];
    for ev in cases {
        let d = FakeDialer::ok();
        let r = send(&d, &geo(ev.clone()), USAGE, None);
        assert_eq!(r, Response::denied(), "{ev:?}");
        assert!(r.is_denied());
        assert_eq!(d.dial_count(), 0, "{ev:?}");
    }
}

/// ai_transport_regression.py:52 test_host_and_scheme_denied
#[test]
fn host_and_scheme_denied() {
    for url in [
        "http://chatgpt.com/x",
        "https://evil.example/x",
        "https://chatgpt.com.evil.example/x",
        "https://user@chatgpt.com/x",
        "https://chatgpt.com:444/x",
    ] {
        let d = FakeDialer::ok();
        assert_eq!(
            send(&d, &geo(Some(verdict())), url, None).status,
            0,
            "{url}"
        );
        assert_eq!(d.dial_count(), 0, "{url}");
    }
}

/// ai_transport_regression.py:66 test_ok_one_request_proxy_ignored
/// (proxy: the dialer never reads the environment; the real one has no proxy code).
#[test]
fn ok_one_request() {
    let d = FakeDialer::ok();
    let r = send(&d, &geo(Some(verdict())), USAGE, None);
    assert_eq!(r.status, 200);
    assert_eq!(r.json, Some(serde_json::json!({"ok": true})));
    assert_eq!(r.raw, "{\"ok\":true}");
    assert_eq!(r.header("Retry-After"), Some("30"));
    assert_eq!(r.headers[0], h("retry-after", "30"));
    assert_eq!(d.dial_count(), 1);
    let sent = d.sent();
    assert!(
        sent.starts_with("GET /backend-api/wham/usage HTTP/1.1\r\n"),
        "{sent}"
    );
    assert_eq!(sent.matches("HTTP/1.1").count(), 1, "exactly one request");
    assert!(
        sent.ends_with("Host: chatgpt.com\r\nConnection: close\r\n\r\n"),
        "{sent}"
    );
}

/// ai_transport_regression.py:76 test_new_billing_hosts_use_guarded_transport
#[test]
fn new_billing_hosts_use_guarded_transport() {
    for host in ["api.z.ai", "open.bigmodel.cn", "backboard.railway.com"] {
        let d = FakeDialer::ok();
        let r = send(
            &d,
            &geo(Some(verdict())),
            &format!("https://{host}/fixture"),
            None,
        );
        assert_eq!(r.status, 200, "{host}");
        assert_eq!(*d.dials.lock().unwrap(), vec![host]);
    }
}

/// ai_transport_regression.py:84 test_flip_after_connect_sends_no_body
#[test]
fn flip_after_connect_sends_no_body() {
    let g = Arc::new(geo(Some(verdict())));
    let mut d = FakeDialer::ok();
    let g2 = g.clone();
    d.on_dial = Some(Box::new(move || {
        *g2.0.lock().unwrap() = Some(Evidence {
            cc: "IR".into(),
            ..verdict()
        });
    }));
    assert_eq!(
        send(&d, g.as_ref(), USAGE, Some(b"fixture")).raw,
        GEO_BLOCKED
    );
    assert_eq!(d.dial_count(), 1);
    assert!(d.sent().is_empty(), "nothing may be written after a flip");
}

/// ai_transport_regression.py:92 test_generation_change_after_connect_denies_valid_new_route
#[test]
fn generation_change_after_connect_denied() {
    let g = Arc::new(geo(Some(verdict())));
    let mut d = FakeDialer::ok();
    let g2 = g.clone();
    d.on_dial = Some(Box::new(move || {
        *g2.0.lock().unwrap() = Some(Evidence {
            r#gen: 2,
            ..verdict()
        }); // still valid, new route
    }));
    assert_eq!(
        send(&d, g.as_ref(), USAGE, Some(b"fixture")).raw,
        GEO_BLOCKED
    );
    assert!(d.sent().is_empty());
}

/// ai_transport_regression.py:101 test_observation_older_than_network_cycle_denied
#[test]
fn observation_older_than_network_cycle_denied() {
    let d = FakeDialer::ok();
    assert!(
        send(
            &d,
            &geo(Some(Evidence {
                ts: NOW - 11.0,
                ..verdict()
            })),
            USAGE,
            None
        )
        .is_denied()
    );
    assert_eq!(d.dial_count(), 0);
}

/// ai_transport_regression.py:107 test_redirect_not_followed
#[test]
fn redirect_not_followed() {
    let d = FakeDialer::new(
        b"HTTP/1.1 302 Found\r\nLocation: https://evil.example/\r\nContent-Length: 0\r\n\r\n",
    );
    let r = send(&d, &geo(Some(verdict())), USAGE, None);
    assert_eq!(r.status, 302);
    assert_eq!(r.header("location"), Some("https://evil.example/"));
    assert_eq!(d.dial_count(), 1);
}

/// ai_transport_regression.py:115 test_ipv4_only_resolution: first A record
/// only, other record types skipped, no IPv4 or an error status -> nothing.
#[test]
fn ipv4_only_resolution() {
    let answer = |status: u16, rows: serde_json::Value| Response {
        status,
        json: Some(serde_json::json!({ "Answer": rows })),
        raw: String::new(),
        headers: Vec::new(),
    };
    let rows = serde_json::json!([
        {"type": 5, "data": "edge.example."},
        {"type": 28, "data": "2001:db8::1"},
        {"type": 1, "data": "203.0.113.9"},
        {"type": 1, "data": "203.0.113.10"}
    ]);
    let first = "203.0.113.9".parse().unwrap();
    assert_eq!(first_a(&answer(200, rows.clone())), Some(first));
    assert_eq!(first_a(&answer(500, rows)), None);
    assert_eq!(first_a(&answer(200, serde_json::json!([]))), None);
    assert_eq!(first_a(&Response::denied()), None);
}

/// The connection itself must leave from the verified country.
#[test]
fn route_is_proven_on_the_connection() {
    let route = |reply: &str, cc: &str| {
        let sent = Arc::new(Mutex::new(Vec::new()));
        let mut s = FakeStream {
            input: io::Cursor::new(reply.as_bytes().to_vec()),
            sent: sent.clone(),
            ragged: false,
        };
        let r = check_route(&mut s, "chatgpt.com", cc);
        let sent = String::from_utf8(sent.lock().unwrap().clone()).unwrap();
        assert!(sent.starts_with("GET /cdn-cgi/trace HTTP/1.1\r\nHost: chatgpt.com\r\n"));
        assert!(!sent.to_lowercase().contains("authorization"));
        r
    };
    let reply = |status: &str, body: &str| {
        format!(
            "HTTP/1.1 {status}\r\nContent-Length: {}\r\n\r\n{body}",
            body.len()
        )
    };
    let blocked = Err(GEO_BLOCKED);
    assert_eq!(route(&reply("200 OK", "fl=1\nloc=DE\n"), "DE"), Ok(()));
    assert_eq!(route(&reply("200 OK", "fl=1\nloc=IR\n"), "DE"), blocked);
    assert_eq!(route(&reply("200 OK", "fl=1\nloc=IR\n"), "IR"), blocked);
    assert_eq!(route(&reply("200 OK", "fl=1\nloc=NL\n"), "DE"), blocked);
    assert_eq!(route(&reply("200 OK", "fl=1\n"), "DE"), blocked);
    assert_eq!(route(&reply("403 Forbidden", "loc=DE\n"), "DE"), blocked);
    assert!(route("", "DE").is_err());
    let extra = reply("200 OK", "loc=DE\n") + "HTTP/1.1 200 OK\r\n\r\n";
    assert!(route(&extra, "DE").is_err());
    assert!(TRACED.iter().all(|h| HOSTS.contains(h)));
}

/// Every allowed host is proven one way or the other.
#[test]
fn every_host_is_proven_before_use() {
    for host in HOSTS {
        let asked = Cell::new(false);
        let body = b"HTTP/1.1 200 OK\r\nContent-Length: 7\r\n\r\nloc=IR\n";
        let mut s = FakeStream {
            input: io::Cursor::new(body.to_vec()),
            sent: Arc::default(),
            ragged: false,
        };
        let r = prove(&mut s, host, "DE", || {
            asked.set(true);
            Err(GEO_BLOCKED)
        });
        assert_eq!(r, Err(GEO_BLOCKED), "{host}");
        assert_ne!(asked.get(), TRACED.contains(&host), "{host}");
    }
}

/// Real network, no credentials: names resolve without the system DNS and a
/// wrong country is refused. `NW_LIVE_CC` = the current exit country.
#[test]
#[ignore = "real network"]
fn live_route_check() {
    let cc = std::env::var("NW_LIVE_CC").expect("NW_LIVE_CC");
    let call = |host: &str, cc: &str| {
        let ev = Evidence {
            cc: cc.into(),
            ..verdict()
        };
        let url = format!("https://{host}/nw-live-check");
        ai_request(
            "GET",
            &url,
            &[],
            None,
            20.0,
            &geo(Some(ev)),
            &FixedClock(NOW),
        )
    };
    for host in HOSTS {
        let began = Instant::now();
        let (good, bad) = (call(host, &cc), call(host, "ZZ"));
        println!("{host} {} {:?} {:?}", good.status, bad, began.elapsed());
        assert!(good.status > 0, "{host}: {}", good.raw);
        assert!(bad.is_denied(), "{host}");
    }
}

/// ai_transport_regression.py:279 test_tls_identity_pinned_to_original_hostname:
/// the dialer gets the allowlist constant (SNI + cert identity), the Host header
/// is forced to it, a caller Host is dropped.
#[test]
fn tls_identity_pinned_to_original_hostname() {
    let d = FakeDialer::ok();
    let hdrs = [
        h("Host", "evil.example"),
        h("host", "evil2.example"),
        h("Connection", "keep-alive"),
    ];
    let r = send_full(
        &d,
        &geo(Some(verdict())),
        "GET",
        "https://ChatGPT.COM/x",
        &hdrs,
        None,
    );
    assert_eq!(r.status, 200);
    assert_eq!(*d.dials.lock().unwrap(), vec!["chatgpt.com"]);
    let sent = d.sent();
    assert!(!sent.contains("evil"), "{sent}");
    assert!(!sent.contains("keep-alive"), "{sent}");
    assert_eq!(sent.matches("Host: ").count(), 1);
    for host in HOSTS {
        assert!(
            rustls::pki_types::ServerName::try_from(host).is_ok(),
            "{host}"
        );
    }
    assert!(tls_config().is_ok());
}

/// ai_transport_regression.py:289 test_provider_exception_denies
#[test]
fn provider_exception_denies() {
    let d = FakeDialer::ok();
    assert!(send(&d, &PanicGeo, USAGE, None).is_denied());
    assert_eq!(d.dial_count(), 0);
    assert!(!allowed(&PanicGeo, &FixedClock(NOW), None));
}

// ---------------------------------------------------------------- evidence table

/// Each validity rule (aitransport.py:37-43) failing alone denies; boundaries pass.
#[test]
fn evidence_validity_table() {
    let fail = [
        (
            "ok",
            Evidence {
                ok: false,
                ..verdict()
            },
        ),
        (
            "blocked",
            Evidence {
                blocked: true,
                ..verdict()
            },
        ),
        (
            "iran",
            Evidence {
                iran: true,
                ..verdict()
            },
        ),
        (
            "cc empty",
            Evidence {
                cc: "".into(),
                ..verdict()
            },
        ),
        (
            "cc 1",
            Evidence {
                cc: "D".into(),
                ..verdict()
            },
        ),
        (
            "cc 3",
            Evidence {
                cc: "DEU".into(),
                ..verdict()
            },
        ),
        (
            "cc digit",
            Evidence {
                cc: "D1".into(),
                ..verdict()
            },
        ),
        (
            "cc non-ascii",
            Evidence {
                cc: "ÄB".into(),
                ..verdict()
            },
        ),
        (
            "cc IR",
            Evidence {
                cc: "IR".into(),
                ..verdict()
            },
        ),
        (
            "cc ir",
            Evidence {
                cc: "ir".into(),
                ..verdict()
            },
        ),
        (
            "cc iR",
            Evidence {
                cc: "iR".into(),
                ..verdict()
            },
        ),
        (
            "ip != current",
            Evidence {
                current_ip: "203.0.113.6".into(),
                ..verdict()
            },
        ),
        (
            "ip garbage",
            Evidence {
                ip: "x".into(),
                current_ip: "x".into(),
                ..verdict()
            },
        ),
        (
            "ip empty",
            Evidence {
                ip: "".into(),
                current_ip: "".into(),
                ..verdict()
            },
        ),
        (
            "ip v6",
            Evidence {
                ip: "::1".into(),
                current_ip: "::1".into(),
                ..verdict()
            },
        ),
        (
            "future",
            Evidence {
                ts: NOW + 0.001,
                ..verdict()
            },
        ),
        (
            "stale",
            Evidence {
                ts: NOW - 10.001,
                ..verdict()
            },
        ),
        (
            "nan",
            Evidence {
                ts: f64::NAN,
                ..verdict()
            },
        ),
        (
            "inf",
            Evidence {
                ts: f64::NEG_INFINITY,
                ..verdict()
            },
        ),
    ];
    for (name, ev) in fail {
        assert_eq!(valid_generation(&ev, NOW), None, "{name}");
        assert!(!allowed(&geo(Some(ev)), &FixedClock(NOW), None), "{name}");
    }
    let pass = [
        ("baseline", verdict()),
        (
            "age 0",
            Evidence {
                ts: NOW,
                ..verdict()
            },
        ),
        (
            "age 5",
            Evidence {
                ts: NOW - 10.0,
                ..verdict()
            },
        ),
        (
            "lower cc",
            Evidence {
                cc: "de".into(),
                ..verdict()
            },
        ),
        (
            "gen 0",
            Evidence {
                r#gen: 0,
                ..verdict()
            },
        ),
    ];
    for (name, ev) in pass {
        let g = ev.r#gen;
        assert_eq!(valid_generation(&ev, NOW), Some(g), "{name}");
    }
    let g = geo(Some(verdict()));
    assert!(allowed(&g, &FixedClock(NOW), Some(1)));
    assert!(!allowed(&g, &FixedClock(NOW), Some(2)));
    assert!(!allowed(&geo(None), &FixedClock(NOW), None));
}

// ---------------------------------------------------------------- URL guard

#[test]
fn url_guard_table() {
    enum Want {
        Denied,
        Err(&'static str),
        Ok(&'static str),
    }
    use Want::*;
    let rows: &[(&str, Want)] = &[
        ("https://chatgpt.com", Ok("/")),
        ("https://chatgpt.com/x?a=1&b=2", Ok("/x?a=1&b=2")),
        ("https://chatgpt.com?q=1", Ok("/?q=1")),
        ("https://chatgpt.com:443/x", Ok("/x")),
        ("HTTPS://CHATGPT.COM/x", Ok("/x")),
        ("https://chatgpt.com/x#", Ok("/x")), // empty fragment is falsy in Python
        ("https://chatgpt.com//x", Ok("////x")), // urlunsplit quirk
        ("http://chatgpt.com/x", Denied),
        ("ftp://chatgpt.com/x", Denied),
        ("chatgpt.com/x", Denied),
        ("https:chatgpt.com/x", Denied),
        ("https://evil.example/x", Denied),
        ("https://chatgpt.com.evil.example/x", Denied),
        ("https://xchatgpt.com/x", Denied),
        ("https://user@chatgpt.com/x", Denied),
        ("https://user:pw@chatgpt.com/x", Denied),
        ("https://@chatgpt.com/x", Denied),
        ("https://chatgpt.com@evil.example/x", Denied),
        ("https://chatgpt.com/x#frag", Denied),
        ("https://chatgpt.com/x\r\nX: y", Denied),
        ("https://chatgpt.com/x\n", Denied),
        ("https://chatgpt.com/\tx", Denied),
        ("https://chatgpt.com\\@evil.example/x", Denied),
        ("https://chatgpt.com/a b", Denied),
        ("https://chatgpt.com:444/x", Denied),
        ("https://chatgpt.com:80/x", Denied),
        ("https://chatgpt.com:0/x", Denied),
        ("https://chatgpt.com:abc/x", Err("ValueError")),
        ("https://chatgpt.com:99999/x", Err("ValueError")),
        ("https://[::1]/x", Denied),
        ("https://203.0.113.5/x", Denied),
        ("", Denied),
    ];
    for (url, want) in rows {
        match (parse_url(url), want) {
            (Result::Ok((host, target)), Ok(t)) => {
                assert_eq!(host, "chatgpt.com", "{url}");
                assert_eq!(target, *t, "{url}");
            }
            (Result::Err(Stop::Denied), Denied) => {}
            (Result::Err(Stop::Err(a)), Err(b)) if a == *b => {}
            _ => panic!("url guard mismatch: {url:?}"),
        }
    }
    // Every allowlisted host passes; the list is exactly aitransport.py:14-19.
    assert_eq!(HOSTS.len(), 13);
    for host in HOSTS {
        assert!(matches!(parse_url(&format!("https://{host}/")), Result::Ok((h, _)) if h == host));
    }
}

// ---------------------------------------------------------------- request bytes

#[test]
fn request_framing() {
    let d = FakeDialer::ok();
    send_full(
        &d,
        &geo(Some(verdict())),
        "POST",
        USAGE,
        &[h("Authorization", "Bearer t")],
        Some(b"{}"),
    );
    assert_eq!(
        d.sent(),
        "POST /backend-api/wham/usage HTTP/1.1\r\nAccept-Encoding: identity\r\nContent-Length: 2\r\n\
         Authorization: Bearer t\r\nHost: chatgpt.com\r\nConnection: close\r\n\r\n{}"
    );
    let d = FakeDialer::ok();
    send_full(&d, &geo(Some(verdict())), "POST", USAGE, &[], None);
    assert!(d.sent().contains("Content-Length: 0\r\n"));
    let d = FakeDialer::ok();
    send_full(&d, &geo(Some(verdict())), "GET", USAGE, &[], None);
    assert!(!d.sent().contains("Content-Length"));
}

/// Header/method injection is refused before any connection (stricter than
/// Python, which raised after connecting).
#[test]
fn injection_refused_before_connect() {
    type Case<'a> = (&'a str, &'a [(String, String)], &'a str);
    let cases: &[Case] = &[
        (
            "GET",
            &[(String::from("X"), String::from("a\r\nEvil: 1"))],
            "ValueError",
        ),
        (
            "GET",
            &[(String::from("X Y"), String::from("a"))],
            "ValueError",
        ),
        (
            "GET",
            &[(String::from(""), String::from("a"))],
            "ValueError",
        ),
        (
            "GET",
            &[(String::from("X"), String::from("ü€"))],
            "UnicodeEncodeError",
        ),
        ("GE T", &[], "ValueError"),
        ("", &[], "ValueError"),
    ];
    for (method, hdrs, name) in cases {
        let d = FakeDialer::ok();
        let r = send_full(&d, &geo(Some(verdict())), method, USAGE, hdrs, None);
        assert_eq!(
            (r.status, r.raw.as_str()),
            (0, *name),
            "{method:?} {hdrs:?}"
        );
        assert_eq!(d.dial_count(), 0);
    }
    let d = FakeDialer::ok();
    let call = Call {
        method: "GET",
        url: USAGE,
        headers: &[],
        body: None,
        timeout_s: f64::NAN,
    };
    assert_eq!(
        request_with(&d, &call, &geo(Some(verdict())), &FixedClock(NOW)).raw,
        "ValueError"
    );
    assert_eq!(d.dial_count(), 0);
}

// ---------------------------------------------------------------- response parsing

fn reply(bytes: &[u8]) -> Response {
    send(&FakeDialer::new(bytes), &geo(Some(verdict())), USAGE, None)
}

#[test]
fn chunked_decoding() {
    let r = reply(
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n4\r\nWiki\r\n5;ext=1\r\npedia\r\nD\r\n in\r\n\r\nchunks\r\n0\r\nX-Trailer: t\r\n\r\n",
    );
    assert_eq!(r.status, 200);
    assert_eq!(r.raw, "Wikipedia in\r\n\r\nchunks");
    let r = reply(b"HTTP/1.1 200 OK\r\nTransfer-Encoding: Chunked\r\n\r\n2\r\n{}\r\n0\r\n\r\n");
    assert_eq!(r.json, Some(serde_json::json!({})));
    // chunked wins over Content-Length
    let r = reply(b"HTTP/1.1 200 OK\r\nContent-Length: 99\r\nTransfer-Encoding: chunked\r\n\r\n1\r\nx\r\n0\r\n\r\n");
    assert_eq!(r.raw, "x");
    for bad in [
        &b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\nzz\r\n"[..],
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n10\r\nshort",
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n-1\r\n",
        b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n",
    ] {
        assert_eq!(reply(bad), Response::failed("IncompleteRead"));
    }
}

#[test]
fn response_parsing_table() {
    // short Content-Length body
    assert_eq!(
        reply(b"HTTP/1.1 200 OK\r\nContent-Length: 10\r\n\r\nabc"),
        Response::failed("IncompleteRead")
    );
    // no length: read to EOF, also on a ragged TLS EOF
    assert_eq!(reply(b"HTTP/1.1 200 OK\r\n\r\nhello").raw, "hello");
    let mut d = FakeDialer::new(b"HTTP/1.1 200 OK\r\n\r\nhello");
    d.ragged = true;
    assert_eq!(send(&d, &geo(Some(verdict())), USAGE, None).raw, "hello");
    // JSON failure -> None, raw kept; JSON null -> None like Python
    let r = reply(b"HTTP/1.1 500 X\r\nContent-Length: 4\r\n\r\nnope");
    assert_eq!(
        (r.status, r.json.is_none(), r.raw.as_str()),
        (500, true, "nope")
    );
    assert_eq!(
        reply(b"HTTP/1.1 200 OK\r\nContent-Length: 4\r\n\r\nnull").json,
        None
    );
    // utf-8 lossy
    assert_eq!(
        reply(b"HTTP/1.1 200 OK\r\nContent-Length: 2\r\n\r\n\xffa").raw,
        "\u{fffd}a"
    );
    // duplicate headers: dict keeps last value; names lowercased
    let r = reply(
        b"HTTP/1.1 429 Too Many\r\nX-A: 1\r\nx-a: 2\r\nRetry-After: 7\r\nContent-Length: 0\r\n\r\n",
    );
    assert_eq!(
        r.headers,
        vec![
            h("x-a", "2"),
            h("retry-after", "7"),
            h("content-length", "0")
        ]
    );
    // 100 Continue skipped; 204 has no body
    let r = reply(b"HTTP/1.1 100 Continue\r\n\r\nHTTP/1.1 204 No Content\r\n\r\n");
    assert_eq!((r.status, r.raw.as_str()), (204, ""));
    // status line errors
    assert_eq!(reply(b""), Response::failed("RemoteDisconnected"));
    assert_eq!(reply(b"garbage\r\n\r\n"), Response::failed("BadStatusLine"));
    assert_eq!(
        reply(b"HTTP/1.1 2000 OK\r\n\r\n"),
        Response::failed("BadStatusLine")
    );
    // HEAD never reads a body
    let d = FakeDialer::new(b"HTTP/1.1 200 OK\r\nContent-Length: 50\r\n\r\n");
    assert_eq!(
        send_full(&d, &geo(Some(verdict())), "HEAD", USAGE, &[], None).status,
        200
    );
}

// ---------------------------------------------------------------- secrets

/// Errors carry an exception type name only; no URL, token, header or body.
#[test]
fn no_secrets_in_error_strings() {
    const SECRET: &str = "sk-SECRET-123";
    let url = format!("{USAGE}?token={SECRET}");
    let hdrs = [h("Authorization", &format!("Bearer {SECRET}"))];
    let mut outcomes = Vec::new();
    for fail in ["gaierror", "TimeoutError", "SSLCertVerificationError"] {
        let mut d = FakeDialer::ok();
        d.fail = Some(fail);
        outcomes.push(send_full(
            &d,
            &geo(Some(verdict())),
            "POST",
            &url,
            &hdrs,
            Some(SECRET.as_bytes()),
        ));
    }
    for bytes in [
        &b"HTTP/1.1 200 OK\r\nContent-Length: 99\r\n\r\nsk-SECRET-123"[..],
        b"sk-SECRET-123\r\n",
    ] {
        outcomes.push(send_full(
            &FakeDialer::new(bytes),
            &geo(Some(verdict())),
            "GET",
            &url,
            &hdrs,
            None,
        ));
    }
    let bad_header = [h("X", &format!("{SECRET}\r\n"))];
    outcomes.push(send_full(
        &FakeDialer::ok(),
        &geo(Some(verdict())),
        "GET",
        &url,
        &bad_header,
        None,
    ));
    outcomes.push(send_full(
        &FakeDialer::ok(),
        &geo(None),
        "GET",
        &url,
        &hdrs,
        None,
    ));
    for r in &outcomes {
        assert_eq!(r.status, 0);
        assert!(r.headers.is_empty() && r.json.is_none());
        assert!(
            !r.raw.contains("SECRET") && !r.raw.contains("chatgpt"),
            "{:?}",
            r.raw
        );
        assert!(
            r.raw
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'_'),
            "{:?}",
            r.raw
        );
    }
    // Debug never prints the body.
    let ok = send(
        &FakeDialer::new(b"HTTP/1.1 200 OK\r\nContent-Length: 13\r\n\r\nsk-SECRET-123"),
        &geo(Some(verdict())),
        USAGE,
        None,
    );
    assert!(!format!("{ok:?}").contains("SECRET"));
    // io error mapping never uses the message
    let e = io::Error::new(io::ErrorKind::TimedOut, SECRET);
    assert_eq!(io_name(&e), "TimeoutError");
    let e = io::Error::other(rustls::Error::General(SECRET.into()));
    assert_eq!(io_name(&e), "SSLError");
}

// ------------------------------------------------ W6: mid-read generation checks

struct ArcGeo(Arc<Mutex<Option<Evidence>>>);
impl GeoEvidenceProvider for ArcGeo {
    fn evidence(&self) -> Option<Evidence> {
        self.0.lock().unwrap().clone()
    }
}

/// Serves `chunks` one per read; after the first read it runs `after_first`
/// (flip the evidence generation). `stall` = WouldBlock forever once drained.
struct ChunkStream {
    chunks: Vec<Vec<u8>>,
    reads: usize,
    after_first: Option<Box<dyn Fn() + Send + Sync>>,
    stall: bool,
    dropped: Arc<Mutex<bool>>,
}
impl Read for ChunkStream {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        if self.reads >= self.chunks.len() {
            return if self.stall {
                Err(io::Error::from(io::ErrorKind::WouldBlock))
            } else {
                Ok(0)
            };
        }
        let c = self.chunks[self.reads].clone();
        self.reads += 1;
        if self.reads == 1
            && let Some(f) = &self.after_first
        {
            f();
        }
        let n = c.len().min(buf.len());
        buf[..n].copy_from_slice(&c[..n]);
        Ok(n)
    }
}
impl Write for ChunkStream {
    fn write(&mut self, b: &[u8]) -> io::Result<usize> {
        Ok(b.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}
impl Drop for ChunkStream {
    fn drop(&mut self) {
        *self.dropped.lock().unwrap() = true;
    }
}

struct ChunkDialer(Mutex<Option<ChunkStream>>);
impl Dialer for ChunkDialer {
    fn dial(&self, _h: &'static str, _t: Duration) -> Result<Box<dyn Stream>, &'static str> {
        Ok(Box::new(self.0.lock().unwrap().take().unwrap()))
    }
}

fn chunk_run(change: Option<fn(&mut Evidence)>) -> (Response, bool) {
    let shared = Arc::new(Mutex::new(Some(verdict())));
    let s2 = shared.clone();
    let dropped = Arc::new(Mutex::new(false));
    let after: Option<Box<dyn Fn() + Send + Sync>> = change.map(|change| {
        Box::new(move || {
            let mut ev = verdict();
            change(&mut ev);
            *s2.lock().unwrap() = Some(ev);
        }) as Box<dyn Fn() + Send + Sync>
    });
    let d = ChunkDialer(Mutex::new(Some(ChunkStream {
        chunks: vec![
            b"HTTP/1.1 200 OK\r\nContent-Length: 11\r\n\r\n".to_vec(),
            b"{\"ok\":true}".to_vec(),
        ],
        reads: 0,
        after_first: after,
        stall: false,
        dropped: dropped.clone(),
    })));
    let call = Call {
        method: "GET",
        url: USAGE,
        headers: &[],
        body: None,
        timeout_s: 1.0,
    };
    let r = request_with(&d, &call, &ArcGeo(shared), &FixedClock(NOW));
    let was_dropped = *dropped.lock().unwrap();
    (r, was_dropped)
}

#[test]
fn a_lost_route_between_chunks_denies_and_drops_socket() {
    let lost: [fn(&mut Evidence); 4] = [
        |e| e.iran = true,
        |e| e.blocked = true,
        |e| e.cc = "IR".into(),
        |e| e.current_ip = "203.0.113.9".into(),
    ];
    for change in lost {
        let (r, dropped) = chunk_run(Some(change));
        assert!(r.is_denied(), "{r:?}");
        assert!(dropped);
    }
}

/// The answer to a token refresh must survive a check that is merely due.
#[test]
fn an_answer_survives_a_new_or_missing_observation() {
    let due: [fn(&mut Evidence); 3] = [
        |e| e.r#gen = 2,
        |e| (e.ok, e.current_ip) = (false, String::new()),
        |e| (e.ok, e.current_ip) = (false, "Error".into()),
    ];
    for change in due {
        assert_eq!(chunk_run(Some(change)).0.status, 200);
    }
}

#[test]
fn stable_generation_across_chunks_succeeds() {
    let (r, _) = chunk_run(None);
    assert_eq!(r.status, 200);
}

#[test]
fn stalled_read_keeps_overall_timeout() {
    // Body never arrives (WouldBlock slices): overall deadline ends it.
    let shared = Arc::new(Mutex::new(Some(verdict())));
    let d = ChunkDialer(Mutex::new(Some(ChunkStream {
        chunks: vec![b"HTTP/1.1 200 OK\r\nContent-Length: 11\r\n\r\n".to_vec()],
        reads: 0,
        after_first: None,
        stall: true,
        dropped: Arc::default(),
    })));
    let call = Call {
        method: "GET",
        url: USAGE,
        headers: &[],
        body: None,
        timeout_s: 0.05,
    };
    let r = request_with(&d, &call, &ArcGeo(shared), &FixedClock(NOW));
    assert_eq!((r.status, r.raw.as_str()), (0, "TimeoutError"));
}

#[test]
fn oversized_bodies_rejected_without_allocation() {
    fn run(raw: Vec<u8>) -> Result<Response, Stop> {
        read_response(&mut io::Cursor::new(raw), "GET")
    }
    let err = |r: Result<Response, Stop>| matches!(r, Err(Stop::Err("BodyTooLarge")));
    let chunked = || b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n".to_vec();
    // Content-Length far beyond the cap: rejected before any buffer is sized.
    let v = b"HTTP/1.1 200 OK\r\nContent-Length: 99999999999\r\n\r\nx".to_vec();
    assert!(err(run(v)));
    // Chunk size beyond the cap.
    let mut v = chunked();
    v.extend_from_slice(b"ffffffffff\r\n");
    assert!(err(run(v)));
    // Chunked total over the cap across several chunks.
    let mut v = chunked();
    for _ in 0..3 {
        v.extend_from_slice(b"400000\r\n");
        v.extend(std::iter::repeat_n(b'a', 0x40_0000));
        v.extend_from_slice(b"\r\n");
    }
    assert!(err(run(v)));
    // No length: read-to-EOF is capped too.
    let mut v = b"HTTP/1.1 200 OK\r\n\r\n".to_vec();
    v.extend(std::iter::repeat_n(b'a', MAX_BODY + 1));
    assert!(err(run(v)));
    // Exactly MAX_BODY is still fine.
    let mut v = b"HTTP/1.1 200 OK\r\n\r\n".to_vec();
    v.extend(std::iter::repeat_n(b'a', MAX_BODY));
    assert_eq!(run(v).unwrap().raw.len(), MAX_BODY);
}
