//! nw-providers: AI vendor registry, usage adapters, token refresh,
//! credential expiry/identity and subscription dates — a port of
//! `aiproviders.py` (2026 lines) per F3-ai.md §2.
//!
//! No socket is ever opened here: every request goes through [`AiHttp`],
//! which the controller implements over nw-transport. Credentials are
//! opaque `serde_json::Value`s; no function formats one into a string it
//! returns, and no type here has a `Debug` that prints a token.
//!
//! Every public entry point is total: it returns a dict / tuple and never
//! panics on any JSON input (F3 §10 invariants 1, 5, 10).

mod creds;
mod http;
mod identity;
mod py;
mod registry;
mod subscription;
mod usage;

pub use creds::{
    CRED_MAX_STALE, NEVER_EXPIRES, claude_oauth, codex_tokens, cred_expiry, is_unrecoverable,
    is_unrecoverable_at, jwt_exp, kimi_cred, parse_ts, token, vendor_cred,
};
pub use http::{
    AiHttp, DEAD_MARKERS, GEO_MARKERS, HTTP_TIMEOUT, HttpReply, RETRY_AFTER_MAX, Request, classify,
    failure_flags, header, is_geo_block, is_html_block, parse_retry_after, retry_after,
    usage_http_error,
};
pub use identity::{
    CLAUDE_ID_KEYS, CLAUDE_STATE_CACHE_MAX, CLAUDE_STATE_FILE, CredIdentity, claude_legacy_fp,
    claude_state_paths, cred_fingerprint, cred_fingerprint_candidates, cred_fingerprint_matches,
    cred_identity, email_digest, is_durable_fingerprint,
};
pub use py::{Dict, clamp_pct, num, pct_of};
pub use registry::{
    NOT_SUPPORTED, PROVIDERS, Provider, UNKNOWN_PROVIDER, is_live, provider, provider_ids,
};
pub use subscription::*;
pub use usage::*;

#[cfg(test)]
mod tests;
