//! Renderer-argument validators (main.js:1247-1340) and the two JS
//! coercions they rely on (`Number(v)`, `Math.round`). Every function is
//! total: a value that cannot be trusted becomes `None`, never a panic.

use serde_json::Value;

/// main.js:1263 — outside any real desktop, still comfortably finite.
pub const MAX_COORD: f64 = 1e6;
/// main.js:1313 — a display name, not a document.
pub const MAX_LABEL: usize = 64;
/// main.js:1314 — wide enough for a uuid or a hash, not for a payload.
pub const MAX_KEY: usize = 128;
/// main.js:1388 — an address or a latency figure, not a document.
pub const MAX_COPY: usize = 256;

/// JS `Math.round`: halves go toward +∞ (`-2.5 → -2`, `2.5 → 3`), and
/// `0.49999999999999994 → 0` (no `floor(x + 0.5)` precision trap).
pub fn js_round(n: f64) -> f64 {
    if !n.is_finite() {
        return n;
    }
    let f = n.floor();
    if n - f >= 0.5 { f + 1.0 } else { f }
}

/// ECMAScript WhiteSpace + LineTerminator (what `String.prototype.trim` and
/// `Number(string)` strip). Differs from `char::is_whitespace`: includes
/// U+FEFF, excludes U+0085.
pub fn js_is_ws(c: char) -> bool {
    matches!(
        c,
        '\u{9}' | '\u{a}' | '\u{b}' | '\u{c}' | '\u{d}' | ' ' | '\u{a0}' | '\u{1680}' | '\u{2000}'
            ..='\u{200a}'
                | '\u{2028}'
                | '\u{2029}'
                | '\u{202f}'
                | '\u{205f}'
                | '\u{3000}'
                | '\u{feff}'
    )
}

/// JS `String.prototype.trim`.
pub fn js_trim(s: &str) -> &str {
    s.trim_matches(js_is_ws)
}

/// JS `ToNumber(string)` (StringNumericLiteral).
fn str_to_number(s: &str) -> f64 {
    let t = js_trim(s);
    if t.is_empty() {
        return 0.0;
    }
    for (p, radix) in [
        ("0x", 16),
        ("0X", 16),
        ("0o", 8),
        ("0O", 8),
        ("0b", 2),
        ("0B", 2),
    ] {
        if let Some(d) = t.strip_prefix(p) {
            if d.is_empty() || !d.chars().all(|c| c.is_digit(radix)) {
                return f64::NAN;
            }
            // Fold digit by digit: exact for anything that fits, ±∞ past f64.
            return d.chars().fold(0.0, |acc, c| {
                acc * radix as f64 + c.to_digit(radix).unwrap_or(0) as f64
            });
        }
    }
    let body = t.strip_prefix(['+', '-']).unwrap_or(t);
    if body == "Infinity" {
        return if t.starts_with('-') {
            f64::NEG_INFINITY
        } else {
            f64::INFINITY
        };
    }
    // StrDecimalLiteral: digits, one dot, optional exponent; nothing else.
    // (Rust's parser also takes "inf"/"nan"/"infinity", which JS does not.)
    let ok = !body.is_empty()
        && body
            .chars()
            .all(|c| c.is_ascii_digit() || matches!(c, '.' | 'e' | 'E' | '+' | '-'))
        && body.chars().any(|c| c.is_ascii_digit());
    if !ok {
        return f64::NAN;
    }
    t.parse::<f64>().unwrap_or(f64::NAN)
}

/// JS `Number(v)` over a JSON value (main.js `finiteNum`'s coercion).
/// `null→0`, `bool→0/1`, string per StringNumericLiteral, `[]→0`, `[x]→Number(String(x))`,
/// objects and longer arrays `NaN`.
pub fn js_to_number(v: &Value) -> f64 {
    match v {
        Value::Null => 0.0,
        Value::Bool(b) => f64::from(u8::from(*b)),
        Value::Number(n) => n.as_f64().unwrap_or(f64::NAN),
        Value::String(s) => str_to_number(s),
        Value::Array(a) => match a.as_slice() {
            [] => 0.0,
            [one] => match one {
                // Array join renders null as "", and "" is 0.
                Value::Null => 0.0,
                Value::Bool(_) | Value::Object(_) => f64::NAN,
                other => js_to_number(other),
            },
            _ => f64::NAN,
        },
        Value::Object(_) => f64::NAN,
    }
}

/// JS `Number(v)` for an absent field (`undefined`) → NaN.
pub fn js_to_number_opt(v: Option<&Value>) -> f64 {
    v.map_or(f64::NAN, js_to_number)
}

/// JS truthiness of a JSON value (`Boolean(v)`); absent = `undefined` = false.
pub fn js_truthy(v: Option<&Value>) -> bool {
    match v {
        None | Some(Value::Null) => false,
        Some(Value::Bool(b)) => *b,
        Some(Value::Number(n)) => n.as_f64().is_some_and(|f| f != 0.0 && !f.is_nan()),
        Some(Value::String(s)) => !s.is_empty(),
        Some(Value::Array(_) | Value::Object(_)) => true,
    }
}

/// JS `String(n)` for a finite number (Number::toString(10)).
pub fn js_number_to_string(n: f64) -> String {
    if n == 0.0 {
        return "0".into(); // also -0
    }
    let a = n.abs();
    if (1e-6..1e21).contains(&a) {
        return format!("{n}");
    }
    // Exponent form: shortest digits, JS writes an explicit "+".
    let e = format!("{n:e}");
    match e.split_once('e') {
        Some((m, x)) if !x.starts_with('-') => format!("{m}e+{x}"),
        _ => e,
    }
}

/// main.js:1266-1269 `finiteNum`: `Number(v)` if finite.
pub fn finite_num(v: Option<&Value>) -> Option<f64> {
    let n = js_to_number_opt(v);
    n.is_finite().then_some(n)
}

/// main.js:1272-1275 `finiteCoord`: finite, |n| ≤ MAX_COORD, rounded.
pub fn finite_coord(v: Option<&Value>) -> Option<i32> {
    let n = finite_num(v)?;
    // ≤ 1e6 after the check, so the cast is lossless.
    (n.abs() <= MAX_COORD).then(|| js_round(n) as i32)
}

/// main.js:1286-1289 `finiteSize`: finite, 0 ≤ n ≤ MAX_COORD, rounded, floor 1.
pub fn finite_size(v: Option<&Value>) -> Option<i32> {
    let n = finite_num(v)?;
    // `n < 0` is false for NaN in JS; NaN is already excluded by finite_num.
    (0.0..=MAX_COORD)
        .contains(&n)
        .then(|| (js_round(n) as i32).max(1))
}

/// JS `String.length` (UTF-16 code units) — the unit the caps were written in.
pub fn js_len(s: &str) -> usize {
    s.encode_utf16().count()
}

/// main.js:1317-1326 `safeText`: a renderer string safe to put on the sidecar
/// pipe. Trimmed; empty, over `max` UTF-16 units, or holding C0 / DEL /
/// U+2028 / U+2029 → `None`.
pub fn safe_text(v: Option<&Value>, max: usize) -> Option<String> {
    let Some(Value::String(raw)) = v else {
        return None;
    };
    safe_text_str(raw, max)
}

/// [`safe_text`] for a plain `&str` (the Rust UI hands strings directly).
pub fn safe_text_str(raw: &str, max: usize) -> Option<String> {
    let s = js_trim(raw);
    if s.is_empty() || js_len(s) > max {
        return None;
    }
    if s.chars()
        .any(|c| c <= '\u{1f}' || c == '\u{7f}' || c == '\u{2028}' || c == '\u{2029}')
    {
        return None;
    }
    Some(s.to_string())
}

/// main.js:1336-1340 `safeKey`: `safeText` + no `..` + `^[A-Za-z0-9][A-Za-z0-9._-]*$`.
pub fn safe_key(v: Option<&Value>, max: usize) -> Option<String> {
    let Some(Value::String(raw)) = v else {
        return None;
    };
    safe_key_str(raw, max)
}

/// [`safe_key`] for a plain `&str`.
pub fn safe_key_str(raw: &str, max: usize) -> Option<String> {
    let s = safe_text_str(raw, max)?;
    if s.contains("..") {
        return None;
    }
    let mut it = s.chars();
    let first_ok = it.next().is_some_and(|c| c.is_ascii_alphanumeric());
    (first_ok && it.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-'))).then_some(s)
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn round_like_js() {
        assert_eq!(js_round(2.5), 3.0);
        assert_eq!(js_round(-2.5), -2.0);
        assert_eq!(js_round(-2.6), -3.0);
        assert_eq!(js_round(0.49999999999999994), 0.0);
        assert_eq!(js_round(7.0), 7.0);
    }

    #[test]
    fn number_coercion_table() {
        let cases: &[(Value, f64)] = &[
            (json!(null), 0.0),
            (json!(true), 1.0),
            (json!(false), 0.0),
            (json!(12.5), 12.5),
            (json!(""), 0.0),
            (json!("  42 "), 42.0),
            (json!("\u{feff}7"), 7.0),
            (json!("0x10"), 16.0),
            (json!("1e3"), 1000.0),
            (json!(".5"), 0.5),
            (json!("5."), 5.0),
            (json!([]), 0.0),
            (json!([5]), 5.0),
            (json!(["6"]), 6.0),
            (json!([null]), 0.0),
            (json!([[3]]), 3.0),
        ];
        for (v, want) in cases {
            assert_eq!(js_to_number(v), *want, "{v}");
        }
        for v in [
            json!("abc"),
            json!("inf"),
            json!("nan"),
            json!("-0x10"),
            json!("1_0"),
            json!({}),
            json!([1, 2]),
            json!([true]),
            json!("0x"),
        ] {
            assert!(js_to_number(&v).is_nan(), "{v}");
        }
        assert_eq!(js_to_number(&json!("-Infinity")), f64::NEG_INFINITY);
        assert!(js_to_number_opt(None).is_nan());
    }

    #[test]
    fn truthiness() {
        assert!(!js_truthy(None));
        assert!(!js_truthy(Some(&json!(0))));
        assert!(!js_truthy(Some(&json!(""))));
        assert!(js_truthy(Some(&json!("0"))));
        assert!(js_truthy(Some(&json!([]))));
        assert!(js_truthy(Some(&json!(-1))));
    }

    #[test]
    fn number_to_string_like_js() {
        assert_eq!(js_number_to_string(1.0), "1");
        assert_eq!(js_number_to_string(-0.0), "0");
        assert_eq!(js_number_to_string(1.5), "1.5");
        assert_eq!(js_number_to_string(0.1), "0.1");
        assert_eq!(js_number_to_string(1e20), "100000000000000000000");
        assert_eq!(js_number_to_string(1e21), "1e+21");
        assert_eq!(js_number_to_string(1.5e-7), "1.5e-7");
        assert_eq!(js_number_to_string(0.000001), "0.000001");
    }

    #[test]
    fn finite_coord_and_size_table() {
        let c = |v: Value| finite_coord(Some(&v));
        let s = |v: Value| finite_size(Some(&v));
        assert_eq!(c(json!(3.5)), Some(4));
        assert_eq!(c(json!(-3.5)), Some(-3));
        assert_eq!(c(json!("12")), Some(12));
        assert_eq!(c(json!(null)), Some(0)); // Number(null) is 0 in JS too
        assert_eq!(c(json!(1e6)), Some(1_000_000));
        assert_eq!(c(json!(1e6 + 1.0)), None);
        assert_eq!(c(json!(-1e6 - 1.0)), None);
        assert_eq!(c(json!("x")), None);
        assert_eq!(finite_coord(None), None); // undefined → NaN
        assert_eq!(s(json!(0)), Some(1));
        assert_eq!(s(json!(0.3)), Some(1));
        assert_eq!(s(json!(-0.3)), None);
        assert_eq!(s(json!(330.4)), Some(330));
        assert_eq!(s(json!(1e6 + 1.0)), None);
        assert_eq!(finite_size(None), None);
    }

    #[test]
    fn safe_text_table() {
        let t = |v: Value| safe_text(Some(&v), MAX_LABEL);
        assert_eq!(t(json!("  Work  ")), Some("Work".into()));
        assert_eq!(t(json!("حساب کاری")), Some("حساب کاری".into()));
        assert_eq!(t(json!("")), None);
        assert_eq!(t(json!("   ")), None);
        assert_eq!(t(json!(5)), None);
        assert_eq!(t(json!("a\nb")), None);
        assert_eq!(t(json!("a\rb")), None);
        assert_eq!(t(json!("a\u{0}b")), None);
        assert_eq!(t(json!("a\u{7f}b")), None);
        assert_eq!(t(json!("a\u{2028}b")), None);
        assert_eq!(t(json!("a\u{2029}b")), None);
        assert_eq!(t(json!("a\tb")), None);
        // trailing newline is trimmed away first, as in JS
        assert_eq!(t(json!("ok\n")), Some("ok".into()));
        assert_eq!(t(json!("x".repeat(64))), Some("x".repeat(64)));
        assert_eq!(t(json!("x".repeat(65))), None);
        // UTF-16 units: one astral char counts 2
        assert_eq!(t(json!("😀".repeat(32))).map(|s| js_len(&s)), Some(64));
        assert_eq!(t(json!("😀".repeat(33))), None);
        assert_eq!(safe_text(None, MAX_LABEL), None);
    }

    #[test]
    fn safe_key_table() {
        let k = |v: Value| safe_key(Some(&v), MAX_KEY);
        assert_eq!(k(json!("claude")), Some("claude".into()));
        assert_eq!(k(json!("a1b2-c3_d.e")), Some("a1b2-c3_d.e".into()));
        assert!(k(json!("550e8400-e29b-41d4-a716-446655440000")).is_some());
        for bad in [
            ".hidden",
            "-x",
            "_x",
            "a..b",
            "a/b",
            "a\\b",
            "a b",
            "ä",
            "",
            "x".repeat(129).as_str(),
        ] {
            assert_eq!(k(json!(bad)), None, "{bad}");
        }
        assert!(k(json!("x".repeat(128))).is_some());
        assert_eq!(k(json!("  ok  ")), Some("ok".into()));
        assert_eq!(k(json!(["ok"])), None);
    }
}
