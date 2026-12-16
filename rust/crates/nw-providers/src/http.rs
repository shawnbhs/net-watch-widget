//! HTTP seam + the failure taxonomy (aiproviders.py:220-403, 1140-1174).
//!
//! The crate never opens a socket. Every request goes through [`AiHttp`],
//! which the controller implements over nw-transport (host allowlist, geo
//! gate, no redirects). A transport refusal or any failure to reach the
//! server is reported as `status == 0`; `raw == "geo_blocked"` marks the
//! transport's own geo refusal (aiproviders.py:221-236, aitransport).

use crate::py::{Dict, fv};
use serde_json::Value;

/// aiproviders.py:49
pub const HTTP_TIMEOUT: f64 = 20.0;

/// One HTTP response as the adapters see it (aiproviders.py:222-229).
///
/// `status == 0`: the request never reached the server (DNS, route, TLS,
/// transport refusal). `json`: the parsed body when it was JSON. `raw`: the
/// body text, or for status 0 a short reason (`"geo_blocked"` = transport
/// geo refusal). `headers`: response headers, empty when there was none.
#[derive(Clone, Default)]
pub struct HttpReply {
    pub status: u16,
    pub json: Option<Value>,
    pub raw: String,
    pub headers: Vec<(String, String)>,
}

impl HttpReply {
    /// Never reached the server; `reason` becomes `raw`.
    pub fn offline(reason: &str) -> Self {
        Self {
            status: 0,
            json: None,
            raw: reason.to_string(),
            headers: Vec::new(),
        }
    }
    /// A JSON reply whose `raw` is the serialised body.
    pub fn json(status: u16, body: Value) -> Self {
        let raw = body.to_string();
        Self {
            status,
            json: Some(body),
            raw,
            headers: Vec::new(),
        }
    }
    pub fn text(status: u16, raw: &str) -> Self {
        Self {
            status,
            json: None,
            raw: raw.to_string(),
            headers: Vec::new(),
        }
    }
    pub fn with_header(mut self, k: &str, v: &str) -> Self {
        self.headers.push((k.to_string(), v.to_string()));
        self
    }
    pub(crate) fn obj(&self) -> Option<&Dict> {
        self.json.as_ref().and_then(Value::as_object)
    }
}

/// Bodies can hold freshly issued tokens (refresh responses): never printed.
impl std::fmt::Debug for HttpReply {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("HttpReply")
            .field("status", &self.status)
            .field("json", &self.json.as_ref().map(|_| "<redacted>"))
            .field("raw_len", &self.raw.len())
            .field("headers", &self.headers.len())
            .finish()
    }
}

/// The transport seam. Implementations must never panic and never follow
/// redirects; any failure is `HttpReply { status: 0, .. }`.
pub trait AiHttp: Send + Sync {
    fn request(
        &self,
        method: &str,
        url: &str,
        headers: &[(String, String)],
        body: Option<&[u8]>,
        timeout_s: f64,
    ) -> HttpReply;
}

/// A fully built request (the "request builder" output). Headers are in the
/// exact order the Python adapters send them. Debug redacts header values
/// and the body because both carry credentials.
#[derive(Clone, PartialEq)]
pub struct Request {
    pub method: &'static str,
    pub url: String,
    pub headers: Vec<(String, String)>,
    pub body: Option<Vec<u8>>,
}

impl Request {
    pub(crate) fn new(
        url: impl Into<String>,
        headers: &[(&str, String)],
        body: Option<Vec<u8>>,
    ) -> Self {
        Self {
            method: if body.is_some() { "POST" } else { "GET" },
            url: url.into(),
            headers: headers
                .iter()
                .map(|(k, v)| (k.to_string(), v.clone()))
                .collect(),
            body,
        }
    }
    /// Case-sensitive header lookup (test/inspection helper).
    pub fn header(&self, name: &str) -> Option<&str> {
        self.headers
            .iter()
            .find(|(k, _)| k == name)
            .map(|(_, v)| v.as_str())
    }
    /// aiproviders.py:258-266 `_request`: send with the default timeout.
    pub fn send(&self, http: &dyn AiHttp) -> HttpReply {
        http.request(
            self.method,
            &self.url,
            &self.headers,
            self.body.as_deref(),
            HTTP_TIMEOUT,
        )
    }
}

impl std::fmt::Debug for Request {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let names: Vec<&str> = self.headers.iter().map(|(k, _)| k.as_str()).collect();
        f.debug_struct("Request")
            .field("method", &self.method)
            .field("host", &self.url.split('/').nth(2).unwrap_or(""))
            .field("header_names", &names)
            .field("body_len", &self.body.as_ref().map(Vec::len))
            .finish()
    }
}

// ------------------------------------------------------------ Retry-After

/// aiproviders.py:281 / aipolicy.py:81
pub const RETRY_AFTER_MAX: f64 = 6.0 * 3600.0;

/// aiproviders.py:269-278 `_header`: case-insensitive, first match.
pub fn header<'a>(hdrs: &'a [(String, String)], name: &str) -> Option<&'a str> {
    hdrs.iter()
        .find(|(k, _)| k.eq_ignore_ascii_case(name))
        .map(|(_, v)| v.as_str())
}

/// Python `float(str)` for a stripped header value: underscores only between
/// digits, `nan`/`inf` parse but are rejected as non-finite by the caller.
fn py_float_text(t: &str) -> Option<f64> {
    t.parse::<f64>().ok()
}

/// aipolicy.py:191-222 `parse_retry_after` (the rule aiproviders.py:305-320
/// prefers; its local fallback 284-302 is the same rule): delta-seconds or
/// HTTP-date; zero, negative, past, `_`-containing or garbage -> None
/// (Anthropic sends `Retry-After: 0` on a 429); capped at 6 h.
pub fn parse_retry_after(value: Option<&str>, now: f64) -> Option<f64> {
    let text = value?.trim();
    if text.is_empty() || text.contains('_') {
        return None;
    }
    let seconds = match py_float_text(text) {
        Some(s) => s,
        None => {
            let when = parse_http_date(text)?;
            when - now
        }
    };
    if !seconds.is_finite() || seconds <= 0.0 {
        return None;
    }
    Some(seconds.min(RETRY_AFTER_MAX))
}

/// HTTP-date (IMF-fixdate, RFC 850, asctime) via `httpdate`, then RFC 2822
/// with a numeric zone (what `email.utils.parsedate_to_datetime` also takes).
fn parse_http_date(text: &str) -> Option<f64> {
    if let Ok(t) = httpdate::parse_http_date(text) {
        return t
            .duration_since(std::time::UNIX_EPOCH)
            .ok()
            .map(|d| d.as_secs_f64());
    }
    time::OffsetDateTime::parse(text, &time::format_description::well_known::Rfc2822)
        .ok()
        .map(|t| t.unix_timestamp() as f64)
}

/// aiproviders.py:305-320 `_retry_after`.
pub fn retry_after(hdrs: &[(String, String)], now: f64) -> Option<f64> {
    parse_retry_after(header(hdrs, "Retry-After"), now)
}

// ------------------------------------------------------------ error classes

/// aiproviders.py:326-327 (copied from core's legacy `_geo_blocked_body`).
pub const GEO_MARKERS: [&str; 6] = [
    "unsupported_country",
    "country",
    "region",
    "not available in your",
    "unsupported region",
    "restricted",
];
/// aiproviders.py:369
pub const DEAD_MARKERS: [&str; 3] = ["expired", "invalid_grant", "revoked"];

fn head_lower(raw: &str) -> String {
    raw.chars().take(2000).collect::<String>().to_lowercase()
}

/// aiproviders.py:330-332 `_is_geo_block`: 403/451 AND a marker in the first 2000 chars.
pub fn is_geo_block(st: u16, raw: &str) -> bool {
    let b = head_lower(raw);
    matches!(st, 403 | 451) && GEO_MARKERS.iter().any(|k| b.contains(k))
}

/// aiproviders.py:335-339 `_is_html_block`: a 403 HTML page / Cloudflare challenge.
pub fn is_html_block(st: u16, raw: &str) -> bool {
    let b = head_lower(raw);
    st == 403
        && (b.trim_start().starts_with('<')
            || b.contains("cloudflare")
            || b.contains("cf-ray")
            || b.contains("cf-chl"))
}

/// aiproviders.py:342-359 `_failure_flags` (contract E2). Key order matches.
pub fn failure_flags(st: u16, raw: &str, hdrs: &[(String, String)], now: f64) -> Dict {
    let mut f = Dict::new();
    if st == 0 {
        f.insert("offline".into(), Value::Bool(true));
        if raw == "geo_blocked" {
            f.insert("transport_denied".into(), Value::Bool(true));
        }
        return f;
    }
    if st == 429 {
        f.insert("rate_limited".into(), Value::Bool(true));
        f.insert(
            "retry_after".into(),
            retry_after(hdrs, now).map(fv).unwrap_or(Value::Null),
        );
    }
    if is_geo_block(st, raw) {
        f.insert("geo_blocked".into(), Value::Bool(true));
    }
    if is_html_block(st, raw) {
        f.insert("blocked_html".into(), Value::Bool(true));
    }
    f
}

pub(crate) fn err(msg: impl Into<String>) -> Dict {
    let mut d = Dict::new();
    d.insert("error".into(), Value::String(msg.into()));
    d
}

/// aiproviders.py:362-366 `_flagged`.
pub(crate) fn flagged(mut e: Dict, r: &HttpReply, now: f64) -> Dict {
    e.extend(failure_flags(r.status, &r.raw, &r.headers, now));
    e
}

/// aiproviders.py:1140-1164 `_usage_http_error`: None on a 200 with a JSON
/// object; otherwise the error dict with failure flags. Never "login expired".
pub fn usage_http_error(r: &HttpReply, now: f64) -> Option<Dict> {
    let e = match r.status {
        0 => "offline".to_string(),
        401 | 403 => "token rejected".to_string(),
        429 => "rate limited".to_string(),
        st if st != 200 || r.obj().is_none() => format!("http {st}"),
        _ => return None,
    };
    Some(flagged(err(e), r, now))
}

/// Claude/Codex inline variant (aiproviders.py:877-884, 967-974): a 401 is
/// unflagged `token rejected`; a 403 falls to `http 403` + flags.
pub(crate) fn oauth_usage_error(r: &HttpReply, now: f64) -> Option<Dict> {
    match r.status {
        0 => Some(flagged(err("offline"), r, now)),
        401 => Some(err("token rejected")),
        429 => Some(flagged(err("rate limited"), r, now)),
        st if st != 200 || r.obj().is_none() => Some(flagged(err(format!("http {st}")), r, now)),
        _ => None,
    }
}

/// aiproviders.py:372-403 `_classify`: refresh failure reason.
/// `offline` (0) -> `geo_blocked` (403/451 + marker) -> `login expired`
/// (400/401 AND a dead-grant marker) -> `refresh failed (<st>)`.
pub fn classify(status: u16, raw: &str) -> String {
    if status == 0 {
        return "offline".into();
    }
    if is_geo_block(status, raw) {
        return "geo_blocked".into();
    }
    let body = raw.to_lowercase();
    if matches!(status, 400 | 401) && DEAD_MARKERS.iter().any(|k| body.contains(k)) {
        return "login expired".into();
    }
    format!("refresh failed ({status})")
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEAD_BODY: &str = r#"{"error":"invalid_grant","error_description":"token expired"}"#;
    const BARE_400: &str = r#"{"error":"malformed_request","message":"missing parameter"}"#;

    // ai_provider_adapters t17 `_classify` primitive
    #[test]
    fn classify_primitive() {
        for ((st, raw), want) in [
            ((0, "URLError"), "offline"),
            ((0, ""), "offline"),
            ((400, DEAD_BODY), "login expired"),
            ((401, DEAD_BODY), "login expired"),
            ((401, r#"{"error":"revoked"}"#), "login expired"),
            ((400, r#"{"detail":"credential REVOKED"}"#), "login expired"),
        ] {
            assert_eq!(classify(st, raw), want);
        }
        assert_eq!(classify(400, BARE_400), "refresh failed (400)");
        for st in [403, 404, 429, 500, 502] {
            assert_eq!(classify(st, "whatever"), format!("refresh failed ({st})"));
        }
        // ai_transport_regression provider parts
        assert_eq!(classify(403, "permission denied"), "refresh failed (403)");
        assert_eq!(classify(0, "geo_blocked"), "offline");
        assert_eq!(classify(451, "unsupported_country"), "geo_blocked");
        assert_eq!(classify(403, "Not available in your region"), "geo_blocked");
    }

    #[test]
    fn flags() {
        let f = failure_flags(0, "geo_blocked", &[], 0.0);
        assert_eq!(f.get("transport_denied"), Some(&Value::Bool(true)));
        assert_eq!(f.get("offline"), Some(&Value::Bool(true)));
        let f = failure_flags(0, "URLError", &[], 0.0);
        assert!(!f.contains_key("transport_denied"));
        let h = vec![("retry-after".to_string(), "120".to_string())];
        let f = failure_flags(429, "", &h, 0.0);
        assert_eq!(f["retry_after"].as_f64(), Some(120.0));
        assert_eq!(f["rate_limited"], Value::Bool(true));
        let f = failure_flags(429, "", &[], 0.0);
        assert_eq!(f["retry_after"], Value::Null);
        let f = failure_flags(403, "  <html>cf-chl</html>", &[], 0.0);
        assert!(f.contains_key("blocked_html") && !f.contains_key("geo_blocked"));
        let f = failure_flags(451, r#"{"code":"unsupported_country"}"#, &[], 0.0);
        assert!(f.contains_key("geo_blocked") && !f.contains_key("blocked_html"));
        // marker beyond 2000 chars is ignored
        let long = format!("{}country", "x".repeat(2000));
        assert!(!is_geo_block(403, &long));
        assert!(failure_flags(500, "region", &[], 0.0).is_empty());
    }

    #[test]
    fn retry_after_rules() {
        let now = 1_000_000_000.0;
        assert_eq!(parse_retry_after(Some("120"), now), Some(120.0));
        assert_eq!(parse_retry_after(Some(" 1.5 "), now), Some(1.5));
        assert_eq!(parse_retry_after(Some("0"), now), None);
        assert_eq!(parse_retry_after(Some("-5"), now), None);
        assert_eq!(parse_retry_after(Some("1_000"), now), None);
        assert_eq!(parse_retry_after(Some("nan"), now), None);
        assert_eq!(parse_retry_after(Some("inf"), now), None);
        assert_eq!(parse_retry_after(Some("soon"), now), None);
        assert_eq!(parse_retry_after(Some(""), now), None);
        assert_eq!(parse_retry_after(None, now), None);
        assert_eq!(
            parse_retry_after(Some("999999"), now),
            Some(RETRY_AFTER_MAX)
        );
        // 2001-09-09T01:46:40Z == 1e9; +90 s
        assert_eq!(
            parse_retry_after(Some("Sun, 09 Sep 2001 01:48:10 GMT"), now),
            Some(90.0)
        );
        assert_eq!(
            parse_retry_after(Some("Sun, 09 Sep 2001 01:48:10 +0000"), now),
            Some(90.0)
        );
        assert_eq!(
            parse_retry_after(Some("Sun, 09 Sep 2001 01:40:00 GMT"), now),
            None
        );
        let h = vec![("RETRY-AFTER".to_string(), "7".to_string())];
        assert_eq!(retry_after(&h, now), Some(7.0));
    }

    #[test]
    fn usage_error_classes() {
        assert_eq!(
            usage_http_error(&HttpReply::offline("x"), 0.0).unwrap()["error"],
            "offline"
        );
        assert_eq!(
            usage_http_error(&HttpReply::text(403, "nope"), 0.0).unwrap()["error"],
            "token rejected"
        );
        assert_eq!(
            usage_http_error(&HttpReply::text(429, ""), 0.0).unwrap()["error"],
            "rate limited"
        );
        assert_eq!(
            usage_http_error(&HttpReply::text(500, ""), 0.0).unwrap()["error"],
            "http 500"
        );
        assert_eq!(
            usage_http_error(&HttpReply::text(200, "x"), 0.0).unwrap()["error"],
            "http 200"
        );
        assert!(usage_http_error(&HttpReply::json(200, serde_json::json!({})), 0.0).is_none());
        let e = oauth_usage_error(&HttpReply::text(403, "<html>"), 0.0).unwrap();
        assert_eq!(e["error"], "http 403");
        assert_eq!(e["blocked_html"], Value::Bool(true));
        let e = oauth_usage_error(&HttpReply::text(401, "region"), 0.0).unwrap();
        assert_eq!(e.len(), 1);
    }

    #[test]
    fn debug_redacts() {
        let r = Request::new(
            "https://h.example/p",
            &[("Authorization", "Bearer SECRET-X".into())],
            Some(b"SECRET-Y".to_vec()),
        );
        let s = format!("{r:?}");
        assert!(!s.contains("SECRET"), "{s}");
        let rep = HttpReply::json(200, serde_json::json!({"access_token": "SECRET-Z"}));
        assert!(!format!("{rep:?}").contains("SECRET"));
    }
}
