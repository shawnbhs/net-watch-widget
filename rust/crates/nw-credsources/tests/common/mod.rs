//! Port of tests/ai_credsources_regression.py (55 rows, F7-tests.md).
//! Every row builds its own temp sandbox: fake APPDATA / LOCALAPPDATA / HOME,
//! fake SQLite ItemTables, fake JSON/TOML files. Nothing outside it is touched.
#![allow(clippy::unwrap_used, dead_code)] // shared by two test binaries; each uses a subset

use base64::Engine;
use nw_core::{Clock, Config, SystemClock};
use nw_credsources::*;
use rusqlite::Connection;
use serde_json::{Value, json};
use std::cell::RefCell;
use std::collections::{BTreeMap, HashMap};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

pub const FAKE_EMAIL: &str = "fake.user@example.invalid";
pub const FAKE_USER: &str = "fake-user";
pub const FAKE_CURSOR_SUB: &str = "auth0|user_FAKE0123456789";
pub const FAKE_COPILOT: &str = "FAKE-COPILOT-gho_DO_NOT_USE";
pub const FAKE_WINDSURF: &str = "FAKE-WINDSURF-sk-ws-DO-NOT-USE";
pub const FAKE_DEVIN: &str = "FAKE-DEVIN-KEY-DO-NOT-USE";
pub const FAKE_KIMI_ACCESS: &str = "FAKE-KIMI-ACCESS-DO-NOT-USE";
pub const FAKE_KIMI_REFRESH: &str = "FAKE-KIMI-REFRESH-DO-NOT-USE";
pub const FAKE_DEVICE_ID: &str = "FAKE-DEVICE-0000";
pub const FAKE_CLINE: &str = "FAKE-CLINE-DO-NOT-USE";
pub const STALE_AGE: f64 = 21.0 * 24.0 * 3600.0;

pub fn plan_doc() -> Value {
    json!({"planName": "FAKE-PLAN", "creditsRemaining": 123, "creditsTotal": 500})
}

fn b64(v: &Value) -> String {
    base64::engine::general_purpose::URL_SAFE_NO_PAD.encode(v.to_string())
}
pub fn fake_jwt() -> String {
    format!(
        "{}.{}.FAKESIG",
        b64(&json!({"alg": "none"})),
        b64(&json!({"sub": FAKE_CURSOR_SUB}))
    )
}
pub const FAKE_JWT_BROKEN: &str = "not-a.jwt!!.at-all";

/// Every secret the fixtures plant; none may appear in redacted output.
pub fn sentinels() -> Vec<String> {
    vec![
        fake_jwt(),
        FAKE_COPILOT.into(),
        FAKE_WINDSURF.into(),
        FAKE_DEVIN.into(),
        FAKE_KIMI_ACCESS.into(),
        FAKE_KIMI_REFRESH.into(),
        FAKE_CLINE.into(),
        "FAKE-ENTERPRISE-DO-NOT-USE".into(),
    ]
}

pub struct Sandbox {
    pub dir: tempfile::TempDir,
    pub cfg: Config,
}

impl Sandbox {
    pub fn new() -> Self {
        Self::with_env(&[])
    }
    pub fn with_env(extra: &[(&str, &str)]) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let root = dir.path();
        let mut env = HashMap::new();
        env.insert("APPDATA".into(), p(root.join("Roaming")));
        env.insert("LOCALAPPDATA".into(), p(root.join("Local")));
        env.insert("USERPROFILE".into(), p(root.join("home")));
        env.insert("HOME".into(), p(root.join("home")));
        for (k, v) in extra {
            env.insert((*k).into(), (*v).into());
        }
        Sandbox {
            cfg: Config::from_maps(HashMap::new(), env),
            dir,
        }
    }
    pub fn root(&self) -> &Path {
        self.dir.path()
    }
    pub fn cursor_db(&self) -> PathBuf {
        self.root()
            .join("Roaming/Cursor/User/globalStorage/state.vscdb")
    }
    pub fn windsurf_db(&self) -> PathBuf {
        self.root()
            .join("Roaming/Windsurf/User/globalStorage/state.vscdb")
    }
    pub fn copilot_dir(&self) -> PathBuf {
        self.root().join("Local/github-copilot")
    }
    pub fn devin_toml(&self) -> PathBuf {
        self.root().join("Roaming/devin/credentials.toml")
    }
    pub fn kimi_json(&self) -> PathBuf {
        self.root()
            .join("home/.kimi-code/credentials/kimi-code.json")
    }
    pub fn kimi_device(&self) -> PathBuf {
        self.root().join("home/.kimi-code/device_id")
    }
    pub fn claude_json(&self) -> PathBuf {
        self.root().join("home/.claude/.credentials.json")
    }

    /// build_fixtures() from the Python harness.
    pub fn build(&self, cursor_jwt: &str) {
        make_itemtable(
            &self.cursor_db(),
            &[
                ("cursorAuth/accessToken", cursor_jwt),
                ("cursorAuth/cachedEmail", FAKE_EMAIL),
                ("noise/unrelated", "ignore me"),
            ],
        );
        let auth = json!({"apiKey": FAKE_WINDSURF, "loggedIn": true}).to_string();
        let plan = plan_doc().to_string();
        let acct = json!({"email": FAKE_EMAIL}).to_string();
        make_itemtable(
            &self.windsurf_db(),
            &[
                ("windsurfAuthStatus", &auth),
                ("windsurf.settings.cachedPlanInfo", &plan),
                ("codeium.windsurf", &acct),
            ],
        );
        write(
            &self.copilot_dir().join("apps.json"),
            &json!({
                "ghe.example.invalid:Iv1.fake1111111111": {"user": FAKE_USER, "oauth_token": "FAKE-ENTERPRISE-DO-NOT-USE"},
                "github.com:Iv1.fake0000000000": {"user": FAKE_USER, "oauth_token": FAKE_COPILOT},
            })
            .to_string(),
        );
        write(
            &self.devin_toml(),
            &format!(
                "windsurf_api_key = \"{FAKE_DEVIN}\"\napi_server_url = \"https://api.devin.example.invalid\"\n"
            ),
        );
        write(
            &self.kimi_json(),
            &json!({"access_token": FAKE_KIMI_ACCESS, "refresh_token": FAKE_KIMI_REFRESH})
                .to_string(),
        );
        write(&self.kimi_device(), &format!("{FAKE_DEVICE_ID}\n"));
        let old = SystemTime::now() - Duration::from_secs_f64(STALE_AGE);
        std::fs::File::options()
            .write(true)
            .open(self.windsurf_db())
            .unwrap()
            .set_modified(old)
            .unwrap();
    }

    pub fn make_copilot_authdb(&self) {
        let path = self.copilot_dir().join("auth.db");
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let con = Connection::open(&path).unwrap();
        con.execute_batch(
            "CREATE TABLE oauth_tokens (host TEXT, token_ciphertext BLOB);
             INSERT INTO oauth_tokens VALUES ('github.com', X'00ff00ff');",
        )
        .unwrap();
    }
}

pub fn p(path: PathBuf) -> String {
    path.to_string_lossy().into_owned()
}

pub fn write(path: &Path, text: &str) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(path, text).unwrap();
}

/// A VS Code-shaped state.vscdb, built read-write by the harness (not the crate).
pub fn make_itemtable(path: &Path, rows: &[(&str, &str)]) {
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let _ = std::fs::remove_file(path);
    {
        let con = Connection::open(path).unwrap();
        con.execute(
            "CREATE TABLE ItemTable (key TEXT PRIMARY KEY, value BLOB)",
            [],
        )
        .unwrap();
        for (k, v) in rows {
            con.execute("INSERT INTO ItemTable VALUES (?1, ?2)", [k, v])
                .unwrap();
        }
    }
    for s in ["-wal", "-shm", "-journal"] {
        let _ = std::fs::remove_file(format!("{}{s}", path.display()));
    }
}

/// relpath -> (size, mtime, bytes) for every file under root.
pub fn fingerprint(root: &Path) -> BTreeMap<String, (u64, SystemTime, Vec<u8>)> {
    let mut out = BTreeMap::new();
    let mut stack = vec![root.to_path_buf()];
    while let Some(d) = stack.pop() {
        for e in std::fs::read_dir(&d).unwrap().flatten() {
            let path = e.path();
            if path.is_dir() {
                stack.push(path);
            } else {
                let m = std::fs::metadata(&path).unwrap();
                let rel = path
                    .strip_prefix(root)
                    .unwrap()
                    .to_string_lossy()
                    .into_owned();
                out.insert(
                    rel,
                    (
                        m.len(),
                        m.modified().unwrap(),
                        std::fs::read(&path).unwrap(),
                    ),
                );
            }
        }
    }
    out
}

pub fn sidecars(root: &Path) -> Vec<String> {
    fingerprint(root)
        .into_keys()
        .filter(|k| ["-wal", "-shm", "-journal"].iter().any(|s| k.ends_with(s)))
        .collect()
}

/// Spy runner: records every call, returns a canned token.
#[derive(Default)]
pub struct SpyGh {
    pub calls: RefCell<Vec<&'static str>>,
}
impl GhCli for SpyGh {
    fn which(&self) -> Option<String> {
        self.calls.borrow_mut().push("which");
        Some("gh".into())
    }
    fn auth_token(&self, _exe: &str, _t: u64) -> Result<GhOutput, String> {
        self.calls.borrow_mut().push("auth_token");
        Ok(GhOutput {
            code: 0,
            stdout: format!("{FAKE_COPILOT}-GH\n").into(),
        })
    }
}

pub struct Fixed(pub f64);
impl Clock for Fixed {
    fn now(&self) -> f64 {
        self.0
    }
}

pub static CLOCK: SystemClock = SystemClock;

/// Run `f` with a context bound to the sandbox (WSL enumeration neutralised).
pub fn with_ctx<R>(sb: &Sandbox, gh: Option<&dyn GhCli>, f: impl FnOnce(&Ctx) -> R) -> R {
    let acc = CliPaths {
        cfg: &sb.cfg,
        wsl_homes: Some(vec![]),
    };
    let mut c = Ctx::new(&sb.cfg, &CLOCK, &acc);
    c.gh = gh;
    f(&c)
}

/// exercise_every_read_path() from the Python harness.
pub fn exercise_all(c: &Ctx) -> Vec<String> {
    let mut out = vec![
        serde_json::to_string(&scan_all(c, true)).unwrap(),
        serde_json::to_string(&scan_all(c, false)).unwrap(),
    ];
    for s in provider_slugs() {
        out.push(serde_json::to_string(&cred_locations(c, s)).unwrap());
        out.push(format!("{:?}", read_cred(c, s, false)));
    }
    out.push(windsurf_cached_plan(c).to_string());
    out
}

/// Hold the db on a second connection inside an open read transaction.
pub fn with_db_held<R>(db: &Path, f: impl FnOnce() -> R) -> R {
    let holder = Connection::open(db).unwrap();
    holder.execute_batch("BEGIN").unwrap();
    let _: i64 = holder
        .query_row("SELECT count(*) FROM ItemTable", [], |r| r.get(0))
        .unwrap();
    let r = f();
    holder.execute_batch("ROLLBACK").unwrap();
    r
}
