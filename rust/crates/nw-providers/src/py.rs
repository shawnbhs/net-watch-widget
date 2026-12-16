//! Python-semantics helpers. aiproviders.py leans on Python truthiness,
//! `float()`, `str()`, `json.dumps` and `datetime.fromisoformat`; the port
//! reproduces exactly the parts the adapters observe so every vendor shape
//! maps the same way. Nothing here ever formats a credential.

use serde_json::{Map, Number, Value};
use time::{Date, Month, PrimitiveDateTime, Time, UtcOffset};

/// A Python `dict` with JSON values, insertion-ordered (serde_json `preserve_order`).
pub type Dict = Map<String, Value>;

/// `Err` carries the Python exception TYPE NAME an adapter would have raised;
/// the dispatcher turns it into `adapter error (<Type>)` (aiproviders.py:1976-1979).
pub(crate) type AdResult<T> = Result<T, &'static str>;

/// Python truthiness of a JSON value.
pub(crate) fn truthy(v: &Value) -> bool {
    match v {
        Value::Null => false,
        Value::Bool(b) => *b,
        Value::Number(n) => n.as_f64().is_none_or(|f| f != 0.0),
        Value::String(s) => !s.is_empty(),
        Value::Array(a) => !a.is_empty(),
        Value::Object(o) => !o.is_empty(),
    }
}

pub(crate) fn truthy_opt(v: Option<&Value>) -> bool {
    v.is_some_and(truthy)
}

/// `m.get(a, m.get(b))`: a key that is PRESENT wins even when it holds null.
pub(crate) fn get_dflt<'a>(m: &'a Dict, a: &str, b: &str) -> Option<&'a Value> {
    if m.contains_key(a) {
        m.get(a)
    } else {
        m.get(b)
    }
}

/// `(x or {})` followed by `.get(...)`: falsy -> empty, dict -> dict, any
/// other truthy value has no `.get` -> AttributeError in Python.
pub(crate) fn or_obj(v: Option<&Value>) -> AdResult<Option<&Dict>> {
    match v {
        Some(Value::Object(o)) => Ok(Some(o)),
        Some(x) if truthy(x) => Err("AttributeError"),
        _ => Ok(None),
    }
}

pub(crate) fn obj_get<'a>(m: Option<&'a Dict>, k: &str) -> Option<&'a Value> {
    m.and_then(|m| m.get(k))
}

/// Python `float(v)` for the JSON types it accepts (bool -> 0/1, numbers,
/// numeric strings with surrounding whitespace). Non-finite results are
/// refused (deviation: Python accepts "nan"/"inf" strings; see report).
pub(crate) fn py_float(v: &Value) -> Option<f64> {
    let f = match v {
        Value::Bool(b) => {
            if *b {
                1.0
            } else {
                0.0
            }
        }
        Value::Number(n) => n.as_f64()?,
        Value::String(s) => s.trim().parse::<f64>().ok()?,
        _ => return None,
    };
    f.is_finite().then_some(f)
}

/// aiproviders.py:1104-1116 `_num`: a float, or None for anything that is
/// not a plain number (bool and None excluded, numeric strings tolerated).
pub fn num(v: Option<&Value>) -> Option<f64> {
    match v {
        None | Some(Value::Null) | Some(Value::Bool(_)) => None,
        Some(x) => py_float(x),
    }
}

/// aiproviders.py:1119-1124 `_clamp_pct`: 0..100 or None.
pub fn clamp_pct(v: Option<&Value>) -> Option<f64> {
    num(v).map(|n| n.clamp(0.0, 100.0))
}

/// aiproviders.py:1127-1137 `_pct_of` over already-converted floats.
pub fn pct_of_f(used: Option<f64>, limit: Option<f64>) -> Option<f64> {
    let (u, l) = (used?, limit?);
    if l <= 0.0 {
        return None;
    }
    Some((u / l * 100.0).clamp(0.0, 100.0))
}

/// aiproviders.py:1127-1137 `_pct_of`: used/limit %, None when the limit is unusable.
pub fn pct_of(used: Option<&Value>, limit: Option<&Value>) -> Option<f64> {
    pct_of_f(num(used), num(limit))
}

/// f64 -> JSON number (null when not representable).
pub(crate) fn fv(f: f64) -> Value {
    Number::from_f64(f)
        .map(Value::Number)
        .unwrap_or(Value::Null)
}

pub(crate) fn ofv(f: Option<f64>) -> Value {
    f.map(fv).unwrap_or(Value::Null)
}

/// Python `round(x, 2)`: correctly rounded, ties-to-even on the exact binary
/// value — Rust's `{:.2}` uses the same exact algorithm.
pub(crate) fn round2(x: f64) -> f64 {
    format!("{x:.2}").parse().unwrap_or(x)
}

/// Python `repr(float)` (shortest round-trip, `.0` for integral values,
/// scientific outside 1e-4 <= |x| < 1e16).
pub(crate) fn py_float_repr(f: f64) -> String {
    if f.is_nan() {
        return "nan".into();
    }
    if f.is_infinite() {
        return if f > 0.0 { "inf".into() } else { "-inf".into() };
    }
    let sci = format!("{f:e}");
    let (mant, exp) = sci.split_once('e').unwrap_or((sci.as_str(), "0"));
    let e: i32 = exp.parse().unwrap_or(0);
    let (neg, mant) = match mant.strip_prefix('-') {
        Some(m) => (true, m),
        None => (false, mant),
    };
    let digits: String = mant.chars().filter(|c| *c != '.').collect();
    let sign = if neg { "-" } else { "" };
    if (-4..16).contains(&e) {
        let n = digits.len() as i32;
        if e >= n - 1 {
            format!("{sign}{digits}{}.0", "0".repeat((e - (n - 1)) as usize))
        } else if e >= 0 {
            let (a, b) = digits.split_at((e + 1) as usize);
            format!("{sign}{a}.{b}")
        } else {
            format!("{sign}0.{}{digits}", "0".repeat((-e - 1) as usize))
        }
    } else {
        let (a, b) = digits.split_at(1);
        let m = if b.is_empty() {
            a.to_string()
        } else {
            format!("{a}.{b}")
        };
        let es = if e < 0 { '-' } else { '+' };
        format!("{sign}{m}e{es}{:02}", e.abs())
    }
}

fn py_str_repr(s: &str) -> String {
    let q = if s.contains('\'') && !s.contains('"') {
        '"'
    } else {
        '\''
    };
    let mut out = String::with_capacity(s.len() + 2);
    out.push(q);
    for c in s.chars() {
        match c {
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c == q => {
                out.push('\\');
                out.push(c);
            }
            c if (c as u32) < 0x20 || c as u32 == 0x7f => {
                out.push_str(&format!("\\x{:02x}", c as u32))
            }
            c => out.push(c),
        }
    }
    out.push(q);
    out
}

fn py_repr(v: &Value) -> String {
    match v {
        Value::String(s) => py_str_repr(s),
        Value::Array(a) => format!("[{}]", a.iter().map(py_repr).collect::<Vec<_>>().join(", ")),
        Value::Object(o) => format!(
            "{{{}}}",
            o.iter()
                .map(|(k, v)| format!("{}: {}", py_str_repr(k), py_repr(v)))
                .collect::<Vec<_>>()
                .join(", ")
        ),
        other => py_str(other),
    }
}

/// Python `str(v)` / `"%s" % v` for a JSON value.
pub(crate) fn py_str(v: &Value) -> String {
    match v {
        Value::Null => "None".into(),
        Value::Bool(true) => "True".into(),
        Value::Bool(false) => "False".into(),
        Value::Number(n) => {
            if n.is_f64() {
                py_float_repr(n.as_f64().unwrap_or(0.0))
            } else {
                n.to_string()
            }
        }
        Value::String(s) => s.clone(),
        other => py_repr(other),
    }
}

fn dumps_str(s: &str, out: &mut String) {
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
            ' '..='~' => out.push(c),
            c => {
                let mut buf = [0u16; 2];
                for u in c.encode_utf16(&mut buf) {
                    out.push_str(&format!("\\u{u:04x}"));
                }
            }
        }
    }
    out.push('"');
}

fn dumps_into(v: &Value, out: &mut String) {
    match v {
        Value::Null => out.push_str("null"),
        Value::Bool(b) => out.push_str(if *b { "true" } else { "false" }),
        Value::Number(n) => {
            if n.is_f64() {
                out.push_str(&py_float_repr(n.as_f64().unwrap_or(0.0)))
            } else {
                out.push_str(&n.to_string())
            }
        }
        Value::String(s) => dumps_str(s, out),
        Value::Array(a) => {
            out.push('[');
            for (i, x) in a.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                dumps_into(x, out);
            }
            out.push(']');
        }
        Value::Object(o) => {
            out.push('{');
            for (i, (k, x)) in o.iter().enumerate() {
                if i > 0 {
                    out.push_str(", ");
                }
                dumps_str(k, out);
                out.push_str(": ");
                dumps_into(x, out);
            }
            out.push('}');
        }
    }
}

/// `json.dumps(v).encode()` with Python's default separators and
/// `ensure_ascii=True`, so request bodies are byte-identical to the widget's.
pub(crate) fn py_dumps(v: &Value) -> Vec<u8> {
    let mut s = String::new();
    dumps_into(v, &mut s);
    s.into_bytes()
}

fn pct_encode(s: &str, safe: &str, plus: bool) -> String {
    let mut out = String::new();
    for b in s.bytes() {
        let c = b as char;
        if b.is_ascii_alphanumeric() || "_.-~".contains(c) || (b.is_ascii() && safe.contains(c)) {
            out.push(c);
        } else if plus && b == b' ' {
            out.push('+');
        } else {
            out.push_str(&format!("%{b:02X}"));
        }
    }
    out
}

/// `urllib.parse.quote(s)` (safe='/').
pub(crate) fn quote(s: &str) -> String {
    pct_encode(s, "/", false)
}

/// `urllib.parse.urlencode({k: v})` for one pair (quote_plus, safe='').
pub(crate) fn urlencode1(k: &str, v: &str) -> String {
    format!("{}={}", pct_encode(k, "", true), pct_encode(v, "", true))
}

/// `os.path.normcase`: Windows lowercases and turns `/` into `\`.
pub(crate) fn normcase(s: &str) -> String {
    if cfg!(windows) {
        s.to_lowercase().replace('/', "\\")
    } else {
        s.to_string()
    }
}

/// `base64.urlsafe_b64decode` in non-validating mode: characters outside the
/// alphabet are discarded, trailing bits tolerated.
pub(crate) fn b64_lenient(seg: &str) -> Option<Vec<u8>> {
    use base64::Engine;
    use base64::engine::{DecodePaddingMode, GeneralPurpose, GeneralPurposeConfig};
    let filtered: String = seg
        .chars()
        .filter_map(|c| match c {
            '-' => Some('+'),
            '_' => Some('/'),
            c if c.is_ascii_alphanumeric() || c == '+' || c == '/' => Some(c),
            _ => None,
        })
        .collect();
    let cfg = GeneralPurposeConfig::new()
        .with_decode_allow_trailing_bits(true)
        .with_decode_padding_mode(DecodePaddingMode::Indifferent);
    GeneralPurpose::new(&base64::alphabet::STANDARD, cfg)
        .decode(filtered)
        .ok()
}

// ------------------------------------------------------------ ISO 8601

pub(crate) struct IsoParsed {
    pub dt: PrimitiveDateTime,
    pub offset: Option<UtcOffset>,
}

fn digits_u32(s: &str) -> Option<u32> {
    if s.is_empty() || !s.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    s.parse().ok()
}

/// `datetime.date.fromisoformat` for `YYYY-MM-DD` / `YYYYMMDD`.
pub(crate) fn parse_iso_date(s: &str) -> Option<Date> {
    if !s.is_ascii() {
        return None;
    }
    let (y, m, d) = match s.len() {
        10 if &s[4..5] == "-" && &s[7..8] == "-" => (&s[0..4], &s[5..7], &s[8..10]),
        8 => (&s[0..4], &s[4..6], &s[6..8]),
        _ => return None,
    };
    let (y, m, d) = (digits_u32(y)?, digits_u32(m)?, digits_u32(d)?);
    if y < 1 {
        return None;
    }
    Date::from_calendar_date(
        y as i32,
        Month::try_from(u8::try_from(m).ok()?).ok()?,
        u8::try_from(d).ok()?,
    )
    .ok()
}

fn split_hms(s: &str) -> Option<(u32, u32, u32, usize)> {
    // returns h, m, s, number of components present
    if s.contains(':') {
        let parts: Vec<&str> = s.split(':').collect();
        if parts.len() > 3 || parts.iter().any(|p| p.len() != 2) {
            return None;
        }
        let v: Vec<u32> = parts.iter().map(|p| digits_u32(p)).collect::<Option<_>>()?;
        Some((
            v[0],
            *v.get(1).unwrap_or(&0),
            *v.get(2).unwrap_or(&0),
            v.len(),
        ))
    } else {
        match s.len() {
            2 => Some((digits_u32(s)?, 0, 0, 1)),
            4 => Some((digits_u32(&s[0..2])?, digits_u32(&s[2..4])?, 0, 2)),
            6 => Some((
                digits_u32(&s[0..2])?,
                digits_u32(&s[2..4])?,
                digits_u32(&s[4..6])?,
                3,
            )),
            _ => None,
        }
    }
}

fn split_frac(s: &str) -> Option<(&str, u32)> {
    match s.find(['.', ',']) {
        None => Some((s, 0)),
        Some(i) => {
            let f = &s[i + 1..];
            if f.is_empty() || !f.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let mut six: String = f.chars().take(6).collect();
            while six.len() < 6 {
                six.push('0');
            }
            Some((&s[..i], six.parse().ok()?))
        }
    }
}

fn parse_time(s: &str) -> Option<Time> {
    if !s.is_ascii() {
        return None;
    }
    let (main, micro) = split_frac(s)?;
    let (h, m, sec, n) = split_hms(main)?;
    if micro != 0 && n < 3 && s.contains(['.', ',']) {
        return None;
    }
    Time::from_hms_micro(
        u8::try_from(h).ok()?,
        u8::try_from(m).ok()?,
        u8::try_from(sec).ok()?,
        micro,
    )
    .ok()
}

fn parse_offset(z: &str) -> Option<UtcOffset> {
    if !z.is_ascii() || z.len() < 3 {
        return None;
    }
    let neg = match &z[0..1] {
        "+" => false,
        "-" => true,
        _ => return None,
    };
    let (main, micro) = split_frac(&z[1..])?;
    if micro != 0 {
        return None;
    }
    let (h, m, s, _) = split_hms(main)?;
    if h >= 24 || m >= 60 || s >= 60 {
        return None;
    }
    let (h, m, s) = (h as i8, m as i8, s as i8);
    if neg {
        UtcOffset::from_hms(-h, -m, -s).ok()
    } else {
        UtcOffset::from_hms(h, m, s).ok()
    }
}

/// `datetime.datetime.fromisoformat` (3.11 grammar, the subset vendors send):
/// date, any single-char separator, `HH[:MM[:SS[.f+]]]` or compact, optional
/// `Z` / `±HH[:MM[:SS]]` offset.
pub(crate) fn parse_iso_datetime(s: &str) -> Option<IsoParsed> {
    let b = s.as_bytes();
    let (date, rest) = if b.len() >= 10 && b[4] == b'-' && s.is_char_boundary(10) {
        (parse_iso_date(&s[..10])?, &s[10..])
    } else if b.len() >= 8 && s.is_char_boundary(8) {
        (parse_iso_date(&s[..8])?, &s[8..])
    } else {
        return None;
    };
    if rest.is_empty() {
        return Some(IsoParsed {
            dt: date.midnight(),
            offset: None,
        });
    }
    let sep = rest.chars().next()?;
    let tpart = &rest[sep.len_utf8()..];
    let (tstr, tz) = match tpart.find(['Z', '+', '-']) {
        Some(i) => (&tpart[..i], Some(&tpart[i..])),
        None => (tpart, None),
    };
    let time = parse_time(tstr)?;
    let offset = match tz {
        None => None,
        Some("Z") => Some(UtcOffset::UTC),
        Some(z) => Some(parse_offset(z)?),
    };
    Some(IsoParsed {
        dt: PrimitiveDateTime::new(date, time),
        offset,
    })
}

pub(crate) fn unix_of(dt: PrimitiveDateTime, off: UtcOffset) -> f64 {
    dt.assume_offset(off).unix_timestamp_nanos() as f64 / 1e9
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn float_repr_matches_python() {
        for (f, want) in [
            (1.0, "1.0"),
            (1800000000.0, "1800000000.0"),
            (0.5, "0.5"),
            (1e16, "1e+16"),
            (1.5e-5, "1.5e-05"),
            (0.0001, "0.0001"),
            (-0.0, "-0.0"),
            (123.456, "123.456"),
            (1234567890123456.0, "1234567890123456.0"),
        ] {
            assert_eq!(py_float_repr(f), want, "{f}");
        }
    }

    #[test]
    fn dumps_matches_python() {
        let v = json!({"a": "x\u{e9}\u{1F600}\"", "b": [1, 2.0, null, true], "c": {}});
        assert_eq!(
            String::from_utf8(py_dumps(&v)).unwrap(),
            r#"{"a": "x\u00e9\ud83d\ude00\"", "b": [1, 2.0, null, true], "c": {}}"#
        );
    }

    #[test]
    fn quoting_matches_urllib() {
        assert_eq!(
            urlencode1("account_id", "a&b=c d"),
            "account_id=a%26b%3Dc+d"
        );
        assert_eq!(quote("a|b /c"), "a%7Cb%20/c");
    }

    #[test]
    fn round2_ties_even_like_python() {
        assert_eq!(round2(0.125), 0.12);
        assert_eq!(round2(0.375), 0.38);
        assert_eq!(round2(2.675), 2.67);
        assert_eq!(round2(3.5), 3.5);
    }

    #[test]
    fn iso_parse_shapes() {
        let t = 1798761600.0;
        for s in [
            "2027-01-01T00:00:00Z",
            "2027-01-01T00:00:00.000Z",
            "2027-01-01T03:30:00+03:30",
            "20270101T000000+0000",
        ] {
            let p = parse_iso_datetime(s).unwrap();
            assert_eq!(unix_of(p.dt, p.offset.unwrap()), t, "{s}");
        }
        assert!(
            parse_iso_datetime("2027-01-01T00:00:00")
                .unwrap()
                .offset
                .is_none()
        );
        assert!(parse_iso_datetime("2027-13-01T00:00:00Z").is_none());
        assert!(parse_iso_datetime("2027-02-30").is_none());
        assert!(parse_iso_datetime("not a date").is_none());
    }

    #[test]
    fn num_and_pct_helpers() {
        assert_eq!(num(Some(&json!(" 12 "))), Some(12.0));
        assert_eq!(num(Some(&json!(true))), None);
        assert_eq!(num(Some(&json!("abc"))), None);
        assert_eq!(clamp_pct(Some(&json!(137))), Some(100.0));
        assert_eq!(clamp_pct(Some(&json!(-3))), Some(0.0));
        assert_eq!(pct_of(Some(&json!(5)), Some(&json!(0))), None);
        assert_eq!(pct_of(Some(&json!(120)), Some(&json!(500))), Some(24.0));
        assert!(truthy(&json!(0.5)) && !truthy(&json!(0)) && !truthy(&json!({})));
    }
}
