//! Python-compatible parsing used by aipolicy.py: `float()` on text,
//! `email.utils.parsedate_to_datetime` (CPython 3.11 `_parseaddr._parsedate_tz`),
//! `ntpath.expandvars`, and `parse_retry_after` (aipolicy.py:191-222).

/// Seconds the server may make us wait at most (aipolicy.py:81).
pub const RETRY_AFTER_MAX: f64 = 6.0 * 3600.0;

/// A Retry-After value as the caller has it (aipolicy.py:200-217 accepts
/// None/bool/bytes/int/float/str). `Invalid` stands for any other Python type
/// (bool, list, dict, object): always `None`.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum RetryAfter<'a> {
    Secs(f64),
    Text(&'a str),
    Bytes(&'a [u8]),
    Invalid,
}

impl<'a> RetryAfter<'a> {
    /// A JSON value from a provider row (`result.get("retry_after")`,
    /// core.py:4444). `null` is "no header" (`None`).
    pub fn from_json(v: &'a serde_json::Value) -> Option<Self> {
        match v {
            serde_json::Value::Null => None,
            serde_json::Value::Number(n) => Some(n.as_f64().map_or(Self::Invalid, Self::Secs)),
            serde_json::Value::String(s) => Some(Self::Text(s)),
            _ => Some(Self::Invalid),
        }
    }
}
impl From<f64> for RetryAfter<'_> {
    fn from(v: f64) -> Self {
        Self::Secs(v)
    }
}
impl From<i64> for RetryAfter<'_> {
    fn from(v: i64) -> Self {
        Self::Secs(v as f64)
    }
}
impl<'a> From<&'a str> for RetryAfter<'a> {
    fn from(v: &'a str) -> Self {
        Self::Text(v)
    }
}
impl<'a> From<&'a [u8]> for RetryAfter<'a> {
    fn from(v: &'a [u8]) -> Self {
        Self::Bytes(v)
    }
}

/// Seconds from a Retry-After value (seconds or HTTP-date), else `None`.
/// Zero, negative, past dates and anything unparsable are `None` (Anthropic
/// sends `Retry-After: 0` on a live 429); clamped to 6 h. aipolicy.py:191-222.
pub fn parse_retry_after(value: Option<RetryAfter<'_>>, now: f64) -> Option<f64> {
    let latin;
    let seconds = match value? {
        RetryAfter::Invalid => return None,
        RetryAfter::Secs(s) => finite(s),
        RetryAfter::Bytes(b) => {
            latin = b.iter().map(|&c| c as char).collect::<String>(); // decode("latin-1")
            text_seconds(&latin, now)?
        }
        RetryAfter::Text(t) => text_seconds(t, now)?,
    };
    let seconds = seconds?;
    if seconds <= 0.0 {
        return None;
    }
    Some(seconds.min(RETRY_AFTER_MAX))
}

/// aipolicy.py:207-217: `Some(None)` = parsed but not finite.
fn text_seconds(text: &str, now: f64) -> Option<Option<f64>> {
    let text = text.trim();
    if text.is_empty() || text.contains('_') {
        return None; // float() accepts "1_000"; HTTP does not
    }
    if let Some(s) = py_float(text).and_then(finite) {
        return Some(Some(s));
    }
    let when = parsedate_ts(text)?;
    Some(finite(when - now))
}

fn finite(v: f64) -> Option<f64> {
    v.is_finite().then_some(v)
}

/// Decimal digit value for ASCII, Arabic-Indic and Persian digits.
// ponytail: Python's float()/int() accept every Unicode Nd digit; only the
// three scripts a Net Watch user can type are mapped. Add more if ever needed.
fn digit_val(c: char) -> Option<u32> {
    match c {
        '0'..='9' => Some(c as u32 - '0' as u32),
        '\u{0660}'..='\u{0669}' => Some(c as u32 - 0x0660),
        '\u{06F0}'..='\u{06F9}' => Some(c as u32 - 0x06F0),
        _ => None,
    }
}

/// Map digits to ASCII and drop underscores that sit between two digits;
/// `None` for a misplaced underscore (Python's numeric literal rule).
fn normalize_digits(t: &str) -> Option<String> {
    let chars: Vec<char> = t.chars().collect();
    let mut out = String::with_capacity(t.len());
    for (i, &c) in chars.iter().enumerate() {
        if c == '_' {
            let prev = i
                .checked_sub(1)
                .and_then(|j| chars.get(j))
                .copied()
                .and_then(digit_val);
            let next = chars.get(i + 1).copied().and_then(digit_val);
            if prev.is_none() || next.is_none() {
                return None;
            }
            continue;
        }
        match digit_val(c) {
            Some(d) => out.push(char::from(b'0' + d as u8)),
            None => out.push(c),
        }
    }
    Some(out)
}

/// Python `float(str)`: surrounding whitespace allowed, `nan`/`inf`, and
/// `_` between digits. May return a non-finite value.
pub fn py_float(s: &str) -> Option<f64> {
    let t = s.trim();
    if t.is_empty() {
        return None;
    }
    normalize_digits(t)?.parse::<f64>().ok()
}

/// Python `int(str)` for the date tokens (no base prefixes).
fn py_int(s: &str) -> Option<i64> {
    let t = s.trim();
    let (neg, body) = match t.as_bytes().first() {
        Some(b'-') => (true, &t[1..]),
        Some(b'+') => (false, &t[1..]),
        _ => (false, t),
    };
    if body.is_empty() || body.starts_with('_') {
        return None;
    }
    let digits = normalize_digits(body)?;
    if !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let v: i64 = digits.parse().ok()?;
    Some(if neg { -v } else { v })
}

const MONTHS: [&str; 24] = [
    "jan",
    "feb",
    "mar",
    "apr",
    "may",
    "jun",
    "jul",
    "aug",
    "sep",
    "oct",
    "nov",
    "dec",
    "january",
    "february",
    "march",
    "april",
    "may",
    "june",
    "july",
    "august",
    "september",
    "october",
    "november",
    "december",
];
const DAYS: [&str; 7] = ["mon", "tue", "wed", "thu", "fri", "sat", "sun"];

fn tz_table(tz: &str) -> Option<i64> {
    Some(match tz {
        "UT" | "UTC" | "GMT" | "Z" => 0,
        "AST" => -400,
        "ADT" => -300,
        "EST" => -500,
        "EDT" => -400,
        "CST" => -600,
        "CDT" => -500,
        "MST" => -700,
        "MDT" => -600,
        "PST" => -800,
        "PDT" => -700,
        _ => return None,
    })
}

/// UNIX seconds of an RFC 2822 / HTTP date, `None` when Python's
/// `parsedate_to_datetime` would raise. A missing or `-0000` zone is GMT
/// (aipolicy.py:215-216). Port of CPython 3.11 email/_parseaddr.py:57-179
/// plus the datetime range checks of email/utils.py:313-321.
pub fn parsedate_ts(data: &str) -> Option<f64> {
    let mut data: Vec<String> = data.split_whitespace().map(str::to_string).collect();
    let first = data.first()?;
    if first.ends_with(',') || DAYS.contains(&first.to_lowercase().as_str()) {
        data.remove(0);
    } else if let Some(i) = first.rfind(',') {
        data[0] = first[i + 1..].to_string();
    }
    if data.len() == 3 {
        let stuff: Vec<String> = data[0].split('-').map(str::to_string).collect();
        if stuff.len() == 3 {
            data = stuff.into_iter().chain(data[1..].iter().cloned()).collect();
        }
    }
    if data.len() == 4 {
        let s = data[3].clone();
        let i = s.find('+').or_else(|| s.find('-'));
        match i {
            Some(i) if i > 0 => {
                data.truncate(3);
                data.push(s[..i].to_string());
                data.push(s[i..].to_string());
            }
            _ => data.push(String::new()),
        }
    }
    if data.len() < 5 {
        return None;
    }
    let [mut dd, mut mm, mut yy, mut tm, mut tz] = [
        data[0].clone(),
        data[1].clone(),
        data[2].clone(),
        data[3].clone(),
        data[4].clone(),
    ];
    if dd.is_empty() || mm.is_empty() || yy.is_empty() {
        return None;
    }
    mm = mm.to_lowercase();
    if !MONTHS.contains(&mm.as_str()) {
        (dd, mm) = (mm, dd.to_lowercase());
        if !MONTHS.contains(&mm.as_str()) {
            return None;
        }
    }
    let mut month = MONTHS.iter().position(|m| *m == mm)? as i64 + 1;
    if month > 12 {
        month -= 12;
    }
    if dd.ends_with(',') {
        dd.pop();
    }
    if yy.find(':').is_some_and(|i| i > 0) {
        std::mem::swap(&mut yy, &mut tm);
    }
    if yy.ends_with(',') {
        yy.pop();
        if yy.is_empty() {
            return None;
        }
    }
    let lead_digit = yy.chars().next().is_some_and(|c| digit_val(c).is_some());
    if yy.is_empty() {
        return None; // Python IndexError -> parse_retry_after returns None
    }
    if !lead_digit {
        std::mem::swap(&mut yy, &mut tz);
    }
    if tm.is_empty() {
        return None;
    }
    if tm.ends_with(',') {
        tm.pop();
    }
    let parts: Vec<&str> = tm.split(':').collect();
    let (thh, tmm, tss) = match parts.len() {
        2 => (parts[0].to_string(), parts[1].to_string(), "0".to_string()),
        3 => (
            parts[0].to_string(),
            parts[1].to_string(),
            parts[2].to_string(),
        ),
        1 if parts[0].contains('.') => {
            let p: Vec<&str> = parts[0].split('.').collect();
            match p.len() {
                2 => (p[0].to_string(), p[1].to_string(), "0".to_string()),
                3 => (p[0].to_string(), p[1].to_string(), p[2].to_string()),
                _ => return None,
            }
        }
        _ => return None,
    };
    let mut year = py_int(&yy)?;
    let day = py_int(&dd)?;
    let (hour, minute, second) = (py_int(&thh)?, py_int(&tmm)?, py_int(&tss)?);
    if year < 100 {
        year += if year > 68 { 1900 } else { 2000 };
    }
    let tz = tz.to_uppercase();
    let mut offset = tz_table(&tz).or_else(|| py_int(&tz));
    if offset == Some(0) && tz.starts_with('-') {
        offset = None;
    }
    let offset = match offset {
        Some(o) if o != 0 => {
            let (sign, a) = if o < 0 { (-1, -o) } else { (1, o) };
            sign * ((a / 100) * 3600 + (a % 100) * 60)
        }
        _ => 0, // None / 0: naive -> GMT
    };
    // datetime() and timezone() validity (ValueError -> None)
    let dim = days_in_month(year, month);
    if !(1..=9999).contains(&year)
        || !(1..=dim).contains(&day)
        || !(0..24).contains(&hour)
        || !(0..60).contains(&minute)
        || !(0..60).contains(&second)
        || offset.abs() >= 86_400
    {
        return None;
    }
    let days = days_from_civil(year, month, day);
    Some((days * 86_400 + hour * 3600 + minute * 60 + second - offset) as f64)
}

fn days_in_month(y: i64, m: i64) -> i64 {
    match m {
        2 if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// Days since 1970-01-01 (Howard Hinnant's algorithm).
fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// `ntpath.expandvars` (CPython 3.11): `%VAR%`, `%%`, `$VAR`, `${VAR}`,
/// `$$`, no expansion inside single quotes, unknown vars left verbatim.
pub fn nt_expandvars(path: &str, var: impl Fn(&str) -> Option<String>) -> String {
    if !path.contains('$') && !path.contains('%') {
        return path.to_string();
    }
    let p: Vec<char> = path.chars().collect();
    let tail = |from: usize| -> String {
        p.get(from..)
            .map(|s| s.iter().collect())
            .unwrap_or_default()
    };
    let find = |from: usize, ch: char| {
        p.get(from..)
            .and_then(|s| s.iter().position(|&c| c == ch))
            .map(|i| i + from)
    };
    let varchar = |c: char| c.is_ascii_alphanumeric() || c == '_' || c == '-';
    let mut res = String::with_capacity(path.len());
    let mut i = 0;
    while i < p.len() {
        let c = p[i];
        match c {
            '\'' => match find(i + 1, '\'') {
                Some(j) => {
                    res.extend(&p[i..=j]);
                    i = j;
                }
                None => {
                    res.push_str(&tail(i));
                    i = p.len();
                }
            },
            '%' if p.get(i + 1) == Some(&'%') => {
                res.push('%');
                i += 1;
            }
            '%' => match find(i + 1, '%') {
                Some(j) => {
                    let name: String = p[i + 1..j].iter().collect();
                    res.push_str(&var(&name).unwrap_or_else(|| format!("%{name}%")));
                    i = j;
                }
                None => {
                    res.push_str(&tail(i));
                    i = p.len();
                }
            },
            '$' if p.get(i + 1) == Some(&'$') => {
                res.push('$');
                i += 1;
            }
            '$' if p.get(i + 1) == Some(&'{') => match find(i + 2, '}') {
                Some(j) => {
                    let name: String = p[i + 2..j].iter().collect();
                    res.push_str(&var(&name).unwrap_or_else(|| format!("${{{name}}}")));
                    i = j;
                }
                None => {
                    res.push_str(&tail(i));
                    i = p.len();
                }
            },
            '$' => {
                let mut j = i + 1;
                while p.get(j).is_some_and(|&c| varchar(c)) {
                    j += 1;
                }
                let name: String = p[i + 1..j].iter().collect();
                let value = if name.is_empty() { None } else { var(&name) };
                res.push_str(&value.unwrap_or_else(|| format!("${name}")));
                i = j - 1;
            }
            _ => res.push(c),
        }
        i += 1;
    }
    res
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn py_float_rules() {
        assert_eq!(py_float(" 120 "), Some(120.0));
        assert_eq!(py_float("1_000"), Some(1000.0));
        assert_eq!(py_float("1__0"), None);
        assert_eq!(py_float("_1"), None);
        assert_eq!(py_float("0x3c"), None);
        assert_eq!(py_float("60s"), None);
        assert_eq!(py_float("۶۰"), Some(60.0));
        assert!(py_float("1e400").is_some_and(f64::is_infinite));
        assert!(py_float("NaN").is_some_and(f64::is_nan));
    }

    #[test]
    fn parsedate_matches_python() {
        // python: email.utils.parsedate_to_datetime(...).timestamp()
        assert_eq!(
            parsedate_ts("Fri, 15 Jan 2027 08:05:00 GMT"),
            Some(1_800_000_300.0)
        );
        assert_eq!(
            parsedate_ts("15 Jan 2027 08:05:00 +0130"),
            Some(1_799_994_900.0)
        );
        assert_eq!(
            parsedate_ts("Friday, 15-Jan-27 08:05:00 GMT"),
            Some(1_800_000_300.0)
        );
        assert_eq!(
            parsedate_ts("Fri, 15 Jan 2027 08:05:00 -0000"),
            Some(1_800_000_300.0)
        );
        assert_eq!(
            parsedate_ts("Fri, 31 Dec 9999 23:59:59 GMT"),
            Some(253_402_300_799.0)
        );
        assert_eq!(parsedate_ts("Mon, 99 Foo 2026"), None);
        assert_eq!(parsedate_ts("Mon, 30 Feb 2026 00:00:00 GMT"), None);
        assert_eq!(parsedate_ts("Mon, 1 Feb 2026 00:00:00 +9999"), None);
        assert_eq!(parsedate_ts("soon"), None);
    }

    #[test]
    fn expandvars_matches_ntpath() {
        let v = |k: &str| (k == "X").then(|| "xx".to_string());
        assert_eq!(
            nt_expandvars("$X/a/${X}/%X%/$$/%%/$NOPE/'$X'", v),
            "xx/a/xx/xx/$/%/$NOPE/'$X'"
        );
        assert_eq!(nt_expandvars("a$/b${X", v), "a$/b${X");
    }
}
