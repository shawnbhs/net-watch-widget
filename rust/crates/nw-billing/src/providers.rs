//! Provider table, partitions, URL allow-list and account binding
//! (billing.js:14-57, 174-179, 273-280).

use std::collections::HashMap;

use serde_json::{Map, Value};
use sha2::{Digest, Sha256};

/// billing.js:14 — a reading older than this is stale.
pub const MAX_AGE_MS: f64 = 24.0 * 60.0 * 60.0 * 1000.0;
/// billing.js:15 — collector race timeout.
pub const COLLECT_TIMEOUT_MS: u64 = 10_000;
/// billing.js:16 — `JSON.stringify(raw).length` cap (UTF-16 units).
pub const MAX_RESULT_CHARS: usize = 65_536;
/// billing.js:18 — isolated world the collector runs in.
pub const ISOLATED_WORLD: u32 = 1999;

/// Collector kind (billing.js:20-33 `kind`).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    ClaudeJson,
    Dom,
}

/// One frozen provider spec (billing.js:20-36).
#[derive(Debug, PartialEq, Eq)]
pub struct Provider {
    pub key: &'static str,
    pub start: &'static str,
    pub kind: Option<Kind>,
    pub hosts: &'static [&'static str],
}

/// billing.js:20-33, same order. `const` = frozen (billing.js:35-36).
pub const PROVIDERS: [Provider; 5] = [
    Provider {
        key: "claude",
        start: "https://claude.ai/settings/billing",
        kind: Some(Kind::ClaudeJson),
        hosts: &[
            "claude.ai",
            "challenges.cloudflare.com",
            "accounts.google.com",
        ],
    },
    // Cursor renewal is a Bearer RPC, not a browser route: no collector.
    Provider {
        key: "cursor",
        start: "https://cursor.com/dashboard",
        kind: None,
        hosts: &["cursor.com", "authenticator.cursor.sh"],
    },
    Provider {
        key: "google",
        start: "https://one.google.com/settings",
        kind: Some(Kind::Dom),
        hosts: &[
            "one.google.com",
            "accounts.google.com",
            "myaccount.google.com",
            "payments.google.com",
            "www.gstatic.com",
            "ssl.gstatic.com",
        ],
    },
    Provider {
        key: "replit",
        start: "https://replit.com/settings/billing",
        kind: Some(Kind::Dom),
        hosts: &["replit.com"],
    },
    Provider {
        key: "copilot",
        start: "https://github.com/settings/billing",
        kind: Some(Kind::Dom),
        hosts: &[
            "github.com",
            "github.githubassets.com",
            "avatars.githubusercontent.com",
        ],
    },
];

/// Own-key lookup (`PROVIDERS[name]`). Unlike the JS object literal,
/// inherited names such as `constructor` are NOT providers (see report).
pub fn provider(key: &str) -> Option<&'static Provider> {
    PROVIDERS.iter().find(|p| p.key == key)
}

/// billing.js:45-48 `partitionFor`.
pub fn partition_for(provider: &str, account_id: &str) -> String {
    let digest = Sha256::digest(format!("{provider}\0{account_id}").as_bytes());
    let hex = hex::encode(digest);
    format!("persist:nw-billing-{provider}-{}", &hex[..24])
}

/// Per-account isolated data dir name for a partition (WebView2
/// `--user-data-folder`): the partition minus `persist:` (no `:` on NTFS).
pub fn data_dir_name(partition: &str) -> &str {
    partition.strip_prefix("persist:").unwrap_or(partition)
}

/// A strictly parsed `https://host[:443]/path` URL.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct HttpsUrl {
    pub host: String,
    pub path: String,
}

/// Strict subset of the WHATWG parser (same policy as
/// `nw_shelllogic::cmd::validate_open_url`): https only, no userinfo, only
/// the default port; anything the browser would *repair* (tabs, `\`,
/// percent-escapes, IDN, non-ASCII) is refused instead of repaired.
pub(crate) fn parse_https(raw: &str) -> Option<HttpsUrl> {
    let s = raw.trim_matches(|c: char| c <= ' ');
    let (scheme, rest) = s.split_once(':')?;
    if !scheme.eq_ignore_ascii_case("https") {
        return None;
    }
    let rest = rest.strip_prefix("//")?;
    let end = rest.find(['/', '?', '#']).unwrap_or(rest.len());
    let (authority, tail) = rest.split_at(end);
    if authority.is_empty() || authority.contains(['@', '\\', '%', '[', ']']) {
        return None;
    }
    let (host, port) = match authority.split_once(':') {
        Some((h, p)) => (h, Some(p)),
        None => (authority, None),
    };
    if let Some(p) = port {
        let default = p.is_empty()
            || (p.bytes().all(|b| b.is_ascii_digit()) && p.trim_start_matches('0') == "443");
        if !default {
            return None;
        }
    }
    if host.is_empty() || !host.is_ascii() {
        return None;
    }
    if tail
        .chars()
        .any(|c| !c.is_ascii() || c <= ' ' || c == '\u{7f}' || c == '\\')
    {
        return None;
    }
    let path_end = tail.find(['?', '#']).unwrap_or(tail.len());
    let path = if path_end == 0 {
        "/"
    } else {
        &tail[..path_end]
    };
    Some(HttpsUrl {
        host: host.to_ascii_lowercase(),
        path: path.to_string(),
    })
}

/// billing.js:50-57 `allowedUrl`: https, no user/pass/port, exact host in the
/// provider's list.
pub fn allowed_url(provider_key: &str, raw: &str) -> bool {
    let Some(spec) = provider(provider_key) else {
        return false;
    };
    parse_https(raw).is_some_and(|u| spec.hosts.contains(&u.host.as_str()))
}

/// Navigation hooks (billing.js:205-211 `will-navigate` / `will-redirect` /
/// `will-frame-navigate`): stop unless allowed.
pub fn navigation_allowed(provider_key: &str, raw: &str) -> bool {
    allowed_url(provider_key, raw)
}

/// One bound account (billing.js:174-179). `expected_identity` is the
/// sidecar row's `billing_identity`; it is never printed (custom Debug).
#[derive(Clone, PartialEq, Eq)]
pub struct Account {
    pub provider: &'static str,
    pub account_id: String,
    pub expected_identity: Option<String>,
}

impl std::fmt::Debug for Account {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Account")
            .field("provider", &self.provider)
            .field("account_id", &self.account_id)
            .field(
                "expected_identity",
                &self.expected_identity.as_ref().map(|_| "<set>"),
            )
            .finish()
    }
}

/// billing.js:174 `ACCOUNT_KEYS`.
const ACCOUNT_KEYS: [&str; 3] = ["provider", "accountId", "expectedIdentity"];

/// JS `/^[\w.@:-]{1,128}$/` (ASCII `\w`).
fn valid_account_id(s: &str) -> bool {
    (1..=128).contains(&s.len())
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '_' | '.' | '@' | ':' | '-'))
}

impl Account {
    /// billing.js:175-179 `validAccount`: only the three keys, a known
    /// provider, an id matching `^[\w.@:-]{1,128}$`, identity absent or a
    /// string (JSON `null` is NOT absent: `typeof null` is `object`).
    pub fn from_value(v: &Value) -> Option<Account> {
        let o = v.as_object()?;
        if !o.keys().all(|k| ACCOUNT_KEYS.contains(&k.as_str())) {
            return None;
        }
        let spec = provider(o.get("provider")?.as_str()?)?;
        let id = o.get("accountId")?.as_str()?;
        if !valid_account_id(id) {
            return None;
        }
        let expected_identity = match o.get("expectedIdentity") {
            None => None,
            Some(Value::String(s)) => Some(s.clone()),
            Some(_) => return None,
        };
        Some(Account {
            provider: spec.key,
            account_id: id.to_string(),
            expected_identity,
        })
    }

    /// The `{provider, accountId[, expectedIdentity]}` object billing.js takes.
    pub fn to_value(&self) -> Value {
        let mut m = Map::new();
        m.insert("provider".into(), self.provider.into());
        m.insert("accountId".into(), self.account_id.clone().into());
        if let Some(e) = &self.expected_identity {
            m.insert("expectedIdentity".into(), e.clone().into());
        }
        Value::Object(m)
    }
}

/// billing.js:273-280 `billingAccount`: bind from sidecar rows; the renderer
/// supplies only the id.
pub fn billing_account(rows: &HashMap<String, Value>, id: &str) -> Option<Account> {
    let row = rows.get(id)?;
    if row.get("id").and_then(Value::as_str) != Some(id) {
        return None;
    }
    let spec = provider(row.get("provider")?.as_str()?)?;
    let expected_identity = row
        .get("billing_identity")
        .and_then(Value::as_str)
        .filter(|s| !s.is_empty())
        .map(str::to_string);
    let a = Account {
        provider: spec.key,
        account_id: id.to_string(),
        expected_identity,
    };
    Account::from_value(&a.to_value())
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn partition_matches_node_sha256() {
        // python: sha256(b'claude\x00local-1').hexdigest()[:24]
        assert_eq!(
            partition_for("claude", "local-1"),
            "persist:nw-billing-claude-2db133f10b9197c5a5c95d32"
        );
        // billing_regression.mjs:43-45
        assert_eq!(partition_for("claude", "a"), partition_for("claude", "a"));
        assert_ne!(partition_for("claude", "a"), partition_for("claude", "b"));
        assert_ne!(partition_for("claude", "a"), partition_for("cursor", "a"));
        assert_eq!(
            data_dir_name(&partition_for("claude", "local-1")),
            "nw-billing-claude-2db133f10b9197c5a5c95d32"
        );
    }

    #[test]
    fn allow_list() {
        // billing_regression.mjs:46-48
        for url in [
            "http://claude.ai",
            "https://claude.ai.evil.test",
            "https://user:pw@claude.ai/",
            "file:///x",
            "https://claude.ai:444/",
        ] {
            assert!(!allowed_url("claude", url), "{url}");
        }
        assert!(allowed_url("claude", "https://claude.ai/settings/billing"));
        assert!(allowed_url("claude", "https://accounts.google.com/signin"));
        // own edge cases
        assert!(allowed_url("claude", "https://CLAUDE.AI:443/x"));
        assert!(!allowed_url("claude", "https://claude.ai./"));
        assert!(!allowed_url(
            "claude",
            "https://evil.test/https://claude.ai"
        ));
        assert!(!allowed_url("cursor", "https://claude.ai/"));
        assert!(!allowed_url("codex", "https://claude.ai/"));
        assert!(!allowed_url("constructor", "https://claude.ai/"));
        assert!(!allowed_url("claude", "https://claude.ai\\@evil.test/"));
        assert!(!allowed_url("claude", "https://clau%64e.ai/"));
        assert!(navigation_allowed("copilot", "https://github.com/login"));
        assert!(!navigation_allowed("copilot", "https://evil.test/"));
    }

    #[test]
    fn table_is_frozen_and_complete() {
        let keys: Vec<_> = PROVIDERS.iter().map(|p| p.key).collect();
        assert_eq!(keys, ["claude", "cursor", "google", "replit", "copilot"]);
        assert_eq!(provider("cursor").map(|p| p.kind), Some(None));
        assert_eq!(provider("google").map(|p| p.hosts.len()), Some(6));
        for p in &PROVIDERS {
            assert!(allowed_url(p.key, p.start), "{}", p.key);
        }
    }

    #[test]
    fn valid_account_rules() {
        let ok = json!({"provider":"claude","accountId":"local-1"});
        assert!(Account::from_value(&ok).is_some());
        // billing_regression.mjs:107 — an extra key is invalid
        assert!(
            Account::from_value(
                &json!({"provider":"claude","accountId":"local-1","url":"https://evil.test/"})
            )
            .is_none()
        );
        assert!(Account::from_value(&json!({"provider":"codex","accountId":"a"})).is_none());
        assert!(Account::from_value(&json!({"provider":"claude","accountId":""})).is_none());
        assert!(
            Account::from_value(&json!({"provider":"claude","accountId":"a".repeat(129)}))
                .is_none()
        );
        assert!(
            Account::from_value(&json!({"provider":"claude","accountId":"a".repeat(128)}))
                .is_some()
        );
        assert!(Account::from_value(&json!({"provider":"claude","accountId":"a/b"})).is_none());
        assert!(
            Account::from_value(
                &json!({"provider":"claude","accountId":"a","expectedIdentity":null})
            )
            .is_none()
        );
        assert!(Account::from_value(&json!(["claude"])).is_none());
        let a = Account::from_value(
            &json!({"provider":"claude","accountId":"u@x:1","expectedIdentity":"p@example.test"}),
        );
        let a = a.unwrap();
        assert!(!format!("{a:?}").contains("p@example.test"));
        assert_eq!(
            a.to_value(),
            json!({"provider":"claude","accountId":"u@x:1","expectedIdentity":"p@example.test"})
        );
    }

    #[test]
    fn billing_account_binds_from_rows() {
        // j1_regression.mjs:25-28
        let rows: HashMap<String, Value> = [(
            "a1".to_string(),
            json!({"id":"a1","provider":"claude","billing_identity":"p@example.test"}),
        )]
        .into();
        assert_eq!(
            billing_account(&rows, "a1").map(|a| a.to_value()),
            Some(json!({"provider":"claude","accountId":"a1","expectedIdentity":"p@example.test"}))
        );
        assert!(billing_account(&rows, "missing").is_none());
        let codex: HashMap<String, Value> =
            [("x".to_string(), json!({"id":"x","provider":"codex"}))].into();
        assert!(billing_account(&codex, "x").is_none());
        // row id must equal the key; empty identity is dropped
        let odd: HashMap<String, Value> = [
            ("k".to_string(), json!({"id":"other","provider":"claude"})),
            (
                "e".to_string(),
                json!({"id":"e","provider":"claude","billing_identity":""}),
            ),
        ]
        .into();
        assert!(billing_account(&odd, "k").is_none());
        assert_eq!(
            billing_account(&odd, "e").map(|a| a.to_value()),
            Some(json!({"provider":"claude","accountId":"e"}))
        );
    }
}
