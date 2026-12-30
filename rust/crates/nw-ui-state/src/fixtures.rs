//! FAKE engine snapshots for previews, screenshots and screen tests. Every
//! value is invented (TEST-NET IPs 192.0.2.x / 198.51.100.x / 203.0.113.x,
//! example.com hosts, fake account ids). Never real data, never a secret.
//!
//! `all(now_ms)` returns every named scenario; screen owners render each one
//! in their preview and screenshot test. Message shapes follow
//! F2-sidecar.md §4 exactly (they go through the real reducer).

use super::{Mode, Sheet, UiState};
use serde_json::{Value, json};

fn st(msgs: &[Value], now_ms: f64) -> UiState {
    let mut s = UiState {
        boot_ms: now_ms - 10_000.0,
        ..UiState::default()
    };
    for m in msgs {
        s.apply(m, now_ms);
    }
    s
}

pub fn hello() -> Value {
    json!({"t": "hello", "pid": 4242, "refresh": 3})
}
pub fn ready() -> Value {
    json!({"t": "ready"})
}

pub fn net(ip: &str, cc: &str, country: &str) -> Value {
    json!({"t": "net", "ip": ip, "ip2": "198.51.100.23", "local": "192.168.1.34",
        "gw": "192.168.1.1", "flag": "", "country": country, "code": cc,
        "flag2": "", "country2": "Germany", "code2": "DE", "isp": "Example Transit GmbH",
        "vpn": true, "changed": false, "ping1": "23ms", "ping2": "41ms", "loss1": 0, "loss2": 0,
        "ping1_ms": 23, "ping2_ms": 41, "host1": "1.1.1.1", "host2": "8.8.8.8",
        "clock": "1:30:05 pm"})
}

pub fn hw() -> Value {
    json!({"t": "hw", "cpu": 37.0, "ram": 71.5, "gpu": 12.0, "gpu_raw": "12%",
        "hist": {"cpu": [10, 20, 37], "ram": [70, 71, 71.5], "gpu": [5, 9, 12]}})
}
pub fn tz(suspect: bool) -> Value {
    json!({"t": "tz", "tz": "W. Europe Standard Time", "suspect": suspect, "tz_code": "DE"})
}
pub fn tehran() -> Value {
    json!({"t": "tehran", "time": "4:00 pm"})
}
pub fn netstate(up: bool, busy: bool) -> Value {
    json!({"t": "netstate", "up": up, "busy": busy})
}
pub fn checks_done() -> Value {
    json!({"t": "checks", "asn": "AS64500", "isp": "Example Transit GmbH", "proxy": false,
        "hosting": true, "host": "vpn-exit-1.example.com",
        "dns": ["192.0.2.53 Germany", "10.0.0.1 (private)"], "dns_leak": false, "score": 82})
}
pub fn checks_loading() -> Value {
    json!({"t": "checks", "loading": true})
}
pub fn checks_failed() -> Value {
    json!({"t": "checks", "failed": true})
}

pub fn providers() -> Value {
    json!({"t": "ai_providers", "err": "", "providers": [
        {"id": "claude", "name": "Claude Code", "status": "live", "auth": "oauth-cli", "hint": "Run 'claude' and complete the browser login, then import.", "login": true},
        {"id": "codex", "name": "OpenAI Codex / ChatGPT", "status": "live", "auth": "oauth-cli", "hint": "Run 'codex login' and complete the browser login, then import.", "login": true},
        {"id": "cursor", "name": "Cursor", "status": "live", "auth": "oauth-app", "hint": "Log in inside the Cursor app, then import its session token.", "login": false},
        {"id": "copilot", "name": "GitHub Copilot", "status": "live", "auth": "oauth-token", "hint": "Log in with 'gh auth login', then import the OAuth token.", "login": false},
        {"id": "windsurf", "name": "Windsurf", "status": "planned", "auth": "app", "hint": "Planned."}
    ]})
}

fn acct(
    id: &str,
    provider: &str,
    label: &str,
    status: &str,
    usage: Value,
    error: Value,
    needs_login: bool,
) -> Value {
    json!({"id": id, "provider": provider, "label": label, "status": status, "usage": usage,
        "error": error, "expires_at": 1_900_000_000i64, "needs_login": needs_login,
        "billing_identity": null,
        "subscription": {"status": "known", "event": "renews", "at": "2027-01-10T00:00:00Z",
            "source": "api", "checked_at": 1_800_000_000i64}})
}

pub fn accounts_rows() -> Value {
    json!([
        acct(
            "acc-claude-1",
            "claude",
            "Claude work",
            "ok",
            json!({"plan": "MAX", "session_pct": 34.0, "session_reset": "2h 27m",
                   "week_pct": 74.0, "week_reset": "3d 4h", "model_pct": 91.0, "model_reset": "3d 4h",
                   "model_name": "Opus"}),
            Value::Null,
            false
        ),
        acct(
            "acc-codex-1",
            "codex",
            "ChatGPT home",
            "ok",
            json!({"plan": "PLUS", "sess_pct": 12.0, "sess_reset_ts": "4h 2m",
                   "week_pct": 55.0, "week_reset_ts": "6d 1h"}),
            Value::Null,
            false
        ),
        acct(
            "acc-claude-2",
            "claude",
            "Claude spare",
            "error",
            Value::Null,
            json!("LOGIN_EXPIRED:claude"),
            true
        ),
        acct(
            "acc-copilot-1",
            "copilot",
            "Copilot",
            "error",
            Value::Null,
            json!("offline (timeout)"),
            false
        ),
        acct(
            "acc-windsurf-1",
            "windsurf",
            "Windsurf",
            "planned",
            Value::Null,
            json!("not supported yet"),
            false
        ),
    ])
}

pub fn ai_reading() -> Value {
    json!({"t": "ai", "stale": false, "age": 0, "status": null, "off": false,
        "claude": {"err": "", "setup": false, "plan": "MAX", "model_name": "Opus",
            "session_pct": 34.0, "week_pct": 74.0, "model_pct": 91.0,
            "session_reset": "2h 27m", "week_reset": "3d 4h", "model_reset": "3d 4h"},
        "codex": {"err": "", "setup": false, "plan": "PLUS", "limit_reached": false,
            "sess_pct": 12.0, "week_pct": 55.0, "sess_reset_ts": "4h 2m", "week_reset_ts": "6d 1h"},
        "accounts": accounts_rows(), "polled_at": "1:29 pm", "retry": 0})
}
pub fn ai_off() -> Value {
    json!({"t": "ai", "off": true, "reason": "VPN required"})
}
pub fn ai_polling() -> Value {
    json!({"t": "ai", "status": "polling", "off": false})
}
pub fn ai_wait() -> Value {
    json!({"t": "ai", "status": "wait", "seconds": 540, "reason": "rate limited"})
}

/// The full startup message sequence (hello..hist) a healthy engine emits.
pub fn base() -> Vec<Value> {
    let mut v = vec![
        hello(),
        ready(),
        net("203.0.113.47", "DE", "Germany"),
        hw(),
        tz(false),
        tehran(),
        netstate(true, false),
        providers(),
        ai_reading(),
        checks_done(),
    ];
    v.push(json!({"t": "hist", "items": [
        {"at": "2026-12-16 09:01:00", "ip": "203.0.113.10"},
        {"at": "2026-12-16 10:12:44", "ip": "203.0.113.47"}]}));
    v
}

/// Every named scenario, deterministic for a given `now_ms`.
pub fn all(now_ms: f64) -> Vec<(&'static str, UiState)> {
    let b = base();
    let mut out = Vec::new();

    out.push(("full", st(&b, now_ms)));

    let mut compact = st(&b, now_ms);
    compact.mode = Mode::Compact;
    compact.compact = true;
    compact.picks = vec![
        nw_uilogic::usage::Pick {
            id: "acc-claude-1".into(),
            week: true,
            keys: None,
        },
        nw_uilogic::usage::Pick {
            id: "acc-codex-1".into(),
            week: false,
            keys: None,
        },
    ];
    out.push(("compact", compact.clone()));

    let mut mini = compact.clone();
    mini.mode = Mode::Mini;
    out.push(("mini_top", mini.clone()));
    let mut mini_left = mini.clone();
    mini_left.edge = super::Edge::Left;
    out.push(("mini_left", mini_left));

    let mut changed = st(&b, now_ms);
    changed.apply(&net("203.0.113.99", "NL", "Netherlands"), now_ms);
    out.push(("ip_changed", changed));

    let mut booting = st(&[hello(), ready()], now_ms);
    booting.boot_ms = now_ms;
    out.push(("booting_empty", booting));

    let mut off = st(&b, now_ms);
    off.apply(&ai_off(), now_ms);
    off.apply(&net("192.0.2.200", "IR", "Iran"), now_ms);
    off.apply(&tz(true), now_ms);
    out.push(("ai_off_iran", off));

    let mut wait = st(&b, now_ms);
    wait.apply(&ai_wait(), now_ms);
    wait.apply(&checks_loading(), now_ms);
    wait.apply(&netstate(false, true), now_ms);
    out.push(("ai_wait_checks_loading_net_busy", wait));

    let mut failed = st(&b, now_ms);
    failed.apply(&checks_failed(), now_ms);
    failed.apply(
        &json!({"t": "error", "where": "net", "err": "timed out"}),
        now_ms,
    );
    out.push(("checks_failed", failed));

    let mut acc = st(&b, now_ms);
    acc.selected_account = Some("acc-claude-1".into());
    out.push(("accounts_selected", acc.clone()));
    let mut acc2 = acc.clone();
    acc2.selected_account = Some("acc-claude-2".into());
    out.push(("accounts_login_expired", acc2));
    let mut add = acc.clone();
    add.sheet = Sheet::AddProvider;
    out.push(("accounts_add_sheet", add));
    let mut warn = acc.clone();
    warn.sheet = Sheet::SignInWarning {
        provider: "claude".into(),
        account_id: None,
    };
    out.push(("accounts_signin_warning", warn));
    let mut ren = acc.clone();
    ren.sheet = Sheet::Rename {
        id: "acc-claude-1".into(),
        draft: "Claude work 2".into(),
    };
    out.push(("accounts_rename", ren));
    let mut rm = acc.clone();
    rm.sheet = Sheet::RemoveConfirm {
        id: "acc-codex-1".into(),
    };
    out.push(("accounts_remove_confirm", rm));

    let mut pick = compact.clone();
    pick.sheet = Sheet::Picker;
    pick.picks_draft = Some(pick.picks.clone());
    out.push(("picker_open", pick));

    let mut small = st(&b, now_ms);
    small.scale = 0.6;
    out.push(("scale_60_solo", small));
    let mut big = st(&b, now_ms);
    big.scale = 1.6;
    big.resize_mode = true;
    out.push(("scale_160_resize_band", big));

    let mut v6 = mini.clone();
    v6.apply(
        &net("2001:db8:85a3::8a2e:370:7334", "DE", "Germany"),
        now_ms,
    );
    out.push(("mini_ipv6", v6));

    let mut locked = st(&b, now_ms);
    locked.locked = true;
    out.push(("locked", locked));

    let mut pets = st(&b, now_ms);
    pets.sheet = Sheet::Pets;
    out.push(("pets_settings", pets));

    let mut dns = st(&b, now_ms);
    dns.dns = serde_json::json!({
        "t": "dns",
        "current": {"id": "shecan", "name": "Shecan",
                    "servers": ["178.22.122.100", "185.51.200.2"], "auto": false},
        "previous": {"name": "Automatic", "servers": ["192.168.1.1"]},
        "resolvers": [
            {"id": "shecan", "name": "Shecan", "servers": ["178.22.122.100", "185.51.200.2"],
             "kind": "unblock", "custom": false, "doh": true, "ms": 24, "loss": 0},
            {"id": "cloudflare", "name": "Cloudflare", "servers": ["1.1.1.1", "1.0.0.1"],
             "kind": "public", "custom": false, "doh": true, "ms": 112, "loss": 20},
        ],
        "rules": [], "network": {"key": "k", "name": "Wi-Fi", "profile": null},
        "encrypt": false, "caps": {"doh": true, "rules": true, "note": null}, "vpn": false,
    });
    out.push(("dns_row", dns.clone()));
    dns.sheet = Sheet::Dns;
    out.push(("dns_sheet", dns));

    let mut upd = st(&b, now_ms);
    upd.update = Some(nw_updater::View {
        state: nw_updater::UpdaterState::Available {
            version: "0.2.0".into(),
            notes: "Faster start.\nFixes tab drag.".into(),
        },
        note: None,
    });
    upd.sheet = Sheet::Update;
    out.push(("update_available", upd.clone()));
    let mut newest = upd.clone();
    if let Some(v) = newest.update.as_mut() {
        v.note = Some(nw_updater::NEWEST_NOTE.into());
    }
    out.push(("update_newest", newest));
    let mut dl = upd.clone();
    dl.update = Some(nw_updater::View {
        state: nw_updater::UpdaterState::Downloading { pct: 42 },
        note: None,
    });
    out.push(("update_downloading", dl));

    out
}

/// One scenario by name (preview CLI: `--scenario <name>`).
pub fn by_name(name: &str, now_ms: f64) -> Option<UiState> {
    all(now_ms)
        .into_iter()
        .find(|(n, _)| *n == name)
        .map(|(_, s)| s)
}
