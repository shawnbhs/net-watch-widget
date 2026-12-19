//! CLI (Claude / Codex) candidate aging and the stale-promotion fix
//! (aicredsources.py:967-1184).

use crate::Ctx;
use crate::common::*;
use crate::readers::*;
use crate::store::read_json_file;
use serde::Serialize;
use serde_json::Value;
use std::path::Path;

// aicredsources.py:970-975
pub const CAND_LIVE: &str = "live";
pub const CAND_STALE: &str = "stale";
pub const CAND_UNKNOWN_AGE: &str = "unknown-age";
pub const CAND_UNREADABLE: &str = "unreadable";
pub const CAND_UNREACHABLE: &str = "unreachable";
pub const CAND_ABSENT: &str = "absent";

/// One classified CLI credential file. Value-free by construction.
#[derive(Debug, Clone, Serialize, PartialEq)]
pub struct Candidate {
    pub path: String,
    pub state: &'static str,
    pub age_seconds: Option<f64>,
    pub expires_at: Option<f64>,
    pub expires_at_iso: Option<String>,
    pub has_refresh_key: bool,
    pub reason: Option<String>,
}

/// aicredsources.py:195-211 — injected lifetime, rejected unless positive and finite.
pub(crate) fn max_stale(c: &Ctx) -> f64 {
    c.max_stale
        .filter(|v| *v > 0.0 && v.is_finite())
        .unwrap_or(CRED_MAX_STALE)
}

/// aicredsources.py:1002-1058
pub(crate) fn cli_candidate(
    c: &Ctx,
    provider: &str,
    path: &str,
    now: Option<f64>,
) -> (Candidate, Option<Value>) {
    let mut rec = Candidate {
        path: path.to_string(),
        state: CAND_UNREADABLE,
        age_seconds: None,
        expires_at: None,
        expires_at_iso: None,
        has_refresh_key: false,
        reason: None,
    };
    let p = Path::new(path);
    let doc = match read_json_file(p) {
        Ok(d) => d,
        Err(why) => {
            rec.reason = Some(why);
            if !exists(p) {
                if cli_path_reachable(p) {
                    rec.state = CAND_ABSENT;
                } else {
                    rec.state = CAND_UNREACHABLE;
                    rec.reason = Some(format!(
                        "{R_UNREADABLE}: {path} is out of reach -- neither it nor the directory above it can be seen, \
which is what a stopped WSL distro, an unmounted share or a revoked permission looks like. \
Whether a login exists there is unknown, not absent."
                    ));
                }
            }
            return (rec, None);
        }
    };
    if !doc.is_object() {
        rec.reason = Some(format!("{R_MALFORMED}: {path} is not a JSON object"));
        return (rec, None);
    }
    rec.has_refresh_key = cli_refresh_key_present(provider, &doc);
    let exp = cli_cred_expiry(c, provider, &doc);
    rec.expires_at = exp;
    rec.expires_at_iso = iso(exp);
    let now = now.unwrap_or_else(|| c.clock.now());
    let limit = max_stale(c);
    match exp {
        None => rec.state = CAND_UNKNOWN_AGE,
        Some(exp) => {
            let age = now - exp;
            rec.age_seconds = Some(age);
            if age > limit || !rec.has_refresh_key {
                rec.state = CAND_STALE;
                let tail = if rec.has_refresh_key {
                    ""
                } else {
                    " and carries no refresh-token key"
                };
                rec.reason = Some(format!(
                    "{R_STALE}: {path} expired {:.1} days ago{tail}, which is beyond the refresh-token lifetime of \
{:.1} days -- this copy cannot be renewed and only a real re-login revives it",
                    age / 86400.0,
                    limit / 86400.0
                ));
            } else {
                rec.state = CAND_LIVE;
            }
        }
    }
    (rec, Some(doc))
}

/// aicredsources.py:1061-1079 — every candidate, classified, value-free.
pub fn cli_cred_candidates(c: &Ctx, provider: &str) -> Vec<Candidate> {
    if provider != "claude" && provider != "codex" {
        return Vec::new();
    }
    cli_locations(c, provider)
        .iter()
        .map(|l| cli_candidate(c, provider, &l.path, None).0)
        .collect()
}

/// aicredsources.py:1082-1184 — youngest still-renewable file wins; an
/// unreadable fresh copy NEVER promotes a stale one (reported as unreadable).
pub(crate) fn read_cli(c: &Ctx, provider: &str) -> Result<Value, String> {
    if c.accounts.is_none() {
        return Err(format!(
            "{R_UNREADABLE}: the aiaccounts module could not be imported, so the {provider} CLI paths are unknown"
        ));
    }
    let paths = cli_locations(c, provider);
    if paths.is_empty() {
        return Err(format!("{R_NOT_FOUND}: no candidate path for {provider}"));
    }
    let mut live: Option<(f64, Value)> = None;
    let mut unknown: Option<Value> = None;
    let (mut stale, mut blocked, mut missing) = (Vec::new(), Vec::new(), Vec::new());
    for l in &paths {
        let (cand, doc) = cli_candidate(c, provider, &l.path, None);
        match (cand.state, doc) {
            (CAND_LIVE, Some(d)) => {
                let e = cand.expires_at.unwrap_or(0.0);
                // Strictly greater: on an expiry tie the earlier (better) path wins.
                if live.as_ref().is_none_or(|(best, _)| e > *best) {
                    live = Some((e, d));
                }
            }
            (CAND_STALE, _) => stale.push(cand),
            (CAND_UNKNOWN_AGE, Some(d)) => {
                if unknown.is_none() {
                    unknown = Some(d);
                }
            }
            (CAND_ABSENT, _) => missing.push(cand),
            _ => blocked.push(cand),
        }
    }
    if let Some((_, d)) = live {
        return Ok(d);
    }
    if let Some(d) = unknown {
        return Ok(d);
    }
    if let Some(b) = blocked.first() {
        let note = stale.first().map_or(String::new(), |s| {
            format!(
                " A stale copy of this login is readable at {}, and it is deliberately NOT used: refreshing from it \
would fail and be reported as an expired login, which is not what is wrong here.",
                s.path
            )
        });
        return Err(format!(
            "{R_UNREADABLE}: {} could not be read, so the freshest {provider} credential on this machine may simply \
be out of reach. This is not an expired login.{note}",
            b.path
        ));
    }
    if let Some(s) = stale.first() {
        return Err(s.reason.clone().unwrap_or_default());
    }
    if let Some(n) = keychain_note(provider, cfg!(target_os = "macos")) {
        return Err(n.to_string());
    }
    Err(missing
        .first()
        .and_then(|m| m.reason.clone())
        .unwrap_or_else(|| format!("{R_NOT_FOUND}: no readable credential file for {provider}")))
}

/// aicredsources.py:1246-1260 — a stale copy is never named as the source.
pub(crate) fn cli_source(cands: &[Candidate], locs: &[Loc]) -> Option<String> {
    for state in [CAND_LIVE, CAND_UNKNOWN_AGE] {
        if let Some(c) = cands.iter().find(|c| c.state == state) {
            return Some(c.path.clone());
        }
    }
    locs.iter().find(|l| l.exists).map(|l| l.path.clone())
}
