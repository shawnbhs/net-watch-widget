//! FAKE engine messages for tests and `examples/preview_dns.rs`.

use serde_json::{Value, json};

pub const NAMES: [&str; 11] = [
    "waiting",
    "automatic",
    "active_speeds",
    "busy_apply",
    "blocked_vpn",
    "site_partial",
    "filtered",
    "rolled_back",
    "custom_rules_suggest",
    "unsupported",
    "long_names",
];

fn resolver(id: &str, name: &str, servers: [&str; 2], kind: &str) -> Value {
    json!({"id": id, "name": name, "servers": servers, "kind": kind,
           "custom": false, "doh": true, "ms": null, "loss": null})
}

fn base() -> Value {
    json!({
        "t": "dns",
        "current": {"id": "auto", "name": "Automatic", "servers": ["192.168.1.1"], "auto": true},
        "previous": null,
        "resolvers": [
            resolver("shecan", "Shecan", ["178.22.122.100", "185.51.200.2"], "unblock"),
            resolver("electro", "Electro", ["78.157.42.100", "78.157.42.101"], "unblock"),
            resolver("begzar", "Begzar", ["185.55.226.26", "185.55.224.24"], "unblock"),
            resolver("radar", "Radar", ["10.202.10.10", "10.202.10.11"], "unblock"),
            resolver("403", "403", ["10.202.10.202", "10.202.10.102"], "unblock"),
            resolver("cloudflare", "Cloudflare", ["1.1.1.1", "1.0.0.1"], "public"),
            resolver("google", "Google", ["8.8.8.8", "8.8.4.4"], "public"),
            resolver("quad9", "Quad9", ["9.9.9.9", "149.112.112.112"], "public"),
            resolver("adguard", "AdGuard", ["94.140.14.14", "94.140.15.15"], "public"),
            resolver("opendns", "OpenDNS", ["208.67.222.222", "208.67.220.220"], "public"),
            resolver("controld", "Control D", ["76.76.2.0", "76.76.10.0"], "public"),
        ],
        "busy": null, "notice": null, "site": null, "diagnosis": null, "rules": [],
        "network": {"key": "k1", "name": "Home Wi-Fi", "profile": null},
        "suggest": null, "encrypt": false,
        "caps": {"doh": true, "rules": true, "note": null}, "vpn": false
    })
}

fn active() -> Value {
    let mut m = base();
    m["current"] = json!({"id": "shecan", "name": "Shecan",
                          "servers": ["178.22.122.100", "185.51.200.2"], "auto": false});
    m["previous"] = json!({"name": "Automatic", "servers": ["192.168.1.1"]});
    let speeds = [
        (24, 0),
        (61, 20),
        (31, 0),
        (38, 0),
        (45, 0),
        (112, 0),
        (0, 100),
        (170, 0),
        (163, 0),
        (158, 0),
        (159, 0),
    ];
    for (i, (ms, loss)) in speeds.into_iter().enumerate() {
        m["resolvers"][i]["ms"] = if loss == 100 { Value::Null } else { json!(ms) };
        m["resolvers"][i]["loss"] = json!(loss);
    }
    m
}

pub fn by_name(name: &str) -> Option<Value> {
    let mut m = active();
    match name {
        "waiting" => return Some(Value::Null),
        "automatic" => m = base(),
        "active_speeds" => {}
        "busy_apply" => m["busy"] = json!("apply"),
        "blocked_vpn" => {
            for i in 0..11 {
                m["resolvers"][i]["ms"] = Value::Null;
                m["resolvers"][i]["loss"] = json!(100);
            }
            m["vpn"] = json!(true);
            m["notice"] = json!({"kind": "warn", "text": "Outside DNS is blocked on this network"});
        }
        "site_partial" => {
            m["busy"] = json!("site");
            m["site"] = json!({"host": "console.anthropic.com", "done": false, "rows": [
                {"id": "shecan", "verdict": "opens", "ms": 210, "http": 200},
                {"id": "cloudflare", "verdict": "sanctioned", "ms": 90, "http": 403},
                {"id": "google", "verdict": "filtered", "ms": null, "http": null},
            ]});
        }
        "filtered" => {
            m["diagnosis"] = json!({"cause": "filtered", "host": "github.com", "steps": [
                {"name": "Network link", "ok": true},
                {"name": "Internet connection", "ok": true},
                {"name": "System DNS answers", "ok": true},
                {"name": "Site gets its real address", "ok": false},
            ]});
        }
        "rolled_back" => {
            m["notice"] = json!({"kind": "error",
                "text": "Electro did not answer, so your earlier DNS was put back"});
        }
        "custom_rules_suggest" => {
            m["resolvers"].as_array_mut()?.push(
                json!({"id": "c1", "name": "Office", "servers": ["10.0.0.53"],
                    "kind": "public", "custom": true, "doh": false, "ms": 3, "loss": 0}),
            );
            m["rules"] = json!([{"domain": "gitlab.office.ir", "id": "c1"},
                                {"domain": "openai.com", "id": "shecan"}]);
            m["network"] = json!({"key": "k2", "name": "Office LAN", "profile": "c1"});
            m["suggest"] = json!({"id": "c1", "name": "Office"});
            m["encrypt"] = json!(true);
        }
        "unsupported" => {
            m["caps"] = json!({"doh": false, "rules": false,
                "note": "This system cannot encrypt DNS or set per-site rules"});
        }
        "long_names" => {
            let long = "A very long custom resolver name that will not fit on one row";
            m["current"]["name"] = json!(long);
            m["current"]["servers"] = json!([
                "2001:0db8:85a3:0000:0000:8a2e:0370:7334",
                "2001:db8:ffff:ffff::1"
            ]);
            m["resolvers"][0]["name"] = json!(long);
            m["resolvers"][0]["servers"] = m["current"]["servers"].clone();
            m["resolvers"][0]["custom"] = json!(true);
            m["rules"] = json!([{"id": "shecan",
                "domain": "an-extremely-long-subdomain.of.another-long-domain.example.com"}]);
            m["network"]["name"] = json!(long);
            m["previous"]["name"] = json!(long);
        }
        _ => return None,
    }
    Some(m)
}
