//! The tab's stacked IP lines. Port of `app/src/tabIp.js`.

/// Lines plus the separator they were split on (`""` when unsplit).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TabIp {
    pub parts: Vec<String>,
    pub sep: &'static str,
}

/// `tabIpParts(ip)` (tabIp.js:11-20): IPv4 → octets; `::ffff:a.b.c.d` → the
/// IPv4; IPv6 with ≤4 non-empty groups whole, else `[g0, g1, '…', last]`.
pub fn tab_ip_parts(ip: Option<&str>) -> TabIp {
    let text = ip.unwrap_or_default();
    let split = |s: &str, sep: char| s.split(sep).map(str::to_string).collect::<Vec<_>>();
    if text.len() > 7 && text[..7].eq_ignore_ascii_case("::ffff:") && is_dotted4(&text[7..]) {
        return TabIp {
            parts: split(&text[7..], '.'),
            sep: ".",
        };
    }
    if !text.contains(':') {
        return if text.contains('.') {
            TabIp {
                parts: split(text, '.'),
                sep: ".",
            }
        } else {
            TabIp {
                parts: vec![text.to_string()],
                sep: "",
            }
        };
    }
    let groups: Vec<&str> = text.split(':').filter(|g| !g.is_empty()).collect();
    let parts = if groups.len() <= 4 {
        groups.iter().map(|g| g.to_string()).collect()
    } else {
        vec![
            groups[0].into(),
            groups[1].into(),
            "…".into(),
            groups[groups.len() - 1].into(),
        ]
    };
    TabIp { parts, sep: ":" }
}

/// `/^\d+\.\d+\.\d+\.\d+$/`.
fn is_dotted4(s: &str) -> bool {
    let p: Vec<&str> = s.split('.').collect();
    p.len() == 4
        && p.iter()
            .all(|x| !x.is_empty() && x.bytes().all(|b| b.is_ascii_digit()))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn t(ip: &str) -> (Vec<String>, &'static str) {
        let r = tab_ip_parts(Some(ip));
        (r.parts, r.sep)
    }
    fn v(a: &[&str]) -> Vec<String> {
        a.iter().map(|s| s.to_string()).collect()
    }

    /// tests/tab_ip_regression.mjs: 6 shape rows + 3 IPs × 2 width rows.
    #[test]
    fn tab_ip_regression() {
        assert_eq!(t("78.129.155.92"), (v(&["78", "129", "155", "92"]), "."));
        assert_eq!(
            t("2a02:4540:a1:3790:cd15:7f7b:26be:bcd7"),
            (v(&["2a02", "4540", "…", "bcd7"]), ":")
        );
        assert_eq!(t("2001:db8::1"), (v(&["2001", "db8", "1"]), ":"));
        assert_eq!(
            t("2001:db8:85a3::8a2e:370:7334"),
            (v(&["2001", "db8", "…", "7334"]), ":")
        );
        assert_eq!(t("::ffff:10.0.0.1"), (v(&["10", "0", "0", "1"]), "."));
        assert_eq!(t("…"), (v(&["…"]), ""));
        for ip in [
            "2a02:4540:a1:3790:cd15:7f7b:26be:bcd7",
            "fe80:1234:5678:9abc:def0:1234:5678:9abc",
            "255.255.255.255",
        ] {
            let (parts, sep) = t(ip);
            assert!(parts.iter().all(|p| crate::js_len(p) <= 4), "{ip}");
            assert!(crate::js_len(&parts.join(sep)) <= 16, "{ip}");
        }
        assert_eq!(tab_ip_parts(None).parts, v(&[""]));
        assert_eq!(t("::FFFF:1.2.3.4").1, ".");
    }
}
