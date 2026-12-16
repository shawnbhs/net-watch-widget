//! Plan-end countdown. Port of `app/src/subCountdown.js`.
//!
//! Local-calendar maths uses a fixed UTC offset ([`Local`]). ponytail: no DST
//! table; the shell passes the current offset each tick, so only a countdown
//! that straddles a DST switch can be an hour off. Add a tz database if needed.

use crate::{nn, str_of, truthy};
use serde_json::Value;

pub(crate) const DAY_MS: i64 = 86_400_000;
const H: f64 = 3_600_000.0;
const LAST: &str = "Last known: ";

/// A fixed local-time offset, standing in for the JS engine's time zone.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Local {
    pub offset_ms: i64,
}

impl Local {
    pub const UTC: Local = Local { offset_ms: 0 };

    /// `new Date(y, mo-1, d, h, mi, s).getTime()` (month 1-based, may overflow).
    pub fn ymd_hms(self, y: i64, mo: i64, d: i64, h: i64, mi: i64, s: i64) -> f64 {
        let m0 = mo - 1;
        let (y, mo) = (y + m0.div_euclid(12), m0.rem_euclid(12) + 1);
        let days = days_from_civil(y, mo, 1) + d - 1;
        (days * DAY_MS + h * 3_600_000 + mi * 60_000 + s * 1000 - self.offset_ms) as f64
    }

    /// Local (y, month 1-12, day, ms-of-day) for epoch ms.
    fn parts(self, ms: f64) -> (i64, i64, i64, i64) {
        let l = ms.floor() as i64 + self.offset_ms;
        let (y, m, d) = civil_from_days(l.div_euclid(DAY_MS));
        (y, m, d, l.rem_euclid(DAY_MS))
    }

    /// en-US `Date#toLocaleString()`: `1/31/2026, 5:01:01 AM`.
    pub fn locale_string(self, ms: f64) -> String {
        let (y, m, d, t) = self.parts(ms);
        let (h, mi, s) = (t / 3_600_000, t / 60_000 % 60, t / 1000 % 60);
        let (h12, ap) = (
            if h % 12 == 0 { 12 } else { h % 12 },
            if h < 12 { "AM" } else { "PM" },
        );
        format!("{m}/{d}/{y}, {h12}:{mi:02}:{s:02} {ap}")
    }
}

/// Days since 1970-01-01 for a proleptic Gregorian date (Hinnant).
pub(crate) fn days_from_civil(y: i64, m: i64, d: i64) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let doy = (153 * (m + if m > 2 { -3 } else { 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

fn civil_from_days(z: i64) -> (i64, i64, i64) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

pub(crate) fn days_in_month(y: i64, m: i64) -> i64 {
    days_from_civil(y + i64::from(m == 12), m % 12 + 1, 1) - days_from_civil(y, m, 1)
}

/// `addMonths(start, k)` (subCountdown.js:18-26): day clamped to the target month.
fn add_months(local: Local, start: f64, k: i64) -> f64 {
    let (y, m, d, t) = local.parts(start);
    let m0 = m - 1 + k;
    let (ty, tm) = (y + m0.div_euclid(12), m0.rem_euclid(12) + 1);
    let day = d.min(days_in_month(ty, tm));
    let frac = start - start.floor();
    ((days_from_civil(ty, tm, day) * DAY_MS + t - local.offset_ms) as f64) + frac
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Parts {
    pub mo: i64,
    pub d: i64,
    pub h: i64,
    pub m: i64,
    pub s: i64,
}

/// `calendarParts(now, target)` (subCountdown.js:29-38).
pub fn calendar_parts(local: Local, now: f64, target: f64) -> Parts {
    let (sy, sm, ..) = local.parts(now);
    let (ey, em, ..) = local.parts(target);
    let mut mo = ((ey - sy) * 12 + em - sm).max(0);
    if mo != 0 && add_months(local, now, mo) > target {
        mo -= 1;
    }
    let mut rest = (((target - add_months(local, now, mo)) / 1000.0).floor() as i64).max(0);
    let d = rest / 86_400;
    rest -= d * 86_400;
    let h = rest / 3600;
    rest -= h * 3600;
    let m = rest / 60;
    Parts {
        mo,
        d,
        h,
        m,
        s: rest - m * 60,
    }
}

/// `formatParts` (subCountdown.js:43-46): `1mo 4d 03:12:09`.
pub fn format_parts(p: Parts) -> String {
    let head = if p.mo != 0 {
        format!("{}mo {}d ", p.mo, p.d)
    } else if p.d != 0 {
        format!("{}d ", p.d)
    } else {
        String::new()
    };
    format!("{head}{:02}:{:02}:{:02}", p.h, p.m, p.s)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Tier {
    Red,
    Amber,
    Neutral,
}

/// `countdownTier(leftMs)` (subCountdown.js:49-51): red <24h, amber <72h.
pub fn countdown_tier(left_ms: f64) -> Tier {
    if left_ms < 24.0 * H {
        Tier::Red
    } else if left_ms < 72.0 * H {
        Tier::Amber
    } else {
        Tier::Neutral
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    Unknown,
    Day,
    Past,
    Live,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SubView {
    pub kind: Kind,
    pub label: String,
    pub text: String,
    pub tier: Tier,
    pub tip: String,
}

fn live_label(e: &str) -> Option<&'static str> {
    match e {
        "ends" => Some("Plan ends in"),
        "renews" => Some("Renews in"),
        "period_end" => Some("Billing period ends in"),
        _ => None,
    }
}

fn past_text(e: &str) -> &'static str {
    match e {
        "ends" => "Plan ended",
        "renews" => "Renewal due",
        _ => "Period ended",
    }
}

/// Finite number, as `Number.isFinite` (strings are not numbers).
fn finite(v: Option<&Value>) -> Option<f64> {
    v.and_then(Value::as_f64).filter(|f| f.is_finite())
}

/// JS Date range limit: |ms| <= 8.64e15.
fn valid_date(ms: f64) -> bool {
    ms.is_finite() && ms.abs() <= 8.64e15
}

/// `subCountdown(sub, now)` (subCountdown.js:54-79). `sub` is the account's
/// `subscription` object (F2 §4 `ai.accounts[].subscription`).
pub fn sub_countdown(sub: Option<&Value>, now: f64, local: Local) -> SubView {
    let sub = nn(sub);
    let get = |k: &str| sub.and_then(|s| s.get(k));
    let day = nn(get("day"));
    if let (Some(date), Some(ev)) = (
        str_of(day.and_then(|d| d.get("date"))),
        str_of(day.and_then(|d| d.get("event"))),
    ) && live_label(ev).is_some()
        && iso_day_valid(date)
    {
        let old = get("stale") == Some(&Value::Bool(true))
            || finite(get("checked_at")).is_none_or(|c| now - c * 1000.0 > 24.0 * H);
        let what = match ev {
            "renews" => "Renews on",
            "ends" => "Plan ends on",
            _ => "Billing period ends on",
        };
        let src = get("source")
            .filter(|v| truthy(Some(v)))
            .map(crate::js_string);
        return SubView {
            kind: Kind::Day,
            label: String::new(),
            text: format!(
                "{}{what} {date} (day precision)",
                if old { LAST } else { "" }
            ),
            tier: Tier::Neutral,
            tip: src.unwrap_or_else(|| "Provider reports date only; time unknown".into()),
        };
    }
    let at = finite(get("at")).filter(|a| valid_date(a * 1000.0));
    let event = str_of(get("event")).filter(|e| live_label(e).is_some());
    let (Some(at), Some(event), true) = (at, event, str_of(get("status")) == Some("known")) else {
        let why: Vec<String> = [get("note"), get("source")]
            .into_iter()
            .filter(|v| truthy(*v))
            .flatten()
            .map(crate::js_string)
            .collect();
        let why = why.join(" · ");
        return SubView {
            kind: Kind::Unknown,
            label: String::new(),
            text: "Plan end date: unknown".into(),
            tier: Tier::Neutral,
            tip: if why.is_empty() {
                "No plan date reported".into()
            } else {
                why
            },
        };
    };
    let target = at * 1000.0;
    let checked = finite(get("checked_at")).map(|c| c * 1000.0);
    let old =
        get("stale") == Some(&Value::Bool(true)) || checked.is_none_or(|c| now - c > 24.0 * H);
    let verified = match checked {
        None => "never verified".to_string(),
        Some(c) => format!("Checked {}", local.locale_string(c)),
    };
    let source = get("source")
        .filter(|v| truthy(Some(v)))
        .map(crate::js_string);
    let tip = format!(
        "{}{}{}",
        local.locale_string(target),
        source.map(|s| format!(" · {s}")).unwrap_or_default(),
        if old {
            format!(" · {verified}")
        } else {
            String::new()
        }
    );
    let prefix = if old { LAST } else { "" };
    let left = target - now;
    if left <= 0.0 {
        return SubView {
            kind: Kind::Past,
            label: String::new(),
            text: format!("{prefix}{}", past_text(event)),
            tier: Tier::Red,
            tip,
        };
    }
    SubView {
        kind: Kind::Live,
        label: format!("{prefix}{}", live_label(event).unwrap_or_default()),
        text: format_parts(calendar_parts(local, now, target)),
        tier: countdown_tier(left),
        tip,
    }
}

/// `/^\d{4}-\d{2}-\d{2}$/` plus the `toISOString().slice(0,10)` round trip.
fn iso_day_valid(s: &str) -> bool {
    let b = s.as_bytes();
    if b.len() != 10 || b[4] != b'-' || b[7] != b'-' {
        return false;
    }
    let (Ok(y), Ok(m), Ok(d)) = (
        s[..4].parse::<i64>(),
        s[5..7].parse::<i64>(),
        s[8..].parse::<i64>(),
    ) else {
        return false;
    };
    [&s[..4], &s[5..7], &s[8..]]
        .iter()
        .all(|p| p.bytes().all(|c| c.is_ascii_digit()))
        && (1..=12).contains(&m)
        && d >= 1
        && d <= days_in_month(y, m)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    // Run with Tehran's fixed +03:30 so local != UTC is exercised.
    const L: Local = Local {
        offset_ms: 12_600_000,
    };

    fn now() -> f64 {
        L.ymd_hms(2026, 1, 31, 0, 0, 0)
    }
    fn sec(ms: f64) -> f64 {
        ms / 1000.0
    }
    fn sc(v: Value, at: f64) -> SubView {
        sub_countdown(Some(&v), at, L)
    }

    #[test]
    fn calendar_roundtrip() {
        for z in [-800_000, -1, 0, 1, 20_000, 2_932_896] {
            let (y, m, d) = civil_from_days(z);
            assert_eq!(days_from_civil(y, m, d), z);
        }
        assert_eq!(days_in_month(2024, 2), 29);
        assert_eq!(days_in_month(2026, 2), 28);
        assert_eq!(days_in_month(2026, 12), 31);
    }

    /// tests/sub_countdown_regression.mjs rows 1-38 (the subCountdown half).
    #[test]
    fn sub_countdown_regression() {
        let n = now();
        let unknowns = [
            Value::Null,
            json!({"status": "unknown", "event": null, "at": null, "source": "api", "note": "no plan field"}),
            json!({"status": "known", "checked_at": sec(n), "event": "ends", "at": null, "source": "api"}),
            json!({"status": "known", "checked_at": sec(n), "event": "ends"}),
            json!({"status": "known", "checked_at": sec(n), "event": "ends", "at": 1e30}),
            json!({"status": "known", "checked_at": sec(n), "event": "ends", "at": "1234"}),
            json!({"status": "unknown", "event": "ends", "at": sec(n + 5.0 * H), "source": "api"}),
        ];
        for u in &unknowns {
            assert_eq!(sub_countdown(Some(u), n, L).kind, Kind::Unknown, "{u}");
        }
        assert_eq!(
            sub_countdown(None, n, L).kind,
            Kind::Unknown,
            "missing subscription"
        );
        assert_eq!(sub_countdown(None, n, L).text, "Plan end date: unknown");
        assert!(
            sc(
                json!({"status": "unknown", "note": "no plan field", "source": "api"}),
                n
            )
            .tip
            .contains("no plan field")
        );

        let cp = |a: f64, b: f64| calendar_parts(L, a, b);
        let p = |mo, d, h, m, s| Parts { mo, d, h, m, s };
        assert_eq!(
            cp(n, L.ymd_hms(2026, 3, 1, 0, 0, 0)),
            p(1, 1, 0, 0, 0),
            "Feb clamped"
        );
        assert_eq!(
            cp(
                L.ymd_hms(2026, 2, 1, 0, 0, 0),
                L.ymd_hms(2026, 3, 1, 0, 0, 0)
            ),
            p(1, 0, 0, 0, 0)
        );
        assert_eq!(
            cp(
                L.ymd_hms(2026, 4, 1, 0, 0, 0),
                L.ymd_hms(2026, 4, 30, 0, 0, 0)
            ),
            p(0, 29, 0, 0, 0)
        );
        assert_eq!(
            cp(
                L.ymd_hms(2026, 4, 1, 0, 0, 0),
                L.ymd_hms(2026, 5, 1, 0, 0, 0)
            ),
            p(1, 0, 0, 0, 0)
        );
        assert_eq!(
            cp(
                L.ymd_hms(2026, 1, 15, 10, 0, 0),
                L.ymd_hms(2026, 4, 19, 13, 12, 9)
            ),
            p(3, 4, 3, 12, 9)
        );
        assert_eq!(format_parts(p(1, 4, 3, 12, 9)), "1mo 4d 03:12:09");
        assert_eq!(format_parts(p(0, 4, 3, 12, 9)), "4d 03:12:09");
        assert_eq!(format_parts(p(0, 0, 0, 5, 7)), "00:05:07");
        assert_eq!(format_parts(p(2, 0, 1, 0, 0)), "2mo 0d 01:00:00");
        assert_eq!(countdown_tier(72.0 * H), Tier::Neutral);
        assert_eq!(countdown_tier(72.0 * H - 1000.0), Tier::Amber);
        assert_eq!(countdown_tier(24.0 * H), Tier::Amber);
        assert_eq!(countdown_tier(24.0 * H - 1000.0), Tier::Red);

        let at = |ms: f64| sec(n + ms);
        let known = |ev: &str, a: f64| json!({"status": "known", "checked_at": sec(n), "event": ev, "at": a, "source": "api"});
        assert_eq!(sc(known("ends", at(5.0 * H)), n).label, "Plan ends in");
        assert_eq!(sc(known("renews", at(5.0 * H)), n).label, "Renews in");
        assert_eq!(
            sc(known("period_end", at(5.0 * H)), n).label,
            "Billing period ends in"
        );
        let live = sc(known("ends", at(5.0 * H + 61_000.0)), n);
        assert_eq!(
            (live.kind, live.text.as_str(), live.tier),
            (Kind::Live, "05:01:01", Tier::Red)
        );
        assert!(live.tip.contains("api"));
        let nosrc = json!({"status": "known", "checked_at": sec(n), "event": "ends", "at": at(5.0 * H + 61_000.0)});
        assert_eq!(
            sc(nosrc, n + 1000.0).text,
            "05:01:00",
            "next second decrements"
        );
        assert_eq!(sc(known("ends", at(-1000.0)), n).text, "Plan ended");
        assert_eq!(sc(known("renews", at(-1000.0)), n).text, "Renewal due");
        assert_eq!(sc(known("period_end", at(0.0)), n).text, "Period ended");
        assert_eq!(sc(known("ends", at(-1000.0)), n).kind, Kind::Past);

        let subscription = json!({"status": "known", "event": "renews", "at": at(48.0 * H), "source": "api", "checked_at": sec(n)});
        let fresh = sc(subscription.clone(), n);
        assert_eq!(fresh.label, "Renews in");
        assert!(!fresh.tip.contains("Checked") && !fresh.tip.contains("never verified"));
        let with = |k: &str, v: Value| {
            let mut s = subscription.clone();
            s[k] = v;
            s
        };
        for (sub, checked) in [
            (with("stale", json!(true)), Some(sec(n))),
            (
                with("checked_at", json!(sec(n - 24.0 * H - 1000.0))),
                Some(sec(n - 24.0 * H - 1000.0)),
            ),
            (with("checked_at", Value::Null), None),
        ] {
            let view = sc(sub, n);
            assert_eq!(view.label, "Last known: Renews in");
            assert_eq!(
                (view.kind, &view.text, view.tier),
                (fresh.kind, &fresh.text, fresh.tier)
            );
            let want = checked.map_or("never verified".into(), |c| {
                format!("Checked {}", L.locale_string(c * 1000.0))
            });
            assert!(view.tip.contains(&want), "{} !~ {want}", view.tip);
        }
        assert_eq!(
            sc(with("checked_at", json!(sec(n - 24.0 * H))), n).label,
            "Renews in",
            "exactly 24h fresh"
        );
        assert_eq!(
            sc(subscription.clone(), n + 24.0 * H + 1.0).label,
            "Last known: Renews in"
        );
        let mut gone = with("stale", json!(true));
        gone["at"] = json!(at(-1000.0));
        assert_eq!(sc(gone, n).text, "Last known: Renewal due");
        let mut nochk = subscription.clone();
        nochk.as_object_mut().map(|o| o.remove("checked_at"));
        assert!(sc(nochk, n).tip.contains("never verified"));
    }

    #[test]
    fn day_precision() {
        let n = now();
        let v = sc(
            json!({"day": {"date": "2026-03-01", "event": "renews"}, "checked_at": sec(n), "source": "web"}),
            n,
        );
        assert_eq!(
            (v.kind, v.text.as_str(), v.tip.as_str()),
            (Kind::Day, "Renews on 2026-03-01 (day precision)", "web")
        );
        let v = sc(json!({"day": {"date": "2026-03-01", "event": "ends"}}), n);
        assert_eq!(
            v.text,
            "Last known: Plan ends on 2026-03-01 (day precision)"
        );
        assert_eq!(v.tip, "Provider reports date only; time unknown");
        assert_eq!(
            sc(json!({"day": {"date": "2026-02-30", "event": "ends"}}), n).kind,
            Kind::Unknown
        );
        assert_eq!(
            sc(json!({"day": {"date": "2026-03-01", "event": "nope"}}), n).kind,
            Kind::Unknown
        );
    }

    #[test]
    fn locale_string_format() {
        assert_eq!(Local::UTC.locale_string(0.0), "1/1/1970, 12:00:00 AM");
        assert_eq!(
            Local::UTC.locale_string(13.0 * H + 5000.0),
            "1/1/1970, 1:00:05 PM"
        );
    }
}
