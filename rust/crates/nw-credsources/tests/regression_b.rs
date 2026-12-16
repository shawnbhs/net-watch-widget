//! Rows 41-55 of tests/ai_credsources_regression.py (+ env-redirect row 1),
//! plus the CLI candidate-aging / stale-promotion checks (F3 §6.5, inv. 8).
mod common;
use common::*;
use nw_credsources::*;
use serde_json::json;

fn hits(blob: &str) -> Vec<String> {
    sentinels()
        .into_iter()
        .filter(|s| blob.contains(s.as_str()))
        .map(|s| s[..12].to_string() + "...")
        .collect()
}

fn built() -> Sandbox {
    let sb = Sandbox::with_env(&[("CLINE_API_KEY", FAKE_CLINE)]);
    sb.build(&fake_jwt());
    sb
}

#[test]
fn t_env_redirected() {
    let sb = Sandbox::new();
    let root = sb.root().to_string_lossy().into_owned();
    for k in ["APPDATA", "LOCALAPPDATA", "USERPROFILE", "HOME"] {
        assert!(sb.cfg.env_only(k).unwrap().starts_with(&root), "{k}");
    }
}

#[test]
fn t_describe_exists() {
    let sb = built();
    with_ctx(&sb, None, |c| {
        for s in provider_slugs() {
            let d = describe(c, s);
            assert_eq!(d.provider, s);
            assert!(d.known);
            assert!(
                hits(&serde_json::to_string(&d).unwrap()).is_empty(),
                "{s} leaked"
            );
        }
        assert!(!describe(c, "nope").known);
    });
}

// ── leaks ───────────────────────────────────────────────────────────────────

#[test]
fn t_leak_scan_redacted() {
    let sb = built();
    with_ctx(&sb, None, |c| {
        let blob = serde_json::to_string(&scan_all(c, false)).unwrap();
        assert!(hits(&blob).is_empty(), "LEAKED {:?}", hits(&blob));
    });
}

#[test]
fn t_leak_reasons_clean() {
    let sb = built();
    std::fs::write(sb.kimi_json(), b"{\x00broken").unwrap();
    with_ctx(&sb, None, |c| {
        let mut blobs: Vec<String> = provider_slugs()
            .into_iter()
            .filter_map(|s| read_cred(c, s, false).err())
            .collect();
        blobs.push(windsurf_cached_plan(c)["reason"].to_string());
        assert!(hits(&blobs.join("\n")).is_empty());
    });
}

#[test]
fn t_leak_locations_clean() {
    let sb = built();
    with_ctx(&sb, None, |c| {
        let all: Vec<_> = provider_slugs()
            .into_iter()
            .map(|s| cred_locations(c, s))
            .collect();
        assert!(hits(&serde_json::to_string(&all).unwrap()).is_empty());
    });
}

#[test]
fn t_leak_include_creds_does_carry() {
    let sb = built();
    with_ctx(&sb, None, |c| {
        let blob = serde_json::to_string(&scan_all(c, true)).unwrap();
        assert!(
            sentinels()
                .iter()
                .filter(|s| blob.contains(s.as_str()))
                .count()
                >= 3
        );
    });
}

/// Python checked its own printed output; here: Debug of every UI row and of
/// a redacted scan (the two shapes that reach logs / the renderer).
#[test]
fn t_leak_no_sentinel_printed() {
    let sb = built();
    with_ctx(&sb, None, |c| {
        let rows = ui_rows(c, |_, _| {
            (true, Some("acct-1".into()), Some("source".into()))
        });
        assert_eq!(rows.len(), 12);
        let printed = format!("{rows:?}\n{:?}", scan_all(c, false));
        assert!(hits(&printed).is_empty());
        let ui = serde_json::to_value(&rows[0]).unwrap();
        let keys: Vec<_> = ui.as_object().unwrap().keys().cloned().collect();
        assert_eq!(
            keys,
            [
                "provider",
                "found",
                "reason",
                "source",
                "source_kind",
                "locations",
                "in_vault",
                "account_id",
                "matched_by"
            ]
        );
    });
}

// ── subprocess ──────────────────────────────────────────────────────────────

#[test]
fn t_scan_spawns_nothing() {
    let sb = built();
    let spy = SpyGh::default();
    with_ctx(&sb, Some(&spy), |c| {
        let _ = scan_all(c, true);
        let _ = scan_all(c, false);
        for s in provider_slugs() {
            let _ = read_cred(c, s, false);
        }
    });
    assert!(spy.calls.borrow().is_empty());
}

#[test]
fn t_read_cred_subprocess_flag_default() {
    let sb = Sandbox::new(); // nothing on disk: only the opt-in path could find copilot
    let spy = SpyGh::default();
    with_ctx(&sb, Some(&spy), |c| {
        assert!(read_cred(c, "copilot", false).is_err())
    });
    assert!(spy.calls.borrow().is_empty());
}

#[test]
fn t_copilot_via_gh_is_opt_in() {
    let sb = Sandbox::new();
    let spy = SpyGh::default();
    with_ctx(&sb, Some(&spy), |c| {
        let v = read_cred(c, "copilot", true).unwrap();
        assert_eq!(v["copilotAuth"]["host"], "gh-cli");
    });
    assert_eq!(*spy.calls.borrow(), ["which", "auth_token"]);
    // A failing gh reports, never raises.
    struct Boom;
    impl GhCli for Boom {
        fn which(&self) -> Option<String> {
            Some("gh".into())
        }
        fn auth_token(&self, _: &str, _: u64) -> Result<GhOutput, String> {
            Err("PermissionDenied".into())
        }
    }
    assert!(
        copilot_token_via_gh(Some(&Boom), 1)
            .unwrap_err()
            .contains(R_UNREADABLE)
    );
    assert!(
        copilot_token_via_gh(None, 1)
            .unwrap_err()
            .starts_with(R_NOT_FOUND)
    );
}

// ── degrade: no sqlite ──────────────────────────────────────────────────────

fn no_sqlite<R>(sb: &Sandbox, f: impl FnOnce(&Ctx) -> R) -> R {
    let acc = CliPaths {
        cfg: &sb.cfg,
        wsl_homes: Some(vec![]),
    };
    let mut c = Ctx::new(&sb.cfg, &CLOCK, &acc);
    c.sqlite = false;
    f(&c)
}

#[test]
fn t_no_sqlite_module() {
    let sb = built();
    let why = no_sqlite(&sb, |c| read_cred(c, "cursor", false).unwrap_err());
    assert!(
        why.starts_with(R_UNREADABLE) && why.contains("sqlite3"),
        "{why}"
    );
}

#[test]
fn t_no_sqlite_scan_survives() {
    let sb = built();
    let scan = no_sqlite(&sb, |c| scan_all(c, false));
    assert_eq!(scan.providers.len(), 12);
    assert!(
        scan.providers
            .iter()
            .find(|r| r.provider == "kimi")
            .unwrap()
            .found
    );
}

#[test]
fn t_no_sqlite_plan_reports() {
    let sb = built();
    let r = no_sqlite(&sb, windsurf_cached_plan);
    assert_eq!(r["ok"], false);
    assert!(r["reason"].as_str().unwrap().contains(R_UNREADABLE));
}

// ── final sweeps ────────────────────────────────────────────────────────────

#[test]
fn t_final_sidecar_sweep() {
    let sb = built();
    sb.make_copilot_authdb();
    let _ = std::fs::remove_file(sb.copilot_dir().join("apps.json"));
    with_ctx(&sb, None, |c| {
        exercise_all(c);
        let _ = describe(c, "copilot");
        let _ = ui_rows(c, |_, _| (false, None, None));
    });
    assert!(sidecars(sb.root()).is_empty());
}

/// Zero network: the crate source contains no socket/HTTP use at all.
#[test]
fn t_zero_network() {
    for src in [
        include_str!("../src/lib.rs"),
        include_str!("../src/readers.rs"),
        include_str!("../src/cli.rs"),
        include_str!("../src/store.rs"),
    ] {
        for bad in ["TcpStream", "UdpSocket", "std::net"] {
            assert!(!src.contains(bad), "{bad}");
        }
    }
}

// ── CLI candidate aging / stale-promotion fix (F3 §6.5, invariant 8) ────────

const DAY: f64 = 86400.0;

fn claude_doc(expires_at_s: f64, refresh: bool) -> String {
    let mut o = json!({"accessToken": "FAKE-CLAUDE-AT", "expiresAt": expires_at_s * 1000.0});
    if refresh {
        o["refreshToken"] = json!("FAKE-CLAUDE-RT");
    }
    json!({"claudeAiOauth": o}).to_string()
}

/// Two homes: the primary (~) and a second "WSL" home.
fn two_homes() -> (Sandbox, std::path::PathBuf) {
    let sb = Sandbox::new();
    let wsl = sb.root().join("wsl/home/shawn");
    std::fs::create_dir_all(&wsl).unwrap();
    (sb, wsl)
}

fn ctx_at<R>(sb: &Sandbox, wsl: &std::path::Path, now: f64, f: impl FnOnce(&Ctx) -> R) -> R {
    let acc = CliPaths {
        cfg: &sb.cfg,
        wsl_homes: Some(vec![wsl.to_path_buf()]),
    };
    let clock = Fixed(now);
    let c = Ctx::new(&sb.cfg, &clock, &acc);
    f(&c)
}

#[test]
fn cli_live_copy_beats_dead_primary() {
    let (sb, wsl) = two_homes();
    let now = 2_000_000_000.0;
    write(&sb.claude_json(), &claude_doc(now - 30.0 * DAY, true)); // dead: 30 d > 16 d
    write(
        &wsl.join(".claude/.credentials.json"),
        &claude_doc(now - DAY, true),
    ); // live
    ctx_at(&sb, &wsl, now, |c| {
        let cands = cli_cred_candidates(c, "claude");
        assert_eq!(
            cands.iter().map(|k| k.state).collect::<Vec<_>>(),
            [CAND_STALE, CAND_LIVE]
        );
        let v = read_cred(c, "claude", false).unwrap();
        assert_eq!(v["claudeAiOauth"]["expiresAt"], json!((now - DAY) * 1000.0));
        let d = describe(c, "claude");
        assert!(
            d.source.unwrap().contains("wsl"),
            "stale copy named as source"
        );
    });
}

#[test]
fn cli_unreadable_fresh_never_promotes_stale() {
    let (sb, wsl) = two_homes();
    let now = 2_000_000_000.0;
    write(&sb.claude_json(), &claude_doc(now - 30.0 * DAY, true));
    // Fresh copy present but unreadable: a directory where the file should be.
    std::fs::create_dir_all(wsl.join(".claude/.credentials.json")).unwrap();
    ctx_at(&sb, &wsl, now, |c| {
        let why = read_cred(c, "claude", false).unwrap_err();
        assert!(
            why.starts_with(R_UNREADABLE) && why.contains("NOT used"),
            "{why}"
        );
    });
}

#[test]
fn cli_missing_refresh_key_is_stale_and_boundary_holds() {
    let (sb, wsl) = two_homes();
    let now = 2_000_000_000.0;
    write(&sb.claude_json(), &claude_doc(now + DAY, false)); // in date, but no refresh key
    ctx_at(&sb, &wsl, now, |c| {
        assert!(
            read_cred(c, "claude", false)
                .unwrap_err()
                .starts_with(R_STALE)
        );
    });
    write(&sb.claude_json(), &claude_doc(now - 16.0 * DAY, true)); // exactly at the limit = live
    ctx_at(&sb, &wsl, now, |c| {
        assert!(read_cred(c, "claude", false).is_ok())
    });
    write(&sb.claude_json(), &claude_doc(now - 16.0 * DAY - 1.0, true)); // one second past = stale
    ctx_at(&sb, &wsl, now, |c| {
        assert!(
            read_cred(c, "claude", false)
                .unwrap_err()
                .starts_with(R_STALE)
        )
    });
}

#[test]
fn cli_unknown_age_used_and_codex_last_refresh_parsed() {
    let (sb, wsl) = two_homes();
    let now = 2_000_000_000.0;
    write(
        &sb.root().join("home/.codex/auth.json"),
        &json!({"tokens": {"refresh_token": "FAKE"}}).to_string(),
    );
    ctx_at(&sb, &wsl, now, |c| {
        assert_eq!(cli_cred_candidates(c, "codex")[0].state, CAND_UNKNOWN_AGE);
        assert!(read_cred(c, "codex", false).is_ok());
    });
    // 2033-05-18T03:33:20Z == 2_000_000_000
    write(
        &sb.root().join("home/.codex/auth.json"),
        &json!({"tokens": {"refresh_token": "FAKE"}, "last_refresh": "2033-05-18T03:33:20Z"})
            .to_string(),
    );
    ctx_at(&sb, &wsl, now + 17.0 * DAY, |c| {
        let k = &cli_cred_candidates(c, "codex")[0];
        assert_eq!(k.state, CAND_STALE);
        assert!((k.age_seconds.unwrap() - 17.0 * DAY).abs() < 1e-3);
    });
}

#[test]
fn cli_unreachable_vs_absent() {
    let (sb, wsl) = two_homes();
    let gone = sb.root().join("no-such-distro/home/x");
    let acc = CliPaths {
        cfg: &sb.cfg,
        wsl_homes: Some(vec![wsl.clone(), gone]),
    };
    let c = Ctx::new(&sb.cfg, &CLOCK, &acc);
    std::fs::create_dir_all(sb.root().join("home")).unwrap();
    let states: Vec<_> = cli_cred_candidates(&c, "claude")
        .iter()
        .map(|k| k.state)
        .collect();
    // ~ exists (home/), wsl home exists, gone/.claude parent and grandparent missing.
    assert_eq!(states, [CAND_ABSENT, CAND_ABSENT, CAND_UNREACHABLE]);
    assert!(
        read_cred(&c, "claude", false)
            .unwrap_err()
            .starts_with(R_UNREADABLE)
    );
}

#[test]
fn cli_env_override_and_max_stale_override() {
    let sb = Sandbox::with_env(&[]);
    let custom = sb.root().join("custom/creds.json");
    let sb = Sandbox {
        cfg: nw_core::Config::from_maps(Default::default(), {
            let mut m = std::collections::HashMap::new();
            for k in ["APPDATA", "LOCALAPPDATA", "USERPROFILE", "HOME"] {
                m.insert(k.to_string(), sb.cfg.env_only(k).unwrap());
            }
            m.insert(
                "CLAUDE_CRED_PATHS".into(),
                custom.to_string_lossy().into_owned(),
            );
            m
        }),
        dir: sb.dir,
    };
    let now = 2_000_000_000.0;
    write(&custom, &claude_doc(now - 20.0 * DAY, true));
    let acc = CliPaths {
        cfg: &sb.cfg,
        wsl_homes: Some(vec![]),
    };
    let clock = Fixed(now);
    let mut c = Ctx::new(&sb.cfg, &clock, &acc);
    assert_eq!(
        cli_cred_candidates(&c, "claude")[0].path,
        custom.to_string_lossy()
    );
    assert!(read_cred(&c, "claude", false).is_err()); // 20 d > 16 d
    c.max_stale = Some(30.0 * DAY);
    assert!(read_cred(&c, "claude", false).is_ok());
    c.max_stale = Some(f64::NAN); // rejected, default stands
    assert!(read_cred(&c, "claude", false).is_err());
}
