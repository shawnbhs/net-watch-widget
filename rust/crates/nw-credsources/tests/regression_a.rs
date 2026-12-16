//! Rows 1-40 of tests/ai_credsources_regression.py: sandbox, read-only proof,
//! concurrency, per-vendor extraction, failure reasons, totality.
mod common;
use common::*;
use nw_credsources::*;
use rusqlite::{Connection, OpenFlags};

// ── sandbox ──────────────────────────────────────────────────────────────────

#[test]
fn t_locations_inside_sandbox() {
    let sb = Sandbox::new();
    with_ctx(&sb, None, |c| {
        let root = sb.root().to_string_lossy().to_lowercase();
        for s in provider_slugs() {
            for l in cred_locations(c, s) {
                if l.kind == KIND_ENV || l.kind == KIND_CLI {
                    continue;
                }
                assert!(
                    l.path.to_lowercase().starts_with(&root),
                    "{s} escaped: {}",
                    l.path
                );
            }
        }
    });
}

/// Python armed a socket/urlopen tripwire; here the crate has no network
/// dependency at all, so the "tripwire" is a structural check of the manifest.
#[test]
fn t_tripwire_armed() {
    let toml = include_str!("../Cargo.toml");
    for net in ["reqwest", "ureq", "hyper", "nw-transport"] {
        assert!(!toml.contains(net), "network crate {net} linked");
    }
}

/// Subprocess tripwire: a scan never reaches the gh seam.
#[test]
fn t_subprocess_tripwire_installed() {
    let sb = Sandbox::new();
    sb.build(&fake_jwt());
    let spy = SpyGh::default();
    with_ctx(&sb, Some(&spy), |c| {
        exercise_all(c);
        let _ = describe(c, "copilot");
        let _ = ui_rows(c, |_, _| (false, None, None));
    });
    assert!(
        spy.calls.borrow().is_empty(),
        "scan spawned: {:?}",
        spy.calls.borrow()
    );
}

// ── read-only claim ──────────────────────────────────────────────────────────

#[test]
fn t_readonly_fingerprints() {
    let sb = Sandbox::new();
    sb.build(&fake_jwt());
    sb.make_copilot_authdb();
    let before = fingerprint(sb.root());
    assert!(!before.is_empty());
    with_ctx(&sb, None, exercise_all);
    assert_eq!(before, fingerprint(sb.root()));
}

#[test]
fn t_no_sidecars_after_reads() {
    let sb = Sandbox::new();
    sb.build(&fake_jwt());
    with_ctx(&sb, None, exercise_all);
    assert!(sidecars(sb.root()).is_empty());
}

#[test]
fn t_ro_uri_refuses_write() {
    let sb = Sandbox::new();
    sb.build(&fake_jwt());
    let uri = ro_uri(&sb.cursor_db());
    assert!(
        uri.contains("mode=ro") && !uri.contains("immutable"),
        "{uri}"
    );
    let con = Connection::open_with_flags(
        &uri,
        OpenFlags::SQLITE_OPEN_READ_ONLY | OpenFlags::SQLITE_OPEN_URI,
    )
    .unwrap();
    assert!(
        con.execute("INSERT INTO ItemTable VALUES ('x', 'y')", [])
            .is_err()
    );
    // Even a handle asking for read-write gets a read-only db from mode=ro.
    let rw = Connection::open_with_flags(
        &uri,
        OpenFlags::SQLITE_OPEN_READ_WRITE | OpenFlags::SQLITE_OPEN_URI,
    )
    .unwrap();
    assert!(
        rw.execute("INSERT INTO ItemTable VALUES ('x', 'y')", [])
            .is_err()
    );
}

#[test]
fn t_sqlite_vendors_both_covered() {
    let sb = Sandbox::new();
    sb.build(&fake_jwt());
    with_ctx(&sb, None, |c| {
        assert!(read_cred(c, "cursor", false).is_ok());
        assert!(read_cred(c, "windsurf", false).is_ok());
    });
}

// ── concurrency ──────────────────────────────────────────────────────────────

#[test]
fn t_concurrent_cursor() {
    let sb = Sandbox::new();
    sb.build(&fake_jwt());
    let r = with_db_held(&sb.cursor_db(), || {
        with_ctx(&sb, None, |c| read_cred(c, "cursor", false))
    });
    assert_eq!(r.unwrap()["cursorAuth"]["accessToken"], fake_jwt());
}

#[test]
fn t_concurrent_windsurf() {
    let sb = Sandbox::new();
    sb.build(&fake_jwt());
    let r = with_db_held(&sb.windsurf_db(), || {
        with_ctx(&sb, None, |c| read_cred(c, "windsurf", false))
    });
    assert_eq!(r.unwrap()["windsurfAuth"]["apiKey"], FAKE_WINDSURF);
}

#[test]
fn t_concurrent_no_sidecars() {
    let sb = Sandbox::new();
    sb.build(&fake_jwt());
    with_db_held(&sb.cursor_db(), || {
        with_ctx(&sb, None, |c| read_cred(c, "cursor", false))
    })
    .unwrap();
    assert!(sidecars(sb.root()).is_empty());
}

#[test]
fn t_concurrent_fingerprints() {
    let sb = Sandbox::new();
    sb.build(&fake_jwt());
    let before = fingerprint(sb.root());
    with_db_held(&sb.cursor_db(), || {
        with_ctx(&sb, None, |c| read_cred(c, "cursor", false))
    })
    .unwrap();
    with_db_held(&sb.windsurf_db(), || {
        with_ctx(&sb, None, windsurf_cached_plan)
    });
    assert_eq!(before, fingerprint(sb.root()));
}

// ── per-vendor extraction ───────────────────────────────────────────────────

fn built() -> Sandbox {
    let sb = Sandbox::new();
    sb.build(&fake_jwt());
    sb
}

#[test]
fn t_cursor_token() {
    let sb = built();
    with_ctx(&sb, None, |c| {
        assert_eq!(
            read_cred(c, "cursor", false).unwrap()["cursorAuth"]["accessToken"],
            fake_jwt()
        )
    });
}

#[test]
fn t_cursor_user_id() {
    let sb = built();
    let want = FAKE_CURSOR_SUB.split('|').nth(1).unwrap();
    with_ctx(&sb, None, |c| {
        assert_eq!(
            read_cred(c, "cursor", false).unwrap()["cursorAuth"]["userId"],
            want
        )
    });
}

#[test]
fn t_cursor_malformed_jwt() {
    let sb = Sandbox::new();
    sb.build(FAKE_JWT_BROKEN);
    with_ctx(&sb, None, |c| {
        if let Ok(v) = read_cred(c, "cursor", false) {
            assert!(v["cursorAuth"]["userId"].is_null(), "user id invented");
        }
    });
}

#[test]
fn t_copilot_token() {
    let sb = built();
    with_ctx(&sb, None, |c| {
        assert_eq!(
            read_cred(c, "copilot", false).unwrap()["copilotAuth"]["oauth_token"],
            FAKE_COPILOT
        )
    });
}

#[test]
fn t_copilot_host_preference() {
    let sb = built();
    with_ctx(&sb, None, |c| {
        let v = read_cred(c, "copilot", false).unwrap();
        assert!(
            v["copilotAuth"]["host"]
                .as_str()
                .unwrap()
                .starts_with("github.com")
        );
    });
}

#[test]
fn t_windsurf_apikey() {
    let sb = built();
    with_ctx(&sb, None, |c| {
        assert_eq!(
            read_cred(c, "windsurf", false).unwrap()["windsurfAuth"]["apiKey"],
            FAKE_WINDSURF
        )
    });
}

#[test]
fn t_windsurf_email() {
    let sb = built();
    with_ctx(&sb, None, |c| {
        assert_eq!(
            read_cred(c, "windsurf", false).unwrap()["windsurfAuth"]["email"],
            FAKE_EMAIL
        )
    });
}

#[test]
fn t_windsurf_plan_document() {
    let sb = built();
    with_ctx(&sb, None, |c| {
        let r = windsurf_cached_plan(c);
        assert_eq!(r["ok"], true, "{}", r["reason"]);
        assert_eq!(r["plan"], plan_doc());
    });
}

#[test]
fn t_windsurf_plan_age() {
    let sb = built();
    with_ctx(&sb, None, |c| {
        let age = windsurf_cached_plan(c)["age_seconds"].as_f64().unwrap();
        assert!(age >= STALE_AGE - 60.0, "{age}");
    });
}

#[test]
fn t_windsurf_plan_stale_flag() {
    let sb = built();
    with_ctx(&sb, None, |c| {
        assert_eq!(windsurf_cached_plan(c)["stale"], true)
    });
}

#[test]
fn t_devin_api_key() {
    let sb = built();
    with_ctx(&sb, None, |c| {
        assert_eq!(
            read_cred(c, "devin", false).unwrap()["devinAuth"]["api_key"],
            FAKE_DEVIN
        )
    });
}

#[test]
fn t_kimi_credentials() {
    let sb = built();
    with_ctx(&sb, None, |c| {
        assert_eq!(
            read_cred(c, "kimi", false).unwrap()["kimiAuth"]["credentials"]["access_token"],
            FAKE_KIMI_ACCESS
        )
    });
}

#[test]
fn t_kimi_device_id() {
    let sb = built();
    with_ctx(&sb, None, |c| {
        assert_eq!(
            read_cred(c, "kimi", false).unwrap()["kimiAuth"]["device_id"],
            FAKE_DEVICE_ID
        )
    });
}

#[test]
fn t_kimi_device_id_missing_is_reported() {
    let sb = built();
    std::fs::remove_file(sb.kimi_device()).unwrap();
    with_ctx(&sb, None, |c| {
        let v = read_cred(c, "kimi", false).expect("whole login refused over a missing header");
        let km = v["kimiAuth"].as_object().unwrap();
        assert!(km.contains_key("device_id_missing") && !km.contains_key("device_id"));
    });
}

#[test]
fn t_cline_env_only() {
    let sb = built();
    with_ctx(&sb, None, |c| {
        assert!(
            read_cred(c, "cline", false)
                .unwrap_err()
                .starts_with(R_NO_SOURCE)
        )
    });
}

#[test]
fn t_cline_env_present() {
    let sb = Sandbox::with_env(&[("CLINE_API_KEY", FAKE_CLINE)]);
    with_ctx(&sb, None, |c| {
        let v = read_cred(c, "cline", false).unwrap();
        assert_eq!(v["clineAuth"]["apiKey"], FAKE_CLINE);
        assert_eq!(v["clineAuth"]["source_env"], "CLINE_API_KEY");
    });
}

// ── failure reasons ─────────────────────────────────────────────────────────

fn reason_not_found(sb: &Sandbox) -> String {
    let _ = std::fs::remove_file(sb.copilot_dir().join("apps.json"));
    with_ctx(sb, None, |c| read_cred(c, "copilot", false).unwrap_err())
}
fn reason_encrypted(sb: &Sandbox) -> String {
    let _ = std::fs::remove_file(sb.copilot_dir().join("apps.json"));
    sb.make_copilot_authdb();
    with_ctx(sb, None, |c| read_cred(c, "copilot", false).unwrap_err())
}
fn reason_malformed(sb: &Sandbox) -> String {
    std::fs::write(sb.kimi_json(), b"{\x00not json at all,,,").unwrap();
    with_ctx(sb, None, |c| read_cred(c, "kimi", false).unwrap_err())
}
fn reason_missing_key(sb: &Sandbox) -> String {
    write(
        &sb.devin_toml(),
        "api_server_url = \"https://api.devin.example.invalid\"\n",
    );
    with_ctx(sb, None, |c| read_cred(c, "devin", false).unwrap_err())
}

#[test]
fn t_reason_not_found() {
    let why = reason_not_found(&built());
    assert!(
        why.starts_with(R_NOT_FOUND) && why.contains("apps.json") && why.contains("GH_TOKEN"),
        "{why}"
    );
}

#[test]
fn t_reason_encrypted() {
    let why = reason_encrypted(&built());
    assert!(
        why.starts_with(R_ENCRYPTED) && why.contains("token_ciphertext"),
        "{why}"
    );
}

#[test]
fn t_encrypted_db_not_decrypted() {
    let sb = built();
    let _ = std::fs::remove_file(sb.copilot_dir().join("apps.json"));
    sb.make_copilot_authdb();
    let before = fingerprint(&sb.copilot_dir());
    with_ctx(&sb, None, |c| {
        let _ = read_cred(c, "copilot", false);
        let _ = scan_all(c, true);
    });
    assert_eq!(before, fingerprint(&sb.copilot_dir()));
}

#[test]
fn t_reason_malformed() {
    let why = reason_malformed(&built());
    assert!(
        why.starts_with(R_MALFORMED) && why.contains("JSON"),
        "{why}"
    );
}

#[test]
fn t_reason_missing_key() {
    let why = reason_missing_key(&built());
    assert!(why.contains("windsurf_api_key"), "{why}");
}

#[test]
fn t_reasons_distinguishable() {
    let v = [
        reason_not_found(&built()),
        reason_encrypted(&built()),
        reason_malformed(&built()),
        reason_missing_key(&built()),
    ];
    let set: std::collections::HashSet<_> = v.iter().collect();
    assert_eq!(set.len(), 4);
    assert!(v.iter().all(|s| s.len() >= 30), "{v:?}");
}

#[test]
fn t_reason_unknown_provider() {
    let sb = Sandbox::new();
    with_ctx(&sb, None, |c| {
        assert!(
            read_cred(c, "definitely-not-a-vendor", false)
                .unwrap_err()
                .starts_with(R_UNKNOWN_PROVIDER)
        )
    });
}

// ── totality (string inputs; non-string junk is unrepresentable in Rust) ─────

const JUNK: [&str; 8] = [
    "",
    "   ",
    "CURSOR",
    "cursor ",
    "../../etc/passwd",
    "\0",
    "0",
    "[\"cursor\"]",
];

#[test]
fn t_totality_read_cred() {
    let sb = built();
    let long = "a".repeat(5000);
    with_ctx(&sb, None, |c| {
        for j in JUNK.iter().copied().chain([long.as_str()]) {
            assert!(
                read_cred(c, j, false)
                    .unwrap_err()
                    .starts_with(R_UNKNOWN_PROVIDER),
                "{j:?}"
            );
        }
    });
}

#[test]
fn t_totality_cred_locations() {
    let sb = built();
    with_ctx(&sb, None, |c| {
        for j in JUNK {
            assert!(cred_locations(c, j).is_empty(), "{j:?}");
        }
    });
}

#[test]
fn t_totality_read_cred_subprocess_arg() {
    let sb = built();
    with_ctx(&sb, None, |c| {
        for _ in 0..3 {
            assert!(read_cred(c, "copilot", false).is_ok());
        }
    });
}

#[test]
fn t_totality_scan_all() {
    let sb = Sandbox::new();
    with_ctx(&sb, None, |c| {
        for inc in [true, false] {
            assert_eq!(scan_all(c, inc).providers.len(), 12);
        }
    });
}

#[test]
fn t_totality_windsurf_plan() {
    let sb = Sandbox::new();
    with_ctx(&sb, None, |c| {
        assert_eq!(windsurf_cached_plan(c)["ok"], false)
    });
}

#[test]
fn t_totality_provider_slugs() {
    assert_eq!(provider_slugs().len(), 12);
}
