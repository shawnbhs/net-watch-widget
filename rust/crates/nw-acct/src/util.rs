//! Output helpers + secret masking (aiacct.py:57-340). Allowlist first, recursive
//! masking second; nothing here ever prints a credential value.

use serde_json::{Map, Value};
use std::io::{BufRead, Write};

pub const EXIT_OK: i32 = 0;
pub const EXIT_FAIL: i32 = 1;
pub const EXIT_USAGE: i32 = 2;

/// stdout / stderr / stdin of one invocation.
pub struct Io<'a> {
    pub out: &'a mut dyn Write,
    pub err: &'a mut dyn Write,
    pub input: &'a mut dyn BufRead,
}

impl Io<'_> {
    /// `print(s)`.
    pub fn p(&mut self, s: &str) {
        let _ = writeln!(self.out, "{s}");
    }
    /// `print(s, end="")` + flush.
    pub fn raw(&mut self, s: &str) {
        let _ = write!(self.out, "{s}");
        let _ = self.out.flush();
    }
    /// aiacct.py:131 `_fail`: one line on stderr, returns the exit code.
    pub fn fail(&mut self, msg: &str, code: i32) -> i32 {
        let _ = writeln!(self.err, "aiacct: {msg}");
        code
    }
}

const SECRET_HINTS: [&str; 11] = [
    "token",
    "secret",
    "password",
    "passwd",
    "cred",
    "key",
    "authorization",
    "auth",
    "cookie",
    "session_id",
    "api",
];

/// aiacct.py:63 `_is_secretish`.
pub fn is_secretish(key: &str) -> bool {
    let k = key.to_lowercase();
    SECRET_HINTS.iter().any(|h| k.contains(h))
}

const MAX_SCALAR: usize = 80;

/// aiacct.py:80 `_looks_like_token` (length counted in chars like Python).
pub fn looks_like_token(s: &str) -> bool {
    if s.chars().count() > MAX_SCALAR {
        return true;
    }
    let parts: Vec<&str> = s.split('.').collect();
    parts.len() == 3 && parts.iter().all(|p| p.chars().count() > 8)
}

/// aiacct.py:94 `_sanitize`.
pub fn sanitize(v: &Value, depth: u32) -> Value {
    if depth > 3 {
        return Value::String("<omitted>".into());
    }
    match v {
        Value::Object(m) => {
            let mut out = Map::new();
            for (k, x) in m {
                let nv = if is_secretish(k) {
                    Value::String("<redacted>".into())
                } else {
                    sanitize(x, depth + 1)
                };
                out.insert(k.clone(), nv);
            }
            Value::Object(out)
        }
        Value::Array(a) => Value::Array(a.iter().take(8).map(|x| sanitize(x, depth + 1)).collect()),
        Value::String(s) if looks_like_token(s) => Value::String("<redacted>".into()),
        other => other.clone(),
    }
}

// ------------------------------------------------------------------ python-isms

fn esc(s: &str, out: &mut String) {
    out.push('"');
    for c in s.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            '\u{8}' => out.push_str("\\b"),
            '\u{c}' => out.push_str("\\f"),
            c if (c as u32) < 0x20 || (c as u32) > 0x7e => {
                let mut b = [0u16; 2];
                for u in c.encode_utf16(&mut b) {
                    out.push_str(&format!("\\u{u:04x}"));
                }
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn num_repr(n: &serde_json::Number) -> String {
    match n.as_f64() {
        Some(f) if n.is_f64() => format!("{f:?}"),
        _ => n.to_string(),
    }
}

fn dump(v: &Value, indent: Option<usize>, level: usize, out: &mut String) {
    let nl = |out: &mut String, lvl: usize| {
        if let Some(i) = indent {
            out.push('\n');
            out.push_str(&" ".repeat(i * lvl));
        }
    };
    match v {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => out.push_str(&num_repr(n)),
        Value::String(s) => esc(s, out),
        Value::Array(a) if a.is_empty() => out.push_str("[]"),
        Value::Array(a) => {
            out.push('[');
            for (i, x) in a.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                    if indent.is_none() {
                        out.push(' ');
                    }
                }
                nl(out, level + 1);
                dump(x, indent, level + 1, out);
            }
            nl(out, level);
            out.push(']');
        }
        Value::Object(m) if m.is_empty() => out.push_str("{}"),
        Value::Object(m) => {
            let mut keys: Vec<&String> = m.keys().collect();
            keys.sort();
            out.push('{');
            for (i, k) in keys.into_iter().enumerate() {
                if i > 0 {
                    out.push(',');
                    if indent.is_none() {
                        out.push(' ');
                    }
                }
                nl(out, level + 1);
                esc(k, out);
                out.push_str(": ");
                dump(&m[k], indent, level + 1, out);
            }
            nl(out, level);
            out.push('}');
        }
    }
}

/// `json.dumps(v, sort_keys=True[, indent=N])`.
// ponytail: floats use Rust's `{:?}`, which differs from Python repr only for
// exponents (>=1e16); usage values never get there.
pub fn dumps(v: &Value, indent: Option<usize>) -> String {
    let mut s = String::new();
    dump(v, indent, 0, &mut s);
    s
}

/// `"%s" % value` for a JSON-ish value.
pub fn py_str(v: &Value) -> String {
    match v {
        Value::Null => "None".into(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::String(s) => s.clone(),
        Value::Number(n) => num_repr(n),
        other => dumps(other, None),
    }
}

// ------------------------------------------------------------------ time

fn offset_at(ts: i64) -> time::UtcOffset {
    time::OffsetDateTime::from_unix_timestamp(ts)
        .ok()
        .and_then(|d| time::UtcOffset::local_offset_at(d).ok())
        .unwrap_or(time::UtcOffset::UTC)
}

/// aiacct.py:150 `_fmt_time`.
pub fn fmt_time(ts: Option<f64>, now: f64) -> String {
    let Some(ts) = ts else {
        return "unknown".into();
    };
    if !ts.is_finite() || ts.abs() > 253_402_300_799.0 {
        return "unreadable".into();
    }
    let secs = ts.floor() as i64;
    let Ok(utc) = time::OffsetDateTime::from_unix_timestamp(secs) else {
        return "unreadable".into();
    };
    let l = utc.to_offset(offset_at(secs));
    let when = format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        l.year(),
        u8::from(l.month()),
        l.day(),
        l.hour(),
        l.minute()
    );
    format!("{when} ({})", fmt_delta(ts - now))
}

/// aiacct.py:168 `_fmt_delta`.
pub fn fmt_delta(secs: f64) -> String {
    let past = secs < 0.0;
    let s = secs.abs() as i64;
    let out = if s < 90 {
        format!("{s}s")
    } else if s < 5400 {
        format!("{}m", s / 60)
    } else if s < 172_800 {
        format!("{}h {}m", s / 3600, (s % 3600) / 60)
    } else {
        format!("{}d", s / 86400)
    };
    if past {
        format!("{out} ago")
    } else {
        format!("in {out}")
    }
}

/// aiacct.py:182 `_fmt_iso`.
// ponytail: only RFC 3339 stamps (what the vault writes) convert; anything
// else is passed through as-is.
pub fn fmt_iso(v: Option<&str>, now: f64) -> String {
    let Some(s) = v.filter(|s| !s.is_empty()) else {
        return "unknown".into();
    };
    match time::OffsetDateTime::parse(s, &time::format_description::well_known::Rfc3339) {
        Ok(d) => fmt_time(
            Some(d.unix_timestamp() as f64 + f64::from(d.nanosecond()) / 1e9),
            now,
        ),
        Err(_) => s.to_string(),
    }
}

/// aiacct.py:300 `_table`.
pub fn table(rows: &[Vec<String>], headers: &[&str]) -> String {
    let mut w: Vec<usize> = headers.iter().map(|h| h.chars().count()).collect();
    for r in rows {
        for (i, c) in r.iter().enumerate() {
            w[i] = w[i].max(c.chars().count());
        }
    }
    let pad = |s: &str, n: usize| format!("{s}{}", " ".repeat(n.saturating_sub(s.chars().count())));
    let line = |cells: Vec<String>| cells.join("  ").trim_end().to_string();
    let mut out = vec![line(
        headers
            .iter()
            .enumerate()
            .map(|(i, h)| pad(h, w[i]))
            .collect(),
    )];
    out.push(
        w.iter()
            .map(|n| "-".repeat(*n))
            .collect::<Vec<_>>()
            .join("  "),
    );
    for r in rows {
        out.push(line(
            r.iter().enumerate().map(|(i, c)| pad(c, w[i])).collect(),
        ));
    }
    out.join("\n")
}
