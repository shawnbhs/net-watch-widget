//! Pure view model of the DNS sheet: untrusted `s.dns` JSON in, words and
//! enabled/disabled decisions out.

use std::net::IpAddr;

use serde_json::Value;

const MAX_HOST: usize = 253;

#[derive(Debug, Default, Clone, PartialEq)]
pub struct Resolver {
    pub id: String,
    pub name: String,
    pub servers: String,
    pub unblock: bool,
    pub custom: bool,
    pub ms: Option<u64>,
    pub loss: Option<u64>,
}

impl Resolver {
    pub fn speed(&self) -> String {
        match (self.ms, self.loss) {
            (_, Some(l)) if l >= 100 => "No answer".into(),
            (Some(ms), Some(l)) if l > 0 => format!("{ms} ms, {l}% lost"),
            (Some(ms), _) => format!("{ms} ms"),
            (None, Some(l)) if l > 0 => format!("{l}% lost"),
            _ => "Not tested".into(),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Tone {
    Good,
    Warn,
    Bad,
    Plain,
}

#[derive(Debug, Default, PartialEq)]
pub struct View {
    pub current_id: String,
    pub current_name: String,
    pub current_servers: String,
    pub auto: bool,
    /// Name of the DNS that "Previous" would bring back.
    pub previous: Option<String>,
    pub resolvers: Vec<Resolver>,
    pub busy: Option<&'static str>,
    pub notice: Option<(Tone, String)>,
    pub site: Option<Site>,
    pub diagnosis: Option<Diagnosis>,
    /// (domain, resolver name)
    pub rules: Vec<(String, String)>,
    pub network_name: String,
    /// Resolver id saved for this network.
    pub profile: Option<String>,
    /// (id, name)
    pub suggest: Option<(String, String)>,
    pub encrypt: bool,
    pub can_doh: bool,
    pub can_rules: bool,
    pub caps_note: Option<String>,
    pub vpn: bool,
}

#[derive(Debug, PartialEq)]
pub struct Site {
    pub host: String,
    /// (resolver name, result, tone), one per resolver.
    pub rows: Vec<(String, String, Tone)>,
    pub progress: String,
}

#[derive(Debug, PartialEq)]
pub struct Diagnosis {
    /// The cause in words, after the site name when one was given.
    pub title: String,
    pub healthy: bool,
    pub steps: Vec<(String, bool)>,
}

fn text(v: &Value, key: &str) -> Option<String> {
    let s = v.get(key)?.as_str()?.trim();
    (!s.is_empty()).then(|| s.to_string())
}

fn list<'a>(v: &'a Value, key: &str) -> &'a [Value] {
    v.get(key)
        .and_then(Value::as_array)
        .map_or(&[], Vec::as_slice)
}

fn flag(v: &Value, key: &str) -> bool {
    v.get(key).and_then(Value::as_bool).unwrap_or(false)
}

fn servers(v: &Value) -> String {
    let all: Vec<&str> = list(v, "servers")
        .iter()
        .filter_map(Value::as_str)
        .collect();
    all.join(", ")
}

/// `None` = nothing usable yet (the waiting state).
pub fn view(msg: &Value) -> Option<View> {
    let current = msg.get("current").filter(|c| c.is_object())?;
    let resolvers: Vec<Resolver> = list(msg, "resolvers")
        .iter()
        .filter_map(|r| {
            let id = text(r, "id")?;
            Some(Resolver {
                name: text(r, "name").unwrap_or_else(|| id.clone()),
                servers: servers(r),
                unblock: text(r, "kind").as_deref() == Some("unblock"),
                custom: flag(r, "custom"),
                ms: r.get("ms").and_then(Value::as_u64),
                loss: r.get("loss").and_then(Value::as_u64),
                id,
            })
        })
        .collect();
    let name_of = |id: &str| {
        resolvers
            .iter()
            .find(|r| r.id == id)
            .map_or_else(|| id.to_string(), |r| r.name.clone())
    };
    let auto = flag(current, "auto");
    let caps = msg.get("caps").unwrap_or(&Value::Null);
    let network = msg.get("network").unwrap_or(&Value::Null);

    let site = msg.get("site").and_then(|s| {
        let host = text(s, "host")?;
        let done = flag(s, "done");
        let results = list(s, "rows");
        let result_of = |id: &str| {
            results
                .iter()
                .find(|r| text(r, "id").as_deref() == Some(id))
        };
        let rows = resolvers
            .iter()
            .map(|r| match result_of(&r.id) {
                Some(row) => {
                    let (words, tone) = verdict(text(row, "verdict").as_deref());
                    let mut words = words.to_string();
                    if let Some(http) = row.get("http").and_then(Value::as_u64) {
                        words = format!("{words} (HTTP {http})");
                    }
                    (r.name.clone(), words, tone)
                }
                None if done => (r.name.clone(), "No result".into(), Tone::Plain),
                None => (r.name.clone(), "Checking\u{2026}".into(), Tone::Plain),
            })
            .collect();
        let checked = resolvers
            .iter()
            .filter(|r| result_of(&r.id).is_some())
            .count();
        let progress = if done {
            "check finished".to_string()
        } else {
            format!("{checked} of {} checked", resolvers.len())
        };
        Some(Site {
            host,
            rows,
            progress,
        })
    });

    let diagnosis = msg
        .get("diagnosis")
        .filter(|d| d.is_object())
        .map(|d| Diagnosis {
            title: {
                let words = cause(text(d, "cause").as_deref());
                text(d, "host").map_or_else(|| words.into(), |h| format!("{h}: {words}"))
            },
            healthy: text(d, "cause").as_deref() == Some("healthy"),
            steps: list(d, "steps")
                .iter()
                .filter_map(|s| Some((text(s, "name")?, flag(s, "ok"))))
                .collect(),
        });

    Some(View {
        current_id: text(current, "id").unwrap_or_else(|| "unknown".into()),
        current_name: text(current, "name")
            .unwrap_or_else(|| if auto { "Automatic" } else { "Unknown DNS" }.to_string()),
        current_servers: servers(current),
        auto,
        previous: msg.get("previous").filter(|p| p.is_object()).map(|p| {
            text(p, "name")
                .or_else(|| Some(servers(p)).filter(|s| !s.is_empty()))
                .unwrap_or_else(|| "saved".into())
        }),
        busy: msg.get("busy").and_then(Value::as_str).map(busy_words),
        notice: msg.get("notice").and_then(|n| {
            let t = text(n, "text")?;
            Some(match text(n, "kind").as_deref() {
                Some("ok") => (Tone::Good, t),
                Some("error") => (Tone::Bad, format!("Error: {t}")),
                _ => (Tone::Warn, format!("Warning: {t}")),
            })
        }),
        site,
        diagnosis,
        rules: list(msg, "rules")
            .iter()
            .filter_map(|r| {
                let id = text(r, "id").unwrap_or_default();
                Some((text(r, "domain")?, name_of(&id)))
            })
            .collect(),
        network_name: text(network, "name").unwrap_or_else(|| "Unknown network".into()),
        profile: text(network, "profile"),
        suggest: msg.get("suggest").and_then(|s| {
            let id = text(s, "id")?;
            let name = text(s, "name").unwrap_or_else(|| name_of(&id));
            Some((id, name))
        }),
        encrypt: flag(msg, "encrypt"),
        can_doh: flag(caps, "doh"),
        can_rules: flag(caps, "rules"),
        caps_note: text(caps, "note"),
        vpn: flag(msg, "vpn"),
        resolvers,
    })
}

impl View {
    pub fn resolver(&self, id: &str) -> Option<&Resolver> {
        self.resolvers.iter().find(|r| r.id == id)
    }

    /// Why "Automatic" cannot be clicked right now.
    pub fn auto_blocked(&self) -> Option<&'static str> {
        self.busy
            .or(self.auto.then_some("DNS is already automatic"))
    }

    /// Why "Previous" cannot be clicked right now.
    pub fn previous_blocked(&self) -> Option<&'static str> {
        self.busy.or(self
            .previous
            .is_none()
            .then_some("No earlier DNS saved yet"))
    }
}

fn busy_words(kind: &str) -> &'static str {
    match kind {
        "apply" => "Changing DNS\u{2026}",
        "bench" => "Testing speed\u{2026}",
        "site" => "Checking the site\u{2026}",
        "diagnose" => "Diagnosing\u{2026}",
        "rules" => "Updating site rules\u{2026}",
        _ => "Working\u{2026}",
    }
}

fn verdict(v: Option<&str>) -> (&'static str, Tone) {
    match v {
        Some("opens") => ("Opens", Tone::Good),
        Some("filtered") => ("Likely filtered", Tone::Bad),
        Some("sanctioned") => ("Likely blocked for Iran", Tone::Warn),
        Some("dns_failed") => ("No DNS answer", Tone::Bad),
        Some("connect_failed") => ("Could not connect", Tone::Bad),
        _ => ("Unknown result", Tone::Plain),
    }
}

fn cause(c: Option<&str>) -> &'static str {
    match c {
        Some("healthy") => "Everything looks fine",
        Some("no_link") => "No network connection",
        Some("no_internet") => "The network has no internet",
        Some("dns_broken") => "DNS is not answering. Try another resolver",
        Some("filtered") => "Likely filtered",
        Some("sanctioned") => "Likely blocked for Iran. Try an unblocking DNS",
        Some("site_down") => "The site itself seems to be down",
        _ => "No clear cause",
    }
}

// ------------------------------------------------------------------ inputs

/// A host or domain from whatever was typed or pasted (URL allowed).
pub fn host(input: &str) -> Option<String> {
    let s = input.trim().to_ascii_lowercase();
    let s = s.split_once("://").map_or(s.as_str(), |(_, rest)| rest);
    let s = s.split(['/', '?', '#']).next()?.trim_end_matches('.');
    let label_ok = |l: &str| {
        !l.is_empty()
            && l.len() <= 63
            && !l.starts_with('-')
            && !l.ends_with('-')
            && l.bytes()
                .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
    };
    (s.len() <= MAX_HOST && s.contains('.') && s.split('.').all(label_ok)).then(|| s.to_string())
}

/// One or two IP addresses, comma or space separated.
pub fn server_list(input: &str) -> Option<Vec<String>> {
    let parts: Vec<&str> = input.split([',', ' ']).filter(|p| !p.is_empty()).collect();
    if !(1..=2).contains(&parts.len()) {
        return None;
    }
    parts
        .iter()
        .map(|p| p.parse::<IpAddr>().ok().map(|ip| ip.to_string()))
        .collect()
}

#[derive(Debug, PartialEq)]
pub enum Key {
    Set(String),
    Enter,
    /// Not ours: let it bubble (Escape closes the sheet in the shell).
    Pass,
}

/// `command` = Ctrl or Win/Cmd held without AltGr. `paste` is only read for
/// Ctrl+V. ponytail: caret stays at the end, no selection or IME.
pub fn edit(
    buf: &str,
    key: &str,
    key_char: Option<&str>,
    command: bool,
    paste: impl FnOnce() -> Option<String>,
) -> Key {
    let append = |more: &str| {
        let clean = more.chars().filter(|c| !c.is_control());
        Key::Set(buf.chars().chain(clean).take(MAX_HOST).collect())
    };
    match key {
        "enter" => Key::Enter,
        "backspace" if command => Key::Set(String::new()),
        "backspace" => {
            let mut s = buf.to_string();
            s.pop();
            Key::Set(s)
        }
        "v" if command => paste().map_or(Key::Pass, |p| append(p.trim())),
        _ => match key_char {
            Some(c) if !command && !c.is_empty() && !c.chars().any(char::is_control) => append(c),
            _ => Key::Pass,
        },
    }
}

#[cfg(test)]
mod tests;
