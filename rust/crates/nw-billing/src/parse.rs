//! Pure billing-date parser (billing.js:73-148). Never infers a date and
//! never attaches one without a verified identity.

use serde_json::{Map, Value, json};

use crate::providers::{MAX_AGE_MS, provider};
use nw_shelllogic::validate::{js_is_ws, js_len, js_number_to_string, js_trim};

/// billing.js:38-39 `RENEW_LABELS`.
const RENEW_LABELS: [&str; 6] = [
    "next billing date",
    "next payment date",
    "next charge date",
    "renews on",
    "renewal date",
    "next renewal date",
];
/// billing.js:40-41 `END_LABELS`.
const END_LABELS: [&str; 6] = [
    "paid plan ends on",
    "plan ends on",
    "subscription ends on",
    "access ends on",
    "ends on",
    "expires on",
];
/// billing.js:42-43.
const MONTHS: [&str; 12] = [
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

/// A parsed date: an instant (ms) or a calendar day.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ParsedDate {
    At(i64),
    Day(i32, u32, u32),
}

/// Days since 1970-01-01 (Howard Hinnant's `days_from_civil`).
fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (i64::from(m) + 9) % 12;
    let doy = (153 * mp + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// Inverse of [`days_from_civil`].
fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (
        if m <= 2 {
            yoe + era * 400 + 1
        } else {
            yoe + era * 400
        },
        m,
        d,
    )
}

fn days_in_month(y: i32, m: u32) -> u32 {
    match m {
        2 if (y % 4 == 0 && y % 100 != 0) || y % 400 == 0 => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        _ => 31,
    }
}

/// billing.js:75-80 `realDay`. `Date.UTC` maps years 0-99 to 1900-1999, so
/// such a year never round-trips: no day.
fn real_day(y: i32, m: u32, d: u32) -> Option<ParsedDate> {
    ((100..=275_760).contains(&y) && (1..=12).contains(&m) && d >= 1 && d <= days_in_month(y, m))
        .then_some(ParsedDate::Day(y, m, d))
}

fn digits(s: &str, n: usize) -> Option<u32> {
    (s.len() == n && s.bytes().all(|b| b.is_ascii_digit()))
        .then(|| s.parse().ok())
        .flatten()
}

/// `^(\d{4})-(\d{2})-(\d{2})$` → (y, m, d) without range checks.
fn ymd(s: &str) -> Option<(i32, u32, u32)> {
    let mut it = s.split('-');
    let (y, m, d) = (it.next()?, it.next()?, it.next()?);
    if it.next().is_some() {
        return None;
    }
    Some((digits(y, 4)? as i32, digits(m, 2)?, digits(d, 2)?))
}

/// billing.js:88-92: zoned ISO instant, then `Date.parse` on it (ranges:
/// hour 0-24 with 24 only at :00:00.000, minute/second 0-59, offset
/// hh 0-23 mm 0-59, fraction truncated to ms).
fn iso_instant(s: &str) -> Option<i64> {
    let (date, time) = s.split_once('T')?;
    let (y, mo, d) = ymd(date)?;
    real_day(y, mo, d)?;
    let (clock, off_ms) = if let Some(c) = time.strip_suffix('Z') {
        (c, 0)
    } else {
        let at = time.len().checked_sub(6)?;
        let (c, off) = time.split_at(at);
        let sign = match off.as_bytes().first()? {
            b'+' => 1,
            b'-' => -1,
            _ => return None,
        };
        let (oh, om) = off.get(1..)?.split_once(':')?;
        let (oh, om) = (digits(oh, 2)?, digits(om, 2)?);
        if oh > 23 || om > 59 {
            return None;
        }
        (c, sign * i64::from(oh * 60 + om) * 60_000)
    };
    let mut parts = clock.splitn(3, ':');
    let h = digits(parts.next()?, 2)?;
    let mi = digits(parts.next()?, 2)?;
    let (sec, ms, frac_zero) = match parts.next() {
        None => (0, 0, true),
        Some(rest) => {
            let (sec, frac, zero) = match rest.split_once('.') {
                Some((s, f)) => {
                    if f.is_empty() || !f.bytes().all(|b| b.is_ascii_digit()) {
                        return None;
                    }
                    let f3 = format!("{f:0<3}");
                    (
                        s,
                        f3.get(..3)?.parse::<u32>().ok()?,
                        f.bytes().all(|b| b == b'0'),
                    )
                }
                None => (rest, 0, true),
            };
            (digits(sec, 2)?, frac, zero)
        }
    };
    // V8: 24:00 only with every fraction digit zero (`24:00:00.0001` is NaN).
    if h > 24 || mi > 59 || sec > 59 || (h == 24 && (mi, sec, frac_zero) != (0, 0, true)) {
        return None;
    }
    let day_ms = days_from_civil(i64::from(y), mo, d) * 86_400_000;
    Some(
        day_ms
            + i64::from(h) * 3_600_000
            + i64::from(mi) * 60_000
            + i64::from(sec) * 1000
            + i64::from(ms)
            - off_ms,
    )
}

/// billing.js:84-101 `parseDate`: zoned ISO instant, ISO day, or an
/// unambiguous English month-name day. Anything else is `None`.
pub fn parse_date(v: &Value) -> Option<ParsedDate> {
    let raw = v.as_str()?;
    if js_len(raw) > 40 {
        return None;
    }
    let s = js_trim(raw);
    if let Some((y, m, d)) = ymd(s) {
        return real_day(y, m, d);
    }
    if s.contains('T') {
        return iso_instant(s).map(ParsedDate::At);
    }
    let low = s.to_lowercase();
    let (mon, d, y) = month_first(&low).or_else(|| day_first(&low))?;
    let idx = MONTHS.iter().position(|m| *m == mon)?;
    real_day(y.parse().ok()?, idx as u32 + 1, d.parse().ok()?)
}

fn day_digits(s: &str) -> bool {
    (1..=2).contains(&s.len()) && s.bytes().all(|b| b.is_ascii_digit())
}
fn letters(s: &str) -> bool {
    !s.is_empty() && s.bytes().all(|b| b.is_ascii_lowercase())
}

/// `^([a-z]+) (\d{1,2}), (\d{4})$`
fn month_first(s: &str) -> Option<(&str, &str, &str)> {
    let (mon, rest) = s.split_once(' ')?;
    let (d, y) = rest.split_once(", ")?;
    (letters(mon) && day_digits(d) && digits(y, 4).is_some()).then_some((mon, d, y))
}

/// `^(\d{1,2}) ([a-z]+),? (\d{4})$`
fn day_first(s: &str) -> Option<(&str, &str, &str)> {
    let (d, rest) = s.split_once(' ')?;
    let (mon, y) = rest.split_once(' ')?;
    let mon = mon.strip_suffix(',').unwrap_or(mon);
    (day_digits(d) && letters(mon) && digits(y, 4).is_some()).then_some((mon, d, y))
}

/// billing.js:103 `pick`: first value that is neither missing nor `null`.
fn pick<'a>(p: &'a Value, keys: [&str; 2]) -> Option<&'a Value> {
    keys.iter().filter_map(|k| p.get(*k)).find(|v| !v.is_null())
}

/// JS `String(v)` for JSON values.
fn js_string(v: &Value) -> String {
    match v {
        Value::Null => String::new(),
        Value::Bool(b) => b.to_string(),
        Value::Number(n) => n.as_f64().map(js_number_to_string).unwrap_or_default(),
        Value::String(s) => s.clone(),
        Value::Array(a) => a
            .iter()
            .map(|x| {
                if x.is_null() {
                    String::new()
                } else {
                    js_string(x)
                }
            })
            .collect::<Vec<_>>()
            .join(","),
        Value::Object(_) => "[object Object]".into(),
    }
}

struct Candidate<'a> {
    event: &'static str,
    value: &'a Value,
    source: &'static str,
    zoned_only: bool,
}

/// billing.js:105-111 `claudeCandidate`.
fn claude_candidate(p: &Value) -> Option<Candidate<'_>> {
    if let Some(end) = pick(p, ["plan_ending_at", "plan_ending_before"]) {
        return Some(Candidate {
            event: "ends",
            value: end,
            source: "claude.subscription_details.plan_ending",
            zoned_only: false,
        });
    }
    let next = pick(p, ["next_charge_at", "next_charge_date"])?;
    let status = p.get("status").map(js_string).unwrap_or_default();
    if status.to_lowercase().contains("cancel") {
        return None;
    }
    Some(Candidate {
        event: "renews",
        value: next,
        source: "claude.subscription_details.next_charge",
        zoned_only: false,
    })
}

/// billing.js:113-116 `cursorCandidate`.
fn cursor_candidate(p: &Value) -> Option<Candidate<'_>> {
    let v = p.get("planInfo")?.get("billingCycleEnd")?;
    Some(Candidate {
        event: "period_end",
        value: v,
        source: "cursor.GetPlanInfo.planInfo.billingCycleEnd",
        zoned_only: true,
    })
}

/// billing.js:118 `normLabel`.
fn norm_label(v: Option<&Value>) -> String {
    let Some(s) = v.and_then(Value::as_str) else {
        return String::new();
    };
    let collapsed = s
        .split(js_is_ws)
        .filter(|w| !w.is_empty())
        .collect::<Vec<_>>();
    let joined = collapsed.join(" ");
    joined.strip_suffix(':').unwrap_or(&joined).to_lowercase()
}

/// billing.js:120-129 `domCandidate`: exactly one renew/end label row.
fn dom_candidate(p: &Value) -> Option<Candidate<'_>> {
    let rows = p.get("rows").and_then(Value::as_array)?;
    let mut hits = rows.iter().filter_map(|r| {
        let label = norm_label(r.get("label"));
        let event = if RENEW_LABELS.contains(&label.as_str()) {
            "renews"
        } else if END_LABELS.contains(&label.as_str()) {
            "ends"
        } else {
            return None;
        };
        Some((event, r.get("value").unwrap_or(&Value::Null)))
    });
    let (event, value) = hits.next()?;
    if hits.next().is_some() {
        return None;
    }
    Some(Candidate {
        event,
        value,
        source: "billing_page.label",
        zoned_only: false,
    })
}

/// billing.js:133-135 `unknown`.
pub fn unknown(provider: &str, account_id: &str, reason: &str) -> Value {
    json!({"status":"unknown","provider":provider,"accountId":account_id,"event":null,"at":null,
           "day":null,"precision":null,"source":null,"reason":reason})
}

/// JS number for an f64 that is integral when possible.
fn num(n: f64) -> Value {
    if n.fract() == 0.0 && n.abs() < 9.0e15 {
        json!(n as i64)
    } else {
        json!(n)
    }
}

/// Inputs of billing.js:140 `parseBilling`.
pub struct BillingInput<'a> {
    pub provider: &'a str,
    pub account_id: &'a str,
    pub payload: Option<&'a Value>,
    pub identity: Option<&'a str>,
    pub expected_identity: Option<&'a str>,
    pub observed_at: f64,
    pub now: f64,
}

/// billing.js:137 `normId`.
fn norm_id(s: Option<&str>) -> String {
    s.map(|s| js_trim(s).to_lowercase()).unwrap_or_default()
}

/// billing.js:140-157 `parseBilling`.
pub fn parse_billing(i: &BillingInput) -> Value {
    let fail = |reason| unknown(i.provider, i.account_id, reason);
    let candidate: fn(&Value) -> Option<Candidate<'_>> = match provider(i.provider) {
        Some(p) if p.key == "claude" => claude_candidate,
        Some(p) if p.key == "cursor" => cursor_candidate,
        Some(_) => dom_candidate,
        None => return fail("unsupported provider"),
    };
    let expected = norm_id(i.expected_identity);
    if expected.is_empty() || norm_id(i.identity) != expected {
        return fail("account identity not verified");
    }
    if !i.observed_at.is_finite()
        || !i.now.is_finite()
        || i.observed_at > i.now
        || i.now - i.observed_at > MAX_AGE_MS
    {
        return fail("stale or undated reading");
    }
    let Some(payload) = i.payload.filter(|p| p.is_object() || p.is_array()) else {
        return fail("no payload");
    };
    let c = candidate(payload);
    let d = c.as_ref().and_then(|c| parse_date(c.value));
    let (Some(c), Some(d)) = (c, d) else {
        return fail("no unambiguous billing date");
    };
    if c.zoned_only && !matches!(d, ParsedDate::At(_)) {
        return fail("no unambiguous billing date");
    }
    let (ty, tm, td) = civil_from_days((i.now / 86_400_000.0).floor() as i64);
    let past = match d {
        ParsedDate::At(at) => (at as f64) <= i.now,
        ParsedDate::Day(y, m, dd) => (i64::from(y), m, dd) < (ty, tm, td),
    };
    if past {
        return fail("date already past");
    }
    let (at, day, precision) = match d {
        ParsedDate::At(at) => (json!(at), Value::Null, "instant"),
        ParsedDate::Day(y, m, dd) => (Value::Null, json!(format!("{y}-{m:02}-{dd:02}")), "day"),
    };
    let mut o = Map::new();
    for (k, v) in [
        ("status", json!("ok")),
        ("provider", json!(i.provider)),
        ("accountId", json!(i.account_id)),
        ("event", json!(c.event)),
        ("at", at),
        ("day", day),
        ("precision", json!(precision)),
        ("source", json!(c.source)),
        ("observedAt", num(i.observed_at)),
        ("reason", Value::Null),
    ] {
        o.insert(k.into(), v);
    }
    Value::Object(o)
}

#[cfg(test)]
mod tests {
    use super::*;

    const NOW: f64 = 1_794_830_400_000.0; // 2026-11-16T12:00:00Z

    fn base<'a>(p: &'a str, payload: &'a Value) -> BillingInput<'a> {
        BillingInput {
            provider: p,
            account_id: "local-1",
            payload: Some(payload),
            identity: Some("person@example.test"),
            expected_identity: Some("person@example.test"),
            observed_at: NOW,
            now: NOW,
        }
    }
    fn parse(payload: Value) -> Value {
        parse_billing(&base("claude", &payload))
    }

    #[test]
    fn claude_regression_rows() {
        // billing_regression.mjs:18-21
        let r = parse(json!({"next_charge_at":"2026-12-16T12:00:00Z"}));
        assert_eq!(
            r,
            json!({"status":"ok","provider":"claude","accountId":"local-1","event":"renews",
                   "at":1_797_422_400_000_i64,"day":null,"precision":"instant",
                   "source":"claude.subscription_details.next_charge",
                   "observedAt":1_794_830_400_000_i64,"reason":null})
        );
        assert_eq!(
            parse(
                json!({"next_charge_at":"2026-12-16T12:00:00Z","plan_ending_at":"2026-12-01T12:00:00Z"})
            )["event"],
            "ends"
        );
        let d = parse(json!({"next_charge_date":"2026-12-16"}));
        assert_eq!(d["precision"], "day");
        assert_eq!(d["at"], Value::Null);
        assert_eq!(d["day"], "2026-12-16");
        // status containing "cancel" drops the renewal
        assert_eq!(
            parse(json!({"next_charge_at":"2026-12-16T12:00:00Z","status":"Canceled"}))["status"],
            "unknown"
        );
        // pick skips null
        assert_eq!(
            parse(json!({"plan_ending_at":null,"next_charge_at":"2026-12-16T12:00:00Z"}))["event"],
            "renews"
        );
    }

    #[test]
    fn identity_and_age_fail_closed() {
        // billing_regression.mjs:22-24
        let p = json!({"next_charge_at":"2026-12-16T12:00:00Z"});
        let cases: [fn(&mut BillingInput); 5] = [
            |i| i.identity = Some(""),
            |i| i.expected_identity = Some(""),
            |i| i.identity = Some("other@example.test"),
            |i| i.observed_at = NOW - 86_400_001.0,
            |i| i.observed_at = NOW + 1.0,
        ];
        for f in cases {
            let mut i = base("claude", &p);
            f(&mut i);
            assert_eq!(parse_billing(&i)["status"], "unknown");
        }
        let mut i = base("claude", &p);
        i.identity = Some("  PERSON@example.TEST ");
        assert_eq!(parse_billing(&i)["status"], "ok");
        i.payload = None;
        assert_eq!(parse_billing(&i)["reason"], "no payload");
        i.provider = "codex";
        assert_eq!(parse_billing(&i)["reason"], "unsupported provider");
    }

    #[test]
    fn ambiguous_dates_are_unknown() {
        // billing_regression.mjs:25-28
        for date in [
            json!("2026-02-30"),
            json!("2026-12-16T12:00:00"),
            json!("<b>2026-12-16</b>"),
            json!("12/16/2026"),
            json!(1_797_422_400_i64),
        ] {
            assert_eq!(
                parse(json!({"next_charge_at": date}))["status"],
                "unknown",
                "{date}"
            );
        }
        assert_eq!(
            parse(json!({"quota_reset_date":"2026-12-16"}))["status"],
            "unknown"
        );
        assert_eq!(
            parse(json!({"next_charge_date":"2026-11-15"}))["reason"],
            "date already past"
        );
        assert_eq!(
            parse(json!({"next_charge_date":"2026-11-16"}))["status"],
            "ok"
        );
        assert_eq!(
            parse(json!({"next_charge_at":"2026-11-16T12:00:00Z"}))["reason"],
            "date already past"
        );
    }

    #[test]
    fn cursor_and_dom_providers() {
        // billing_regression.mjs:29-40
        let p = json!({"planInfo":{"billingCycleEnd":"2026-12-16T12:00:00Z"}});
        assert_eq!(parse_billing(&base("cursor", &p))["event"], "period_end");
        let p = json!({"billingCycleEnd":"2026-12-16"});
        assert_eq!(parse_billing(&base("cursor", &p))["status"], "unknown");
        let p = json!({"planInfo":{"billingCycleEnd":"2026-12-16"}});
        assert_eq!(parse_billing(&base("cursor", &p))["status"], "unknown");
        for prov in ["google", "replit", "copilot"] {
            let one = json!({"rows":[{"label":"Next billing date","value":"2026-12-16"}]});
            assert_eq!(parse_billing(&base(prov, &one))["event"], "renews");
            let end = json!({"rows":[{"label":"Paid plan ends on","value":"2026-12-16"}]});
            assert_eq!(parse_billing(&base(prov, &end))["event"], "ends");
            for label in [
                "Quota resets on",
                "Next billing date <script>",
                "Invoice date",
                "Renewal date for storage",
                "Token expires",
            ] {
                let p = json!({"rows":[{"label":label,"value":"2026-12-16"}]});
                assert_eq!(
                    parse_billing(&base(prov, &p))["status"],
                    "unknown",
                    "{label}"
                );
            }
            let two = json!({"rows":[{"label":"Next billing date","value":"2026-12-16"},
                                     {"label":"Renews on","value":"2027-01-01"}]});
            assert_eq!(parse_billing(&base(prov, &two))["status"], "unknown");
            let html = json!({"html":"<script>Next billing date: 2026-12-16</script>"});
            assert_eq!(parse_billing(&base(prov, &html))["status"], "unknown");
            let spaced =
                json!({"rows":[{"label":"  Renewal\n date: ","value":"December 16, 2026"}]});
            assert_eq!(parse_billing(&base(prov, &spaced))["day"], "2026-12-16");
        }
    }

    #[test]
    fn parse_date_matches_js_date_parse() {
        // Expected ms values from node `Date.parse` (2026-12-16).
        for (s, ms) in [
            ("2026-12-16T24:00Z", 1_797_465_600_000_i64),
            ("2026-12-16T24:00:00.000Z", 1_797_465_600_000),
            ("2026-12-16T12:00:00+23:59", 1_797_336_060_000),
            ("2026-12-16T12:00:00.123456Z", 1_797_422_400_123),
            ("2026-12-16T12:00:00.5Z", 1_797_422_400_500),
            ("2026-12-16T12:00:00.9999Z", 1_797_422_400_999),
            ("2026-12-16T12:00:00-00:00", 1_797_422_400_000),
        ] {
            assert_eq!(parse_date(&json!(s)), Some(ParsedDate::At(ms)), "{s}");
        }
        for s in [
            "2026-12-16T24:00:01Z",
            "2026-12-16T23:60Z",
            "2026-12-16T12:00:00+24:00",
            "2026-12-16T12:00:61Z",
            "2026-12-16T12:00:00+00:60",
            "2026-12-16T24:00:00.0001Z",
            "0099-01-01T00:00Z",
            "2026-12-16T12:00:00.Z",
        ] {
            assert_eq!(parse_date(&json!(s)), None, "{s}");
        }
        assert_eq!(
            parse_date(&json!(" 16 December, 2026 ")),
            Some(ParsedDate::Day(2026, 12, 16))
        );
        assert_eq!(
            parse_date(&json!("Feb 29, 2028")),
            None,
            "abbreviations are not months"
        );
        assert_eq!(
            parse_date(&json!("february 29, 2028")),
            Some(ParsedDate::Day(2028, 2, 29))
        );
        assert_eq!(parse_date(&json!("february 29, 2027")), None);
        assert_eq!(
            parse_date(&json!("2028-02-29")),
            Some(ParsedDate::Day(2028, 2, 29))
        );
        assert_eq!(parse_date(&json!("0099-01-01")), None);
        assert_eq!(
            parse_date(&json!(format!("2026-12-16{}", " ".repeat(31)))),
            None
        );
        assert_eq!(
            civil_from_days(days_from_civil(2026, 11, 16)),
            (2026, 11, 16)
        );
    }
}
