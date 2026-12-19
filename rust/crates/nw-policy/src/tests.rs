//! Ports of tests/ai_poll_policy_regression.py (pure aipolicy rows plus the
//! aipolicy halves of the core rows) and core_hold_label_regression.py.
//! Every test uses a temp dir, a fake home, a fake clock and a seeded RNG;
//! nothing reads the developer's env, home or network.

use super::*;
use std::collections::HashMap;
use std::sync::Barrier;
use std::sync::atomic::{AtomicU32, Ordering};

const T0: f64 = 1_800_000_000.0;

struct FakeClock(Mutex<f64>);
impl Clock for FakeClock {
    fn now(&self) -> f64 {
        *self.0.lock()
    }
}

struct Fx {
    dir: tempfile::TempDir,
    home: PathBuf,
    clock: Arc<FakeClock>,
    seq: AtomicU32,
}

impl Fx {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let home = dir.path().join("home");
        fs::create_dir_all(home.join("rl")).unwrap();
        Self {
            dir,
            home,
            clock: Arc::new(FakeClock(Mutex::new(T0))),
            seq: AtomicU32::new(0),
        }
    }
    fn cfg(&self, env: &[(&str, &str)]) -> Config {
        self.cfg_with_file(&[], env)
    }
    fn cfg_with_file(&self, file: &[(&str, &str)], env: &[(&str, &str)]) -> Config {
        let h = self.home.display().to_string();
        let mut e: HashMap<String, String> =
            HashMap::from([("USERPROFILE".into(), h.clone()), ("HOME".into(), h)]);
        e.extend(env.iter().map(|(k, v)| (k.to_string(), v.to_string())));
        let f = file
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        Config::from_maps(f, e)
    }
    fn fresh_path(&self) -> PathBuf {
        let n = self.seq.fetch_add(1, Ordering::SeqCst) + 1;
        self.home.join("rl").join(format!("state_{n:03}.json"))
    }
    /// A store on env/config `cfg`, no path override.
    fn bare(&self, cfg: Config) -> Policy {
        let mut rng = fastrand::Rng::with_seed(7);
        Policy::new(cfg)
            .with_clock(self.clock.clone())
            .with_rng(Box::new(move || rng.f64()))
    }
    fn policy_env(&self, env: &[(&str, &str)]) -> (Policy, PathBuf) {
        let p = self.fresh_path();
        (self.bare(self.cfg(env)).with_path(p.clone()), p)
    }
    fn policy(&self) -> Policy {
        self.policy_env(&[]).0
    }
    fn set_now(&self, t: f64) {
        *self.clock.0.lock() = t;
    }
}

fn near(a: f64, b: f64, tol: f64) -> bool {
    (a - b).abs() <= tol
}

const OTHERS: [&str; 6] = ["cursor", "copilot", "windsurf", "devin", "kimi", "cline"];

fn ra(s: &str) -> Option<RetryAfter<'_>> {
    Some(RetryAfter::Text(s))
}
fn ra_n(v: f64) -> Option<RetryAfter<'static>> {
    Some(RetryAfter::Secs(v))
}

// ---------------------------------------------------------------- intervals

#[test]
fn t_default_intervals() {
    let fx = Fx::new();
    let p = fx.policy();
    assert_eq!(p.interval("codex"), 60.0);
    assert_eq!(p.interval("claude"), 180.0);
    for o in OTHERS {
        assert_eq!(p.interval(o), 300.0, "{o}");
    }
}

#[test]
fn t_alias_to_codex() {
    let fx = Fx::new();
    let p = fx.policy();
    assert_eq!([p.interval("chatgpt"), p.interval("openai")], [60.0, 60.0]);
    p.set_config(fx.cfg(&[("AI_POLL_SECONDS", "90")]));
    assert_eq!([p.interval("chatgpt"), p.interval("openai")], [90.0, 90.0]);
    assert_eq!(p.interval("anthropic"), 180.0);
}

#[test]
fn t_env_overrides() {
    let fx = Fx::new();
    let (p, _) = fx.policy_env(&[
        ("AI_POLL_SECONDS", "90"),
        ("AI_POLL_SECONDS_CLAUDE", "240"),
        ("AI_POLL_SECONDS_OTHER", "600"),
    ]);
    let got = [
        p.interval("codex"),
        p.interval("claude"),
        p.interval("cursor"),
        p.interval("kimi"),
    ];
    assert_eq!(got, [90.0, 240.0, 600.0, 600.0]);
}

#[test]
fn t_env_no_crosstalk() {
    let fx = Fx::new();
    let (p, _) = fx.policy_env(&[("AI_POLL_SECONDS", "900")]);
    assert_eq!((p.interval("claude"), p.interval("cursor")), (180.0, 300.0));
}

#[test]
fn t_env_read_at_call_time() {
    let fx = Fx::new();
    let (p, _) = fx.policy_env(&[("AI_POLL_SECONDS_CLAUDE", "200")]);
    let a = p.interval("claude");
    p.set_config(fx.cfg(&[("AI_POLL_SECONDS_CLAUDE", "400")]));
    assert_eq!((a, p.interval("claude")), (200.0, 400.0));
}

#[test]
fn t_env_floor_and_ceiling_clamp() {
    let fx = Fx::new();
    let cases = [
        ("AI_POLL_SECONDS_CLAUDE", "claude", "30", 120.0),
        ("AI_POLL_SECONDS_CLAUDE", "claude", "119", 120.0),
        ("AI_POLL_SECONDS_CLAUDE", "claude", "120", 120.0),
        ("AI_POLL_SECONDS", "codex", "10", 60.0),
        ("AI_POLL_SECONDS", "codex", "0", 60.0),
        ("AI_POLL_SECONDS", "codex", "-500", 60.0),
        ("AI_POLL_SECONDS_OTHER", "cursor", "5", 120.0),
        ("AI_POLL_SECONDS_OTHER", "copilot", "99999", 3600.0),
        ("AI_POLL_SECONDS_CLAUDE", "claude", "3601", 3600.0),
    ];
    for (var, prov, val, want) in cases {
        assert_eq!(
            interval_with(prov, &fx.cfg(&[(var, val)])),
            want,
            "{var}={val}"
        );
    }
}

#[test]
fn t_env_garbage_falls_back() {
    let fx = Fx::new();
    for j in [
        "nan", "NaN", "inf", "-inf", "abc", "", "   ", "60s", "1e400", "0x3c",
    ] {
        let c = fx.cfg(&[
            ("AI_POLL_SECONDS", j),
            ("AI_POLL_SECONDS_CLAUDE", j),
            ("AI_POLL_SECONDS_OTHER", j),
        ]);
        let got = [
            interval_with("codex", &c),
            interval_with("claude", &c),
            interval_with("devin", &c),
        ];
        assert_eq!(got, [60.0, 180.0, 300.0], "{j:?}");
    }
}

#[test]
fn t_env_mapping_argument() {
    // core's parsed .env is consulted before the process env.
    let fx = Fx::new();
    let c = fx.cfg_with_file(
        &[("AI_POLL_SECONDS_CLAUDE", "200")],
        &[("AI_POLL_SECONDS_CLAUDE", "500")],
    );
    assert_eq!(interval_with("claude", &c), 200.0);
}

#[test]
fn t_interval_junk_provider_never_raises() {
    let fx = Fx::new();
    let p = fx.policy();
    let got: Vec<f64> = ["", "42", "CLAUDE", " codex ", "\u{0}", "a:b"]
        .iter()
        .map(|x| p.interval(x))
        .collect();
    assert!(got.iter().all(|g| g.is_finite() && *g >= 60.0), "{got:?}");
    assert_eq!(got[2], 180.0);
    assert_eq!(got[3], 60.0);
}

// ---------------------------------------------------------------- Retry-After

#[test]
fn t_retry_after_seconds() {
    let vals = [
        ra_n(120.0),
        Some(RetryAfter::from(120_i64)),
        ra("120"),
        ra(" 120 "),
        ra("120.0"),
        Some(RetryAfter::Bytes(b"120")),
    ];
    for v in vals {
        assert_eq!(parse_retry_after(v, T0), Some(120.0), "{v:?}");
    }
}

#[test]
fn t_retry_after_http_date() {
    // email.utils.formatdate(T0 + 300, usegmt=True)
    assert_eq!(
        parse_retry_after(ra("Fri, 15 Jan 2027 08:05:00 GMT"), T0),
        Some(300.0)
    );
}

#[test]
fn t_retry_after_zero_negative_past() {
    let past = "Fri, 15 Jan 2027 07:59:00 GMT"; // T0 - 60
    for v in [ra_n(0.0), ra("0"), ra_n(-5.0), ra("-5"), ra(past)] {
        assert_eq!(parse_retry_after(v, T0), None, "{v:?}");
    }
}

#[test]
fn t_retry_after_garbage() {
    let vals = [
        None,
        ra(""),
        ra("soon"),
        ra("nan"),
        ra("inf"),
        ra("Mon, 99 Foo 2026"),
        Some(RetryAfter::Invalid), // [] / {} / object() / True
        Some(RetryAfter::Bytes(b"\xff\xfe")),
        ra("1_000"),
        ra_n(f64::NAN),
    ];
    for v in vals {
        assert_eq!(parse_retry_after(v, T0), None, "{v:?}");
    }
    assert_eq!(
        RetryAfter::from_json(&serde_json::json!(true)),
        Some(RetryAfter::Invalid)
    );
    assert_eq!(RetryAfter::from_json(&Value::Null), None);
}

#[test]
fn t_key_shape() {
    assert_eq!(key("claude", Some("acct-1")), "claude:acct-1");
    assert_eq!(key("codex", None), "codex:legacy");
    assert_eq!(key("ChatGPT", Some("  ")), "codex:legacy");
    assert_eq!(key("anthropic", Some(" x ")), "claude:x");
}

// ---------------------------------------------------------------- holds

fn rl_sequence(provider: &str, n: usize, retry: Option<RetryAfter<'_>>) -> Vec<f64> {
    let fx = Fx::new();
    let p = fx.policy();
    let k = key(provider, Some("seq"));
    let mut now = T0;
    let mut holds = Vec::new();
    for _ in 0..n {
        let h = p.record_rate_limited(&k, provider, retry, Some(now));
        holds.push((h * 1000.0).round() / 1000.0);
        now += h + 1.0;
    }
    holds
}

#[test]
fn t_unknown_key_due() {
    let fx = Fx::new();
    let p = fx.policy();
    assert_eq!(
        p.due("claude:never-seen", "claude", Some(T0), false),
        (true, 0.0)
    );
    assert!(p.due("claude:never-seen", "claude", Some(T0), true).0);
}

#[test]
fn t_rl_backoff_codex() {
    assert_eq!(
        rl_sequence("codex", 5, None),
        [120.0, 240.0, 480.0, 900.0, 900.0]
    );
}

#[test]
fn t_rl_backoff_claude() {
    assert_eq!(
        rl_sequence("claude", 5, None),
        [300.0, 600.0, 1200.0, 1800.0, 1800.0]
    );
}

#[test]
fn t_rl_backoff_other() {
    assert_eq!(rl_sequence("cursor", 4, None), [300.0, 600.0, 900.0, 900.0]);
}

#[test]
fn t_rl_many_strikes_no_overflow() {
    let got = rl_sequence("claude", 80, None);
    assert!(got.iter().all(|h| h.is_finite() && *h <= 1800.0));
    assert_eq!(*got.last().unwrap(), 1800.0);
}

#[test]
fn t_rl_retry_after_longer_is_honoured() {
    let fx = Fx::new();
    let p = fx.policy();
    assert!(near(
        p.record_rate_limited("codex:ra", "codex", ra_n(3000.0), Some(T0)),
        3000.0,
        0.5
    ));
    let p = fx.policy();
    assert!(near(
        p.record_rate_limited("claude:ra", "claude", ra("2400"), Some(T0)),
        2400.0,
        0.5
    ));
}

#[test]
fn t_rl_retry_after_clamped_6h() {
    let fx = Fx::new();
    let p = fx.policy();
    assert_eq!(
        p.record_rate_limited("claude:huge", "claude", ra_n(1e7), Some(T0)),
        21600.0
    );
}

#[test]
fn t_rl_retry_after_short_or_zero_does_not_shorten() {
    let fx = Fx::new();
    for v in [ra_n(10.0), ra("0"), ra_n(0.0), None, ra("garbage")] {
        let p = fx.policy();
        assert_eq!(
            p.record_rate_limited("claude:s", "claude", v, Some(T0)),
            300.0,
            "{v:?}"
        );
    }
}

#[test]
fn t_never_shorten_blocked_then_429() {
    let fx = Fx::new();
    let p = fx.policy();
    let k = "codex:ns";
    p.record_blocked(k, "codex", Some(T0));
    p.record_rate_limited(k, "codex", ra_n(5.0), Some(T0 + 10.0));
    p.record_error(k, "codex", Some(T0 + 20.0));
    assert!(near(p.hold_left(k, Some(T0 + 20.0)), 3580.0, 1.0));
}

#[test]
fn t_never_shorten_long_429_then_short_429() {
    let fx = Fx::new();
    let p = fx.policy();
    let k = "claude:ns2";
    p.record_rate_limited(k, "claude", ra_n(5000.0), Some(T0));
    p.record_rate_limited(k, "claude", ra_n(1.0), Some(T0 + 100.0));
    assert!(near(p.hold_left(k, Some(T0 + 100.0)), 4900.0, 1.0));
}

#[test]
fn t_held_key_not_due_scheduled() {
    let fx = Fx::new();
    let p = fx.policy();
    let k = "codex:h";
    p.record_rate_limited(k, "codex", ra_n(600.0), Some(T0));
    let a = p.due(k, "codex", Some(T0 + 599.0), false);
    assert!(!a.0 && near(a.1, 1.0, 0.5));
    assert!(p.due(k, "codex", Some(T0 + 601.0), false).0);
}

#[test]
fn t_manual_cannot_bypass_hold() {
    let fx = Fx::new();
    let p = fx.policy();
    let k = "claude:m";
    p.record_rate_limited(k, "claude", None, Some(T0));
    let res: Vec<_> = [31.0, 60.0, 299.0]
        .iter()
        .map(|dt| p.due(k, "claude", Some(T0 + dt), true))
        .collect();
    assert!(res.iter().all(|r| !r.0));
    assert!(near(res[1].1, 240.0, 0.5));
}

#[test]
fn t_manual_cannot_bypass_block() {
    let fx = Fx::new();
    let p = fx.policy();
    p.record_blocked("codex:mb", "codex", Some(T0));
    let r = p.due("codex:mb", "codex", Some(T0 + 1800.0), true);
    assert!(!r.0 && near(r.1, 1800.0, 0.5));
}

#[test]
fn t_manual_floor_30s() {
    let fx = Fx::new();
    let p = fx.policy();
    let k = "codex:mf";
    p.record_success(k, "codex", Some(T0));
    let a = p.due(k, "codex", Some(T0 + 10.0), true);
    assert!(!a.0 && near(a.1, 50.0, 0.01));
    assert!(!p.due(k, "codex", Some(T0 + 59.9), true).0);
    assert!(p.due(k, "codex", Some(T0 + 60.0), true).0);
}

#[test]
fn t_manual_floor_applies_to_claude_too() {
    let fx = Fx::new();
    let p = fx.policy();
    p.record_success("claude:mf", "claude", Some(T0));
    assert!(!p.due("claude:mf", "claude", Some(T0 + 5.0), true).0);
    assert!(p.due("claude:mf", "claude", Some(T0 + 120.0), true).0);
}

#[test]
fn t_scheduled_due_inside_jitter_band() {
    let fx = Fx::new();
    let p = fx.policy();
    for i in 0..40 {
        let k = format!("codex:j{i:02}");
        p.record_success(&k, "codex", Some(T0));
        assert!(!p.due(&k, "codex", Some(T0 + 53.9), false).0, "{k}");
        assert!(p.due(&k, "codex", Some(T0 + 66.1), false).0, "{k}");
    }
}

#[test]
fn t_scheduled_claude_respects_180() {
    let fx = Fx::new();
    let p = fx.policy();
    for i in 0..40 {
        let k = format!("claude:j{i:02}");
        p.record_success(&k, "claude", Some(T0));
        assert!(!p.due(&k, "claude", Some(T0 + 161.9), false).0, "{k}");
        assert!(p.due(&k, "claude", Some(T0 + 198.1), false).0, "{k}");
    }
}

#[test]
fn jitter_band_edges_with_extreme_rng() {
    let fx = Fx::new();
    for (u, want) in [(0.0, 162.0), (0.5, 180.0), (1.0, 198.0)] {
        let p = fx.policy().with_rng(Box::new(move || u));
        p.record_success("claude:edge", "claude", Some(T0));
        let next = p.snapshot().keys["claude:edge"].next_at;
        assert!(near(next - T0, want, 1e-9), "u={u} next={}", next - T0);
    }
}

#[test]
fn t_success_clears_hold_and_strikes() {
    let fx = Fx::new();
    let p = fx.policy();
    let k = "codex:clr";
    p.record_rate_limited(k, "codex", None, Some(T0));
    p.record_rate_limited(k, "codex", None, Some(T0 + 121.0));
    p.record_success(k, "codex", Some(T0 + 400.0));
    assert_eq!(p.hold_left(k, Some(T0 + 400.0)), 0.0);
    assert_eq!(
        p.record_rate_limited(k, "codex", None, Some(T0 + 500.0)),
        120.0
    );
}

#[test]
fn t_blocked_hold_and_strike() {
    let fx = Fx::new();
    let p = fx.policy();
    assert_eq!(p.record_blocked("codex:blk", "codex", Some(T0)), 3600.0);
    assert_eq!(
        p.record_rate_limited("codex:blk", "codex", None, Some(T0 + 3601.0)),
        240.0
    );
}

#[test]
fn t_error_backoff() {
    for (prov, n, want) in [
        ("codex", 6, vec![60.0, 120.0, 240.0, 480.0, 900.0, 900.0]),
        ("claude", 5, vec![180.0, 360.0, 720.0, 900.0, 900.0]),
    ] {
        let fx = Fx::new();
        let p = fx.policy();
        let (mut now, mut hs) = (T0, vec![]);
        for _ in 0..n {
            let h = p.record_error(&format!("{prov}:e"), prov, Some(now));
            hs.push(h);
            now += h + 1.0;
        }
        assert_eq!(hs, want, "{prov}");
    }
}

#[test]
fn t_next_wake() {
    let fx = Fx::new();
    let p = fx.policy();
    assert_eq!(p.next_wake(Some(T0)), 0.0);
    p.record_rate_limited("claude:nw", "claude", ra_n(600.0), Some(T0));
    assert!(near(p.next_wake(Some(T0)), 600.0, 1.0));
    p.record_success("codex:nw", "codex", Some(T0 - 1000.0));
    assert_eq!(p.next_wake(Some(T0)), 5.0);
}

// ---------------------------------------------------------------- persistence

#[test]
fn t_hold_survives_restart() {
    let fx = Fx::new();
    let (p, path) = fx.policy_env(&[]);
    let k = "claude:restart";
    p.record_rate_limited(k, "claude", ra_n(1000.0), Some(T0));
    p.reset(Some(path.clone())); // process restart: memory gone
    assert!(path.is_file());
    assert!(near(p.hold_left(k, Some(T0 + 10.0)), 990.0, 1.0));
    assert!(!p.due(k, "claude", Some(T0 + 10.0), true).0);
}

#[test]
fn t_strikes_survive_restart() {
    let fx = Fx::new();
    let (p, path) = fx.policy_env(&[]);
    p.record_rate_limited("codex:strikes", "codex", None, Some(T0));
    p.reset(Some(path));
    assert_eq!(
        p.record_rate_limited("codex:strikes", "codex", None, Some(T0 + 121.0)),
        240.0
    );
}

#[test]
fn t_schedule_survives_restart() {
    let fx = Fx::new();
    let (p, path) = fx.policy_env(&[]);
    p.record_success("codex:sched", "codex", Some(T0));
    p.reset(Some(path));
    assert!(!p.due("codex:sched", "codex", Some(T0 + 20.0), false).0);
}

#[test]
fn t_env_path_used_when_no_override() {
    let fx = Fx::new();
    let path = fx.fresh_path();
    let p = fx.bare(fx.cfg(&[("AI_RL_FILE", &path.display().to_string())]));
    p.record_blocked("claude:envp", "claude", Some(T0));
    assert!(path.is_file());
    assert_eq!(p.path(), path);
    p.reset(None);
    assert!(near(p.hold_left("claude:envp", Some(T0)), 3600.0, 1.0));
}

#[test]
fn t_corrupt_file_is_empty_state() {
    let fx = Fx::new();
    let blobs: [&[u8]; 8] = [
        b"{not json",
        b"",
        b"[1, 2, 3]",
        b"null",
        br#"{"keys": "nope"}"#,
        br#"{"keys": {"claude:x": "garbage"}}"#,
        br#"{"keys": {"claude:x": {"hold_until": "soon", "strikes": "many"}}}"#,
        b"\x00\xff binary",
    ];
    for (i, blob) in blobs.iter().enumerate() {
        let path = fx.fresh_path();
        fs::write(&path, blob).unwrap();
        let p = fx.bare(fx.cfg(&[])).with_path(path);
        p.due("claude:x", "claude", Some(T0), false);
        assert_eq!(p.hold_left("claude:x", Some(T0)), 0.0, "#{i}");
        p.snapshot();
        p.next_wake(Some(T0));
    }
}

#[test]
fn t_corrupt_file_is_repaired_on_write() {
    let fx = Fx::new();
    let path = fx.fresh_path();
    fs::write(&path, "{definitely not json").unwrap();
    let p = fx.bare(fx.cfg(&[])).with_path(path.clone());
    p.record_blocked("codex:rep", "codex", Some(T0));
    serde_json::from_slice::<Value>(&fs::read(&path).unwrap()).unwrap();
    p.reset(Some(path));
    assert!(near(p.hold_left("codex:rep", Some(T0)), 3600.0, 1.0));
}

#[test]
fn t_atomic_write_leaves_no_temp_files() {
    let fx = Fx::new();
    let d = fx.dir.path().join("rl_atomic");
    fs::create_dir_all(&d).unwrap();
    let p = fx.bare(fx.cfg(&[])).with_path(d.join("state.json"));
    for i in 0..25 {
        p.record_error(&format!("codex:a{i}"), "codex", Some(T0 + f64::from(i)));
    }
    let names: Vec<_> = fs::read_dir(&d)
        .unwrap()
        .map(|e| e.unwrap().file_name())
        .collect();
    assert_eq!(names, ["state.json"]);
}

#[test]
fn t_snapshot_json_safe() {
    let fx = Fx::new();
    let p = fx.policy();
    p.record_rate_limited("claude:snap", "claude", ra_n(120.0), None);
    let txt = serde_json::to_string(&p.snapshot()).unwrap();
    assert!(txt.contains("claude:snap"));
    assert!(!txt.contains("FAKE-ACCESS-TOKEN-DO-NOT-USE"));
}

/// The file is byte-identical to `json.dump(doc, fh, sort_keys=True)` from
/// aipolicy.py (recorded with random.uniform pinned to 0 and time.time()=T0).
#[test]
fn saved_file_matches_python_bytes() {
    let fx = Fx::new();
    let (p, path) = fx.policy_env(&[]);
    let p = p.with_rng(Box::new(|| 0.5)); // uniform(-0.1, 0.1) == 0
    p.record_success("codex:mk", "codex", Some(T0));
    p.record_rate_limited("claude:\u{e9}", "anthropic", ra_n(600.0), Some(T0));
    p.seed_hold("cursor", 1_800_000_100.5, Some(T0));
    let want = r#"{"_v": 1, "keys": {"claude:\u00e9": {"hold_until": 1800000600.0, "inflight_until": 0.0, "kind": "rate_limited", "last": 1800000000.0, "next_at": 1800000600.0, "provider": "claude", "strikes": 1}, "codex:mk": {"hold_until": 0.0, "inflight_until": 0.0, "kind": "ok", "last": 1800000000.0, "next_at": 1800000060.0, "provider": "codex", "strikes": 0}}, "providers": {"cursor": 1800000100.5}, "version": 1}"#;
    assert_eq!(fs::read_to_string(path).unwrap(), want);
}

#[test]
fn load_sanitizes_entries_and_provider_holds() {
    let fx = Fx::new();
    let path = fx.fresh_path();
    let doc = serde_json::json!({"_v": 1, "keys": {
        "claude:a": {"hold_until": 1e18, "next_at": -5, "strikes": 5000, "inflight_until": T0 + 9999.0,
                     "provider": "Anthropic", "kind": "x".repeat(40), "last": "12.5"},
        "codex:b": {"strikes": true, "hold_until": null}},
        "providers": {"OpenAI": T0 + 1e9, "cursor": T0 - 1.0, "devin": "soon"}});
    fs::write(&path, doc.to_string()).unwrap();
    let p = fx.bare(fx.cfg(&[])).with_path(path.clone());
    let s = p.snapshot();
    let a = &s.keys["claude:a"];
    assert_eq!(a.hold_until, T0 + 21600.0 + 3600.0);
    assert_eq!(
        (a.next_at, a.strikes, a.inflight_until, a.last),
        (0.0, 1000, T0 + 120.0, 12.5)
    );
    assert_eq!((a.provider.as_str(), a.kind.len()), ("claude", 32));
    assert_eq!(s.keys["codex:b"].strikes, 0);
    assert_eq!(
        s.providers,
        BTreeMap::from([("codex".to_string(), 21600.0)])
    );
    assert!(
        !PathBuf::from(format!("{}.corrupt", path.display())).exists(),
        "sane file is not corrupt"
    );
}

// ---------------------------------------------------------------- wave-4 aipolicy

fn warn_collector() -> (WarnSink, Arc<Mutex<Vec<String>>>) {
    let lines = Arc::new(Mutex::new(Vec::new()));
    let l2 = lines.clone();
    (
        Arc::new(move |s: &str| l2.lock().push(s.to_string())),
        lines,
    )
}

#[test]
fn w_save_failure_reported_once() {
    let fx = Fx::new();
    let (sink, lines) = warn_collector();
    let bad = fx
        .dir
        .path()
        .join("no_such_dir")
        .join("deeper")
        .join("state.json");
    let p = fx.bare(fx.cfg(&[])).with_path(bad).with_warn_sink(sink);
    for i in 0..3 {
        p.record_error(&format!("codex:sf{i}"), "codex", Some(T0 + f64::from(i)));
    }
    let lines = lines.lock();
    assert_eq!(lines.len(), 1, "{lines:?}");
    assert_eq!(
        lines[0],
        "aipolicy: could not save AI usage policy state (FileNotFoundError); holds will not survive a restart"
    );
    // the hold still works in memory
    assert!(p.hold_left("codex:sf0", Some(T0)) > 0.0);
}

#[test]
fn w_manual_floor_per_provider() {
    let got = ["codex", "claude", "cursor", "chatgpt"].map(manual_floor);
    assert_eq!(got, [60.0, 120.0, 120.0, 60.0]);
}

#[test]
fn w_manual_claude_31s_refused() {
    let fx = Fx::new();
    let p = fx.policy();
    let k = "claude:mf2";
    p.record_success(k, "claude", Some(T0));
    assert!(!p.due(k, "claude", Some(T0 + 31.0), true).0);
    assert!(!p.due(k, "claude", Some(T0 + 119.0), true).0);
    assert!(p.due(k, "claude", Some(T0 + 120.5), true).0);
}

#[test]
fn w_jitter_never_below_floor() {
    let fx = Fx::new();
    let (p, _) = fx.policy_env(&[("AI_POLL_SECONDS_CLAUDE", "120")]);
    for i in 0..150 {
        for (prov, floor) in [("codex", 60.0), ("claude", 120.0)] {
            let k = format!("{prov}:jf{i:03}");
            p.record_success(&k, prov, Some(T0));
            assert!(!p.due(&k, prov, Some(T0 + floor - 0.1), false).0, "{k}");
        }
    }
    let p = p.with_rng(Box::new(|| 0.0)); // the most negative jitter
    p.record_success("claude:low", "claude", Some(T0));
    assert_eq!(p.snapshot().keys["claude:low"].next_at, T0 + 120.0);
}

#[test]
fn w_claim_second_refused() {
    let fx = Fx::new();
    let p = fx.policy();
    assert_eq!(p.claim("codex:cl", "codex", Some(T0), true), (true, 0.0));
    assert!(!p.claim("codex:cl", "codex", Some(T0 + 1.0), true).0);
    assert!(!p.claim("codex:cl", "codex", Some(T0 + 2.0), false).0);
}

#[test]
fn w_claim_threads_one_winner() {
    let fx = Fx::new();
    let p = Arc::new(fx.policy());
    let go = Arc::new(Barrier::new(8));
    let wins = Arc::new(AtomicU32::new(0));
    let ts: Vec<_> = (0..8)
        .map(|_| {
            let (p, go, wins) = (p.clone(), go.clone(), wins.clone());
            std::thread::spawn(move || {
                go.wait();
                if p.claim("claude:race", "claude", None, true).0 {
                    wins.fetch_add(1, Ordering::SeqCst);
                }
            })
        })
        .collect();
    for t in ts {
        t.join().unwrap();
    }
    assert_eq!(wins.load(Ordering::SeqCst), 1);
}

#[test]
fn w_claim_inflight_expires_120() {
    let fx = Fx::new();
    let p = fx.policy();
    p.claim("codex:exp", "codex", Some(T0), false);
    assert!(!p.claim("codex:exp", "codex", Some(T0 + 119.0), false).0);
    assert!(p.claim("codex:exp", "codex", Some(T0 + 121.0), false).0);
}

#[test]
fn w_due_stays_read_only() {
    let fx = Fx::new();
    let (p, path) = fx.policy_env(&[]);
    assert!(p.due("codex:ro", "codex", Some(T0), false).0);
    assert!(p.due("codex:ro", "codex", Some(T0), false).0);
    assert!(!path.exists(), "due() must not write");
    assert!(p.claim("codex:ro", "codex", Some(T0), false).0);
}

#[test]
fn w_provider_hold_spans_keys() {
    let fx = Fx::new();
    let p = fx.policy();
    p.record_rate_limited("claude:legacy", "claude", ra_n(600.0), Some(T0));
    assert!(near(
        p.provider_hold_left("claude", Some(T0 + 10.0)),
        590.0,
        1.0
    ));
    assert!(!p.claim("claude:acct-x", "claude", Some(T0 + 10.0), true).0);
    assert!(!p.due("claude:acct-x", "claude", Some(T0 + 10.0), false).0);
    assert!(p.claim("codex:acct-y", "codex", Some(T0 + 10.0), false).0);
}

#[test]
fn w_provider_hold_vault_to_legacy() {
    let fx = Fx::new();
    let p = fx.policy();
    p.record_rate_limited("codex:acct-a", "codex", ra_n(500.0), Some(T0));
    assert!(!p.claim("codex:legacy", "codex", Some(T0 + 5.0), false).0);
    assert!(!p.claim("codex:acct-b", "codex", Some(T0 + 5.0), true).0);
}

#[test]
fn w_offline_no_escalation() {
    let fx = Fx::new();
    let p = fx.policy();
    let k = "codex:off";
    let mut now = T0;
    for _ in 0..5 {
        p.record_offline(k, "codex", Some(now));
        assert_eq!(p.hold_left(k, Some(now)), 0.0);
        assert!(!p.due(k, "codex", Some(now + 53.0), false).0);
        assert!(p.due(k, "codex", Some(now + 66.5), false).0);
        now += 67.0;
    }
    assert_eq!(p.record_rate_limited(k, "codex", None, Some(now)), 120.0);
}

#[test]
fn offline_keeps_existing_hold_and_kind() {
    let fx = Fx::new();
    let p = fx.policy();
    p.record_blocked("codex:o", "codex", Some(T0));
    p.record_offline("codex:o", "codex", Some(T0 + 10.0));
    let row = &p.snapshot().keys["codex:o"];
    assert_eq!(
        (row.kind.as_str(), row.hold_until, row.next_at),
        ("blocked", T0 + 3600.0, T0 + 3600.0)
    );
}

#[test]
fn w_login_dead_hour_then_clear() {
    let fx = Fx::new();
    let p = fx.policy();
    let k = "claude:dead";
    assert_eq!(p.record_login_dead(k, "claude", Some(T0)), 3600.0);
    assert!(!p.due(k, "claude", Some(T0 + 3599.0), false).0);
    assert!(!p.due(k, "claude", Some(T0 + 3599.0), true).0);
    assert!(p.due(k, "claude", Some(T0 + 3601.0), false).0);
    let k2 = "claude:dead-cleared";
    p.record_login_dead(k2, "claude", Some(T0));
    assert!(p.clear(k2));
    assert!(p.due(k2, "claude", Some(T0 + 200.0), false).0);
    // dead login is per key, never provider-wide; clear never lifts a 429
    assert!(p.claim("claude:other", "claude", Some(T0 + 1.0), false).0);
    p.record_rate_limited("codex:rl", "codex", None, Some(T0));
    assert!(!p.clear("codex:rl"));
    assert!(!p.clear("codex:missing"));
}

#[test]
fn w_forget_except() {
    let fx = Fx::new();
    let p = fx.policy();
    for k in [
        "claude:legacy",
        "codex:legacy",
        "claude:a1",
        "codex:x1",
        "devin:p1",
    ] {
        p.record_success(k, k.split(':').next().unwrap(), Some(T0));
    }
    assert_eq!(p.forget_except(["claude:a1", "codex:x1"]), 3);
    let left: Vec<_> = p.snapshot().keys.into_keys().collect();
    assert_eq!(left, ["claude:a1", "codex:x1"]);
}

#[test]
fn forget_except_keeps_429_as_provider_hold() {
    let fx = Fx::new();
    let p = fx.policy();
    p.record_rate_limited("claude:gone", "claude", ra_n(900.0), Some(T0));
    p.record_error("codex:gone", "codex", Some(T0));
    assert_eq!(p.forget_except(Vec::<String>::new()), 2);
    assert!(near(p.provider_hold_left("claude", Some(T0)), 900.0, 0.001));
    assert_eq!(p.provider_hold_left("codex", Some(T0)), 0.0);
    assert!(!p.claim("claude:new", "claude", Some(T0 + 1.0), true).0);
}

#[test]
fn w_next_wake_keys() {
    let fx = Fx::new();
    let p = fx.policy();
    p.record_success("claude:legacy", "claude", Some(T0 - 1000.0));
    p.record_success("codex:x1", "codex", Some(T0));
    let only = p.next_wake_keys(Some(T0), &["codex:x1"]);
    assert!((54.0..=66.5).contains(&only), "{only}");
    assert_eq!(p.next_wake_keys(Some(T0), &["claude:legacy"]), 5.0);
    assert_eq!(p.next_wake_keys::<&str>(Some(T0), &[]), 0.0);
    assert_eq!(p.next_wake_keys(Some(T0), &["devin:unknown"]), 5.0);
}

#[test]
fn w_seed_hold() {
    let fx = Fx::new();
    let p = fx.policy();
    p.seed_hold("claude", T0 + 3000.0, Some(T0));
    p.seed_hold("claude", T0 + 100.0, Some(T0 + 1.0)); // must not shorten
    assert!(near(
        p.provider_hold_left("claude", Some(T0 + 10.0)),
        2990.0,
        1.0
    ));
    assert!(!p.claim("claude:any", "claude", Some(T0 + 10.0), true).0);
    assert!(p.claim("codex:any", "codex", Some(T0 + 10.0), false).0);
    assert_eq!(p.seed_hold("cursor", T0 + 1e9, Some(T0)), 21600.0);
    assert_eq!(p.seed_hold("devin", f64::NAN, Some(T0)), 0.0);
    assert_eq!(p.seed_hold("", T0 + 50.0, Some(T0)), 0.0);
}

#[test]
fn w_parse_retry_after_clamped() {
    for v in [ra("1e308"), ra_n(1e9), ra("Fri, 31 Dec 9999 23:59:59 GMT")] {
        assert_eq!(parse_retry_after(v, T0), Some(21600.0), "{v:?}");
    }
}

#[test]
fn w_rl_file_expanduser_and_vars() {
    let fx = Fx::new();
    let p = fx.bare(fx.cfg(&[("AI_RL_FILE", "~/tilde_rl.json")]));
    p.record_blocked("claude:t", "claude", None);
    assert!(fx.home.join("tilde_rl.json").is_file());
    let sub = fx.dir.path().join("rlvars");
    fs::create_dir_all(&sub).unwrap();
    let s = sub.display().to_string();
    let p = fx.bare(fx.cfg(&[
        ("NW_RL_TEST_DIR", &s),
        ("AI_RL_FILE", "$NW_RL_TEST_DIR/var_rl.json"),
    ]));
    p.record_blocked("claude:v", "claude", None);
    assert!(sub.join("var_rl.json").is_file());
    // `%VAR%\` is Windows path syntax; on unix the backslash is a filename byte.
    if cfg!(windows) {
        let p = fx.bare(fx.cfg(&[
            ("NW_RL_TEST_DIR", &s),
            ("AI_RL_FILE", "%NW_RL_TEST_DIR%\\pct_rl.json"),
        ]));
        p.record_blocked("claude:p", "claude", None);
        assert!(sub.join("pct_rl.json").is_file());
    }
}

#[test]
fn w_rl_file_refuses_foreign_file() {
    let fx = Fx::new();
    let victims = [
        (
            "cred.json",
            r#"{"claudeAiOauth": {"accessToken": "FAKE-ACCESS-TOKEN-DO-NOT-USE", "refreshToken": "FAKE-REFRESH-TOKEN-DO-NOT-USE"}}"#,
        ),
        ("notes.txt", "not json at all\n"),
        ("list.json", "[1, 2, 3]"),
        ("v2.json", r#"{"_v": 2, "keys": {}}"#),
    ];
    for (name, body) in victims {
        let path = fx.dir.path().join(format!("victim_{name}"));
        fs::write(&path, body).unwrap();
        let (sink, lines) = warn_collector();
        let p = fx
            .bare(fx.cfg(&[("AI_RL_FILE", &path.display().to_string())]))
            .with_warn_sink(sink);
        p.record_blocked("claude:vic", "claude", None);
        assert!(p.hold_left("claude:vic", None) > 3000.0, "{name}");
        assert_eq!(
            fs::read_to_string(&path).unwrap(),
            body,
            "{name} OVERWRITTEN"
        );
        assert_eq!(p.path(), fx.home.join(DEFAULT_FILE_NAME));
        let lines = lines.lock();
        assert_eq!(lines.len(), 1);
        assert!(!lines[0].contains("FAKE"), "warning leaked a secret");
    }
}

#[test]
fn w_rl_file_accepts_own_file() {
    let fx = Fx::new();
    let path = fx.dir.path().join("own_rl.json");
    fs::write(&path, r#"{"_v": 1, "version": 1, "keys": {}}"#).unwrap();
    let p = fx.bare(fx.cfg(&[("AI_RL_FILE", &path.display().to_string())]));
    p.record_blocked("claude:own", "claude", None);
    let doc: Value = serde_json::from_slice(&fs::read(&path).unwrap()).unwrap();
    assert!(doc["keys"].get("claude:own").is_some());
}

#[test]
fn w_saved_state_has_marker() {
    let fx = Fx::new();
    let (p, path) = fx.policy_env(&[]);
    p.record_success("codex:mk", "codex", Some(T0));
    let doc: Value = serde_json::from_slice(&fs::read(path).unwrap()).unwrap();
    assert_eq!(doc["_v"], 1);
}

#[test]
fn w_corrupt_file_no_burst() {
    let fx = Fx::new();
    let path = fx.fresh_path();
    fs::write(&path, "{definitely not json").unwrap();
    let (sink, lines) = warn_collector();
    let p = fx
        .bare(fx.cfg(&[]))
        .with_path(path.clone())
        .with_warn_sink(sink);
    assert!(!p.due("claude:cx", "claude", Some(T0 + 1.0), false).0);
    assert!(!p.claim("codex:cx", "codex", Some(T0 + 1.0), false).0);
    assert!(p.due("claude:cx", "claude", Some(T0 + 200.0), false).0);
    let copy = PathBuf::from(format!("{}.corrupt", path.display()));
    assert_eq!(fs::read_to_string(copy).unwrap(), "{definitely not json");
    assert_eq!(
        lines.lock().as_slice(),
        [
            "aipolicy: AI usage policy state was unreadable; kept a .corrupt copy and paused polls for one interval"
        ]
    );
}

#[test]
fn oversize_file_is_corrupt() {
    let fx = Fx::new();
    let path = fx.fresh_path();
    let mut big = String::from(r#"{"_v": 1, "keys": {}, "pad": ""#);
    big.push_str(&"x".repeat(1 << 20));
    big.push_str("\"}");
    fs::write(&path, &big).unwrap();
    let p = fx.bare(fx.cfg(&[])).with_path(path);
    assert!(!p.due("codex:z", "codex", Some(T0 + 1.0), false).0);
    assert!(!is_our_file(&fx.dir.path().join("missing.json")));
}

// ---------------------------------------------------------------- core _ai_record_outcome rows

#[test]
fn w_record_outcome_non_str_err() {
    let fx = Fx::new();
    let results = [
        serde_json::json!({"error": {"message": "nested"}}),
        serde_json::json!({"error": 503}),
        serde_json::json!({"err": ["a", "b"]}),
        serde_json::json!({"error": "b'bytes'"}),
        serde_json::json!("not a dict"),
    ];
    for (i, res) in results.iter().enumerate() {
        let p = fx.policy();
        let k = format!("codex:m3_{i}");
        assert_eq!(p.record_outcome(&k, "codex", res), Outcome::Error);
        assert!(!p.due(&k, "codex", None, false).0, "{res}");
    }
}

#[test]
fn w_record_outcome_offline_no_hold() {
    let fx = Fx::new();
    let p = fx.policy();
    let k = "claude:off";
    for _ in 0..3 {
        p.record_outcome(
            k,
            "claude",
            &serde_json::json!({"err": "http 0", "offline": true}),
        );
    }
    assert_eq!(p.hold_left(k, None), 0.0);
    assert!(!p.due(k, "claude", None, false).0);
    assert_eq!(p.snapshot().keys[k].kind, "offline");
}

#[test]
fn w_record_outcome_login_dead() {
    let fx = Fx::new();
    let p = fx.policy();
    p.record_outcome(
        "codex:dead",
        "codex",
        &serde_json::json!({"error": "LOGIN_EXPIRED:codex", "needs_login": true}),
    );
    assert!(near(p.hold_left("codex:dead", None), 3600.0, 0.001));
    let p = fx.policy();
    let k2 = "claude:dead2";
    p.record_outcome(
        k2,
        "claude",
        &serde_json::json!({"err": "LOGIN_EXPIRED:claude"}),
    );
    assert!(near(p.hold_left(k2, None), 3600.0, 0.001));
    assert_eq!(
        p.record_outcome(
            k2,
            "claude",
            &serde_json::json!({"error": null, "status": "ok"})
        ),
        Outcome::Success
    );
    assert_eq!(p.hold_left(k2, None), 0.0);
}

#[test]
fn w_core_token_429_is_rate_limited_policy_half() {
    let fx = Fx::new();
    let p = fx.policy();
    let k = "claude:acct-claude-1";
    let res = serde_json::json!({"error": TOKEN_429, "retry_after": 900});
    assert_eq!(
        p.record_outcome(k, "claude", &res),
        Outcome::RateLimited(Some(serde_json::json!(900)))
    );
    assert_eq!(p.snapshot().keys[k].kind, "rate_limited");
    assert_eq!(p.hold_left(k, None), 900.0);
}

#[test]
fn record_outcome_order_and_texts() {
    use serde_json::json;
    let cases = [
        (json!({"rate_limited": true, "blocked_html": true}), "rl"),
        (json!({"err": "rate limited"}), "rl"),
        (json!({"blocked_html": true, "offline": true}), "blocked"),
        (json!({"geo_blocked": true}), "blocked"),
        (json!({"err": "offline: no route"}), "offline"),
        (json!({"error": "login expired"}), "dead"),
        (json!({"error": NOT_CONFIGURED_CODEX}), "ok"),
        (json!({"error": "", "err": NOT_CONFIGURED_CLAUDE}), "ok"),
        (json!({}), "ok"),
        (json!({"error": "http 500"}), "error"),
    ];
    for (res, want) in cases {
        let got = match classify_outcome(&res) {
            Outcome::RateLimited(_) => "rl",
            Outcome::Blocked => "blocked",
            Outcome::Offline => "offline",
            Outcome::LoginDead => "dead",
            Outcome::Success => "ok",
            Outcome::Error => "error",
        };
        assert_eq!(got, want, "{res}");
    }
    // a garbage retry_after from a row never shortens the backoff
    let fx = Fx::new();
    let p = fx.policy();
    p.record_outcome(
        "codex:g",
        "codex",
        &json!({"rate_limited": true, "retry_after": [1]}),
    );
    assert_eq!(p.hold_left("codex:g", None), 120.0);
}

// ---------------------------------------------------------------- hold labels (core_hold_label_regression.py)

/// HoldLabel.legacy: hold codex:legacy with `record`, error on claude:legacy.
fn legacy_label(record: impl Fn(&Policy, &str)) -> (HeldReason, String) {
    let fx = Fx::new();
    let p = fx.policy();
    let k = key("codex", None);
    record(&p, &k);
    p.record_error(&key("claude", None), "claude", None);
    assert!(
        !p.claim(&k, "codex", None, false).0,
        "held key must not be requested"
    );
    let r = p.held_reason(&k, "codex");
    (r, r.text("codex"))
}

/// HoldLabel.vault: two codex accounts; the row of a1.
fn vault_label(record: impl Fn(&Policy, &str), other: bool) -> (HeldReason, String) {
    let fx = Fx::new();
    let p = fx.policy();
    record(&p, &key("codex", Some(if other { "a2" } else { "a1" })));
    if !other {
        p.record_error(&key("codex", Some("a2")), "codex", None);
    }
    let k = key("codex", Some("a1"));
    assert!(!p.claim(&k, "codex", None, false).0);
    let r = p.held_reason(&k, "codex");
    (r, r.text("codex"))
}

fn rec_error(p: &Policy, k: &str) {
    p.record_error(k, "codex", None);
}
fn rec_rl(p: &Policy, k: &str) {
    p.record_rate_limited(k, "codex", None, None);
}
fn rec_block(p: &Policy, k: &str) {
    p.record_blocked(k, "codex", None);
}
fn rec_dead(p: &Policy, k: &str) {
    p.record_login_dead(k, "codex", None);
}

#[test]
fn hold_label_legacy_error_not_rate_limited() {
    let (r, t) = legacy_label(rec_error);
    assert_eq!(r, HeldReason::Hold(HoldKind::Error));
    assert!(!t.contains("rate limited") && t.contains("error"));
}

#[test]
fn hold_label_legacy_rate_says_rate_limited() {
    assert_eq!(legacy_label(rec_rl).1, "rate limited");
}

#[test]
fn hold_label_legacy_block_says_blocked() {
    assert_eq!(legacy_label(rec_block).1, "blocked");
}

#[test]
fn hold_label_legacy_login_dead_keeps_sign_in() {
    assert_eq!(
        legacy_label(rec_dead),
        (HeldReason::LoginDead, "LOGIN_EXPIRED:codex".into())
    );
}

#[test]
fn hold_label_vault_error_not_rate_limited() {
    let t = vault_label(rec_error, false).1;
    assert!(!t.contains("rate limited") && t.contains("error"));
}

#[test]
fn hold_label_vault_rate_says_rate_limited() {
    assert_eq!(vault_label(rec_rl, false).1, "rate limited");
}

#[test]
fn hold_label_vault_block_says_blocked() {
    assert_eq!(vault_label(rec_block, false).1, "blocked");
}

#[test]
fn hold_label_vault_provider_wide_block_from_other_key() {
    assert_eq!(vault_label(rec_block, true).1, "blocked");
}

#[test]
fn hold_label_vault_provider_wide_rate_from_other_key() {
    assert_eq!(vault_label(rec_rl, true).1, "rate limited");
}

#[test]
fn hold_label_vault_login_dead_keeps_sign_in() {
    assert_eq!(vault_label(rec_dead, false).0, HeldReason::LoginDead);
}

#[test]
fn hold_label_interval_wait_and_seeded_hold() {
    let fx = Fx::new();
    let p = fx.policy();
    p.record_success("codex:w", "codex", None);
    assert_eq!(p.held_reason("codex:w", "codex"), HeldReason::Waiting);
    assert_eq!(HeldReason::Waiting.text("codex"), AI_WAITING);
    p.seed_hold("claude", T0 + 500.0, None); // a migrated retry_until reads as a 429
    assert_eq!(
        p.held_reason("claude:new", "claude"),
        HeldReason::Hold(HoldKind::RateLimited)
    );
}

#[test]
fn w_login_dead_hold_offers_sign_in_policy_half() {
    let fx = Fx::new();
    let p = fx.policy();
    p.record_login_dead("claude:acct-claude-1", "claude", None);
    assert!(!p.claim("claude:acct-claude-1", "claude", None, true).0);
    assert_eq!(
        p.held_reason("claude:acct-claude-1", "claude")
            .text("claude"),
        "LOGIN_EXPIRED:claude"
    );
}

// ---------------------------------------------------------------- safety

#[test]
fn s98_default_path_is_the_injected_home() {
    let fx = Fx::new();
    let p = fx.bare(fx.cfg(&[]));
    assert_eq!(p.path(), fx.home.join(".ipbar_ai_ratelimit.json"));
    p.record_success("codex:s98", "codex", Some(T0));
    assert!(fx.home.join(".ipbar_ai_ratelimit.json").is_file());
}

#[test]
fn now_none_or_nan_uses_clock() {
    let fx = Fx::new();
    let p = fx.policy();
    fx.set_now(T0 + 50.0);
    p.record_blocked("codex:c", "codex", Some(f64::NAN));
    assert_eq!(p.snapshot().keys["codex:c"].last, T0 + 50.0);
    assert_eq!(p.hold_left("codex:c", None), 3600.0);
}
