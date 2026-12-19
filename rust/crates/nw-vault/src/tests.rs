//! Ports of tests/ai_accounts_regression.py (vault rows), tests/
//! account_save_failure_regression.py (VaultContract) and the vault half of
//! tests/ai_cli_adopt_regression.py, plus edge cases. Temp dirs and fake
//! secrets only; no network; never the real %APPDATA% or home.

use super::*;
use serde_json::json;
use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

const FAKE_ACCESS: &str = "FAKE-ACCESS-TOKEN-DO-NOT-USE";
const FAKE_REFRESH: &str = "FAKE-REFRESH-TOKEN-DO-NOT-USE";
const FAKE_ROTATED: &str = "FAKE-ROTATED-REFRESH-DO-NOT-USE";

fn claude_cred(expires_ms: i64, sub: &str) -> Value {
    json!({"claudeAiOauth": {
        "accessToken": FAKE_ACCESS, "refreshToken": FAKE_REFRESH,
        "expiresAt": expires_ms, "subscriptionType": sub, "scopes": ["user:inference"]}})
}

fn codex_cred(acct: &str) -> Value {
    json!({"tokens": {"access_token": FAKE_ACCESS, "refresh_token": FAKE_REFRESH, "account_id": acct}})
}

/// aiproviders stand-in: a claude path registered here answers to
/// `claude:acct:<uuid>` (as the CLI state file would make it).
#[derive(Default, Clone)]
struct FakeIdent(Arc<parking_lot::Mutex<HashMap<String, String>>>);

impl FakeIdent {
    fn set(&self, path: &str, uuid: &str) {
        self.0.lock().insert(normcase(path), uuid.to_string());
    }
}

impl Identity for FakeIdent {
    fn candidates(&self, provider: &str, cred: &Value, cred_path: Option<&str>) -> Vec<String> {
        let mut out = Vec::new();
        if provider == "claude"
            && let Some(u) = cred_path.and_then(|p| self.0.lock().get(&normcase(p)).cloned())
        {
            out.push(format!("claude:acct:{u}"));
        }
        out.extend(legacy_fingerprint(provider, cred));
        out
    }
    fn is_durable(&self, fp: &str) -> bool {
        fp.starts_with("codex:")
            || fp.starts_with("claude:acct:")
            || fp.starts_with("claude:email:")
    }
}

struct Rig {
    dir: tempfile::TempDir,
    vault: Vault,
}

impl Rig {
    fn new() -> Self {
        Self::with(Box::new(PlainStore), Box::new(NoProviders))
    }
    fn with(store: Box<dyn SecretStore>, ident: Box<dyn Identity>) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let vdir = dir.path().join("vault");
        fs::create_dir_all(&vdir).unwrap();
        let vault = Vault::new(vdir.join("accounts.json"), store, ident);
        Self { dir, vault }
    }
    fn home(&self) -> PathBuf {
        self.dir.path().join("home")
    }
    fn listing(&self) -> Vec<String> {
        let mut v: Vec<String> = fs::read_dir(self.vault.path().parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .collect();
        v.sort();
        v
    }
    /// Lay fake CLI files under the sandbox home; `None` removes one.
    fn write_cli(&self, claude: Option<&Value>, codex: Option<&Value>) -> (String, String) {
        let c = self.home().join(".claude").join(".credentials.json");
        let x = self.home().join(".codex").join("auth.json");
        for (p, v) in [(&c, claude), (&x, codex)] {
            fs::create_dir_all(p.parent().unwrap()).unwrap();
            match v {
                Some(v) => fs::write(p, serde_json::to_vec(v).unwrap()).unwrap(),
                None => {
                    let _ = fs::remove_file(p);
                }
            }
        }
        (
            c.to_string_lossy().into_owned(),
            x.to_string_lossy().into_owned(),
        )
    }
    fn src(&self) -> FsCliSource {
        let env = HashMap::from([
            (
                "USERPROFILE".to_string(),
                self.home().to_string_lossy().into_owned(),
            ),
            (
                "HOME".to_string(),
                self.home().to_string_lossy().into_owned(),
            ),
        ]);
        FsCliSource::new(Config::from_maps(HashMap::new(), env)).without_wsl()
    }
}

fn first_of<'a>(rows: &'a [Account], p: &str) -> Option<&'a Account> {
    rows.iter().find(|a| a.provider() == Some(p))
}

// ------------------------------------------------------------ fake stores

/// Writes the temp file, then fails (a full disk mid-write).
struct FailingStore;
impl SecretStore for FailingStore {
    fn read(&self, path: &Path) -> (Option<Vec<u8>>, ReadStatus) {
        PlainStore.read(path)
    }
    fn write(&self, path: &Path, data: &[u8], _: bool) -> Result<(), StoreError> {
        let _ = fs::write(sibling(path, ".tmp"), &data[..data.len() / 2]);
        Err(StoreError::Io(io::Error::other("disk full")))
    }
}

/// Refuses every write with the given refusal.
struct RefusingStore(bool);
impl SecretStore for RefusingStore {
    fn read(&self, path: &Path) -> (Option<Vec<u8>>, ReadStatus) {
        PlainStore.read(path)
    }
    fn write(&self, _: &Path, _: &[u8], _: bool) -> Result<(), StoreError> {
        Err(if self.0 {
            StoreError::Unreadable
        } else {
            StoreError::Verification
        })
    }
}

/// Reports success but never persists (read-back must catch it).
struct LyingStore;
impl SecretStore for LyingStore {
    fn read(&self, path: &Path) -> (Option<Vec<u8>>, ReadStatus) {
        PlainStore.read(path)
    }
    fn write(&self, _: &Path, _: &[u8], _: bool) -> Result<(), StoreError> {
        Ok(())
    }
}

/// Fails the first `n` writes, then behaves (retry path).
struct FlakyStore(AtomicUsize);
impl SecretStore for FlakyStore {
    fn read(&self, path: &Path) -> (Option<Vec<u8>>, ReadStatus) {
        PlainStore.read(path)
    }
    fn write(&self, path: &Path, data: &[u8], o: bool) -> Result<(), StoreError> {
        if self.0.load(Ordering::SeqCst) > 0 {
            self.0.fetch_sub(1, Ordering::SeqCst);
            return Err(StoreError::Io(io::Error::other("busy")));
        }
        PlainStore.write(path, data, o)
    }
}

// ================================================= ai_accounts_regression.py

#[test]
fn t01_missing_vault_is_empty() {
    let r = Rig::new();
    let d = r.vault.load();
    assert!(d.accounts.is_empty());
    assert_eq!(d.version, json!(1));
}

#[test]
fn t02_corrupt_vault_is_empty() {
    let r = Rig::new();
    fs::write(
        r.vault.path(),
        b"{\"version\": 1, \"accounts\": [{\"id\": \"a\", \"cr\x00\xff truncated",
    )
    .unwrap();
    assert!(r.vault.load().accounts.is_empty());
    fs::write(r.vault.path(), b"[1,2]").unwrap();
    assert!(r.vault.load().accounts.is_empty());
}

#[test]
fn t03_add_account_gets_id_and_is_listed() {
    let r = Rig::new();
    let a = r
        .vault
        .add_account("claude", "personal", claude_cred(1, "max"), "manual", None)
        .unwrap();
    for k in ["id", "provider", "label", "added_at", "source", "cred"] {
        assert!(a.get(k).is_some(), "missing {k}");
    }
    let id = a.id().unwrap();
    assert_eq!(id.len(), 32);
    assert!(
        id.chars()
            .all(|c| c.is_ascii_hexdigit() && !c.is_ascii_uppercase())
    );
    assert!(r.vault.list_accounts().iter().any(|x| x.id() == Some(id)));
    assert_eq!(a.cred_fp(), Some("claude:max:1"));
    assert!(a.added_at().unwrap().ends_with("+00:00"));
}

#[test]
fn t04_update_cred_survives_reload_and_replaces_whole() {
    let r = Rig::new();
    let mut c = claude_cred(1000, "max");
    c["extra"] = json!("old-only");
    let a = r
        .vault
        .add_account("claude", "personal", c, "manual", None)
        .unwrap();
    let mut new = claude_cred(7200, "max");
    new["claudeAiOauth"]["refreshToken"] = json!(FAKE_ROTATED);
    assert_eq!(
        r.vault.update_cred(a.id().unwrap(), new.clone(), None),
        Ok(true)
    );
    let got = r.vault.get_account(a.id().unwrap()).unwrap();
    assert_eq!(got.cred(), Some(&new));
    assert!(
        got.cred().unwrap().get("extra").is_none(),
        "cred must be replaced, never merged"
    );
    assert!(got.cred_updated_at().is_some());
    assert_eq!(r.vault.update_cred("nope", json!({}), None), Ok(false));
}

#[test]
fn t05_remove_account_booleans() {
    let r = Rig::new();
    let a = r
        .vault
        .add_account(
            "codex",
            "work",
            codex_cred("acct-fake-0001"),
            "manual",
            None,
        )
        .unwrap();
    assert_eq!(r.vault.remove_account(a.id().unwrap()), Ok(true));
    assert!(r.vault.list_accounts().is_empty());
    assert_eq!(r.vault.remove_account("no-such-id-0000"), Ok(false));
}

#[test]
fn t06_rename_preserves_cred_and_blank_rules() {
    let r = Rig::new();
    let cred = claude_cred(5, "max");
    let a = r
        .vault
        .add_account("claude", "old-label", cred.clone(), "manual", None)
        .unwrap();
    let id = a.id().unwrap();
    assert_eq!(r.vault.rename_account(id, "new-label"), Ok(true));
    let got = r.vault.get_account(id).unwrap();
    assert_eq!(got.label(), Some("new-label"));
    assert_eq!(got.cred(), Some(&cred));
    assert_eq!(r.vault.rename_account(id, ""), Ok(true));
    assert_eq!(r.vault.get_account(id).unwrap().label(), Some("claude"));
    // A row with no provider falls back to "account".
    let mut doc = r.vault.load();
    doc.accounts.push(Account::from_map(
        json!({"id": "p0", "label": "x", "cred": {}})
            .as_object()
            .unwrap()
            .clone(),
    ));
    assert_eq!(r.vault.save(&doc), Ok(true));
    assert_eq!(r.vault.rename_account("p0", ""), Ok(true));
    assert_eq!(r.vault.get_account("p0").unwrap().label(), Some("account"));
    assert_eq!(r.vault.rename_account("missing", "x"), Ok(false));
}

#[test]
fn t07_same_provider_multiple_accounts() {
    let r = Rig::new();
    for (l, s) in [("personal", "max"), ("work", "pro"), ("client", "team")] {
        r.vault
            .add_account("claude", l, claude_cred(1, s), "manual", None)
            .unwrap();
    }
    let rows = r.vault.list_accounts();
    let ids: HashSet<_> = rows.iter().map(|a| a.id().unwrap().to_string()).collect();
    assert_eq!(rows.len(), 3);
    assert_eq!(ids.len(), 3);
    let labels: Vec<_> = rows.iter().map(|a| a.label().unwrap()).collect();
    assert_eq!(labels, ["personal", "work", "client"]);
}

#[test]
fn t08_no_sidecar_files() {
    let r = Rig::new();
    let a = r
        .vault
        .add_account("claude", "personal", claude_cred(1, "max"), "manual", None)
        .unwrap();
    for i in 0..3 {
        r.vault
            .update_cred(a.id().unwrap(), claude_cred(i, "max"), None)
            .unwrap();
    }
    assert_eq!(r.listing(), ["accounts.json"]);
}

#[test]
fn t09_failed_save_preserves_vault() {
    let r = Rig::new();
    r.vault
        .add_account("claude", "keeper", claude_cred(1, "max"), "manual", None)
        .unwrap();
    let before = fs::read(r.vault.path()).unwrap();
    let bad = Vault::new(
        r.vault.path().to_path_buf(),
        Box::new(FailingStore),
        Box::new(NoProviders),
    );
    let mut doc = bad.load();
    doc.accounts.push(Account::from_map(
        json!({"id": "bad", "provider": "claude", "label": "poison", "cred": {}})
            .as_object()
            .unwrap()
            .clone(),
    ));
    assert_eq!(bad.save(&doc), Ok(false));
    assert_eq!(fs::read(r.vault.path()).unwrap(), before);
    let labels: Vec<_> = r
        .vault
        .list_accounts()
        .iter()
        .map(|a| a.label().unwrap().to_string())
        .collect();
    assert_eq!(labels, ["keeper"]);
    assert_eq!(
        r.listing(),
        ["accounts.json"],
        "half-written temp must be removed"
    );
}

#[test]
fn stale_tmp_from_interrupted_write_is_removed() {
    let r = Rig::new();
    fs::write(sibling(r.vault.path(), ".tmp"), b"leftover secret copy").unwrap();
    r.vault
        .add_account("codex", "w", codex_cred("a"), "manual", None)
        .unwrap();
    assert_eq!(r.listing(), ["accounts.json"]);
}

#[test]
fn t16_import_from_cli_idempotent() {
    let r = Rig::new();
    r.write_cli(
        Some(&claude_cred(3_600_000, "max")),
        Some(&codex_cred("acct-fake-0001")),
    );
    let src = r.src();
    let first = r.vault.import_from_cli(&src).unwrap();
    assert_eq!(first.new.len(), 2);
    assert_eq!(r.vault.list_accounts().len(), 2);
    for _ in 0..2 {
        assert!(r.vault.import_from_cli(&src).unwrap().new.is_empty());
        assert_eq!(r.vault.list_accounts().len(), 2);
    }
    let c = first_of(&first.new, "claude").unwrap();
    assert_eq!(c.source(), Some("import"));
    assert_eq!(c.label(), Some("claude"));
    assert!(c.cred_path().unwrap().ends_with(".credentials.json"));
    assert_eq!(c.get("fps"), Some(&json!(["claude:max:3600000"])));
}

#[test]
fn t19_vault_path_sandboxed_via_env_only() {
    let tmp = tempfile::tempdir().unwrap();
    let target = tmp.path().join("v").join("accounts.json");
    let file = HashMap::from([(
        "AI_ACCOUNTS_FILE".to_string(),
        "C:\\from\\dotenv.json".to_string(),
    )]);
    let env = HashMap::from([(
        "AI_ACCOUNTS_FILE".to_string(),
        target.to_string_lossy().into_owned(),
    )]);
    assert_eq!(accounts_file(&Config::from_maps(file.clone(), env)), target);
    // .env alone is ignored (process env only, aiaccounts.py:179).
    let env = HashMap::from([
        (
            "APPDATA".to_string(),
            tmp.path().to_string_lossy().into_owned(),
        ),
        (
            "USERPROFILE".to_string(),
            tmp.path().to_string_lossy().into_owned(),
        ),
    ]);
    let p = accounts_file(&Config::from_maps(file, env));
    assert!(p.starts_with(tmp.path()));
    assert!(p.ends_with(Path::new("net-watch-ui").join("accounts.json")));
}

#[test]
fn t20_forget_blocks_reimport() {
    let r = Rig::new();
    r.write_cli(
        Some(&claude_cred(3_600_000, "max")),
        Some(&codex_cred("acct-fake-0001")),
    );
    let src = r.src();
    let first = r.vault.import_from_cli(&src).unwrap();
    let row = first_of(&first.new, "claude").unwrap();
    assert_eq!(r.vault.forget_account(row.id().unwrap()), Ok(true));
    let stones = r.vault.list_forgotten();
    assert_eq!(stones.len(), 1);
    assert_eq!(stones[0]["provider"], json!("claude"));
    assert!(r.vault.tombstones_path().exists());
    let again = r.vault.import_from_cli(&src).unwrap();
    assert!(first_of(&again.new, "claude").is_none());
    let rows = r.vault.list_accounts();
    assert!(first_of(&rows, "claude").is_none());
    assert!(first_of(&rows, "codex").is_some());
}

#[test]
fn t21_tombstone_survives_vault_wipe() {
    let r = Rig::new();
    r.write_cli(
        Some(&claude_cred(3_600_000, "max")),
        Some(&codex_cred("acct-fake-0001")),
    );
    let src = r.src();
    let row = first_of(&r.vault.import_from_cli(&src).unwrap().new, "claude")
        .unwrap()
        .clone();
    assert_eq!(r.vault.forget_account(row.id().unwrap()), Ok(true));
    fs::remove_file(r.vault.path()).unwrap();
    assert!(r.vault.load().accounts.is_empty());
    assert!(r.vault.tombstones_path().exists());
    let again = r.vault.import_from_cli(&src).unwrap();
    assert!(first_of(&again.new, "claude").is_none());
    assert!(first_of(&again.new, "codex").is_some());
}

#[test]
fn t22_allow_reimport_undoes_the_tombstone() {
    let r = Rig::new();
    let (cpath, _) = r.write_cli(Some(&claude_cred(3_600_000, "max")), None);
    let src = r.src();
    let row = first_of(&r.vault.import_from_cli(&src).unwrap().new, "claude")
        .unwrap()
        .clone();
    assert_eq!(r.vault.forget_account(row.id().unwrap()), Ok(true));
    assert!(first_of(&r.vault.import_from_cli(&src).unwrap().new, "claude").is_none());
    assert_eq!(r.vault.allow_reimport("claude", Some(&cpath), None), 1);
    assert!(r.vault.list_forgotten().is_empty());
    assert!(first_of(&r.vault.import_from_cli(&src).unwrap().new, "claude").is_some());
}

#[test]
fn t23_coerce_preserves_allowlisted_top_level_keys() {
    let r = Rig::new();
    r.vault
        .add_account("claude", "personal", claude_cred(1, "max"), "manual", None)
        .unwrap();
    let mut v = r.vault.load().to_value();
    v["imported_from_cli"] = json!(true);
    v["definitely_not_allowlisted"] = json!({"smuggled": true});
    assert_eq!(r.vault.save(&VaultDoc::coerce(&v)), Ok(true));
    let back = r.vault.load();
    assert_eq!(r.vault.save(&back), Ok(true));
    let raw: Value = serde_json::from_slice(&fs::read(r.vault.path()).unwrap()).unwrap();
    assert_eq!(raw["imported_from_cli"], json!(true));
    assert!(raw.get("definitely_not_allowlisted").is_none());
    assert_eq!(r.vault.load().accounts.len(), 1);
}

#[test]
fn t24_fingerprint_drift_still_tombstoned() {
    let r = Rig::new();
    let before = claude_cred(3_600_000, "max");
    let (cpath, _) = r.write_cli(Some(&before), None);
    let src = r.src();
    let row = first_of(&r.vault.import_from_cli(&src).unwrap().new, "claude")
        .unwrap()
        .clone();
    assert_eq!(r.vault.forget_account(row.id().unwrap()), Ok(true));
    let after = claude_cred(99_999_000, "max");
    assert_ne!(
        r.vault.cred_fingerprint("claude", &before, None),
        r.vault.cred_fingerprint("claude", &after, None)
    );
    r.write_cli(Some(&after), None);
    let m = r
        .vault
        .tombstone_match("claude", Some(&after), Some(&cpath))
        .unwrap();
    assert_eq!(m.reason, "cred-path");
    assert!(first_of(&r.vault.import_from_cli(&src).unwrap().new, "claude").is_none());
}

#[test]
fn t25_shared_cred_path_stays_blocked_until_undo() {
    let r = Rig::new();
    let original = claude_cred(3_600_000, "max");
    let (cpath, _) = r.write_cli(Some(&original), None);
    let src = r.src();
    let row = first_of(&r.vault.import_from_cli(&src).unwrap().new, "claude")
        .unwrap()
        .clone();
    assert_eq!(r.vault.forget_account(row.id().unwrap()), Ok(true));
    let other = claude_cred(123_456_000, "pro");
    r.write_cli(Some(&other), None);
    assert!(r.vault.is_tombstoned("claude", Some(&other), Some(&cpath)));
    assert!(first_of(&r.vault.import_from_cli(&src).unwrap().new, "claude").is_none());
    assert!(r.vault.allow_reimport("claude", Some(&cpath), None) >= 1);
    let back = r.vault.import_from_cli(&src).unwrap();
    let b = first_of(&back.new, "claude").unwrap();
    assert_eq!(
        r.vault.cred_fingerprint("claude", b.cred().unwrap(), None),
        Some("claude:pro:123456000".into())
    );
}

// ============================================ account_save_failure_regression

#[test]
fn add_account_raises_when_save_fails() {
    let r = Rig::with(Box::new(FailingStore), Box::new(NoProviders));
    let e = r
        .vault
        .add_account("codex", "x", codex_cred("acct-fake-0001"), "manual", None)
        .unwrap_err();
    assert_eq!(e, VaultError::NotSaved);
    assert!(e.to_string().contains("not saved"));
    assert_eq!(refusal_reason(&e), None);
    assert!(r.vault.list_accounts().is_empty());
}

#[test]
fn add_account_raises_when_readback_lies() {
    let r = Rig::with(Box::new(LyingStore), Box::new(NoProviders));
    assert_eq!(
        r.vault
            .add_account("codex", "x", codex_cred("a"), "manual", None)
            .unwrap_err(),
        VaultError::NotSaved
    );
}

#[test]
fn add_account_succeeds_when_saved() {
    let r = Rig::new();
    let a = r
        .vault
        .add_account("codex", "x", codex_cred("acct-fake-0001"), "manual", None)
        .unwrap();
    let ids: Vec<_> = r
        .vault
        .list_accounts()
        .iter()
        .map(|x| x.id().unwrap().to_string())
        .collect();
    assert_eq!(ids, [a.id().unwrap()]);
}

#[test]
fn import_from_cli_raises_when_save_fails() {
    let r = Rig::with(Box::new(FailingStore), Box::new(NoProviders));
    r.write_cli(None, Some(&codex_cred("acct-fake-0001")));
    let e = r.vault.import_from_cli(&r.src()).unwrap_err();
    assert!(e.to_string().contains("not saved"));
}

#[test]
fn flaky_save_then_retry_succeeds() {
    let r = Rig::with(
        Box::new(FlakyStore(AtomicUsize::new(1))),
        Box::new(NoProviders),
    );
    assert_eq!(
        r.vault
            .add_account("codex", "x", codex_cred("a"), "manual", None)
            .unwrap_err(),
        VaultError::NotSaved
    );
    assert!(
        r.vault
            .add_account("codex", "x", codex_cred("a"), "manual", None)
            .is_ok()
    );
    assert_eq!(r.vault.list_accounts().len(), 1);
}

#[test]
fn refusals_propagate_with_exact_reasons() {
    let r = Rig::with(Box::new(RefusingStore(true)), Box::new(NoProviders));
    let e = r
        .vault
        .add_account("codex", "x", codex_cred("a"), "manual", None)
        .unwrap_err();
    assert_eq!(
        refusal_reason(&e),
        Some(
            "vault locked: this machine could not read the accounts already stored, so nothing was overwritten"
        )
    );
    assert_eq!(e.type_name(), "VaultUnreadableError");
    assert_eq!(r.vault.save(&VaultDoc::empty()), Err(Refusal::Unreadable));
    let r = Rig::with(Box::new(RefusingStore(false)), Box::new(NoProviders));
    let e = r
        .vault
        .add_account("codex", "x", codex_cred("a"), "manual", None)
        .unwrap_err();
    assert_eq!(
        e.refusal_reason(),
        Some("vault write refused: the encrypted copy did not read back")
    );
    assert_eq!(
        e.to_string(),
        "vault write refused: the encrypted copy did not read back"
    );
    assert_eq!(r.listing(), Vec::<String>::new());
}

// ============================================ ai_cli_adopt_regression (vault)

#[test]
fn update_cred_restamps_identity_only_when_fps_given() {
    let id = FakeIdent::default();
    let r = Rig::with(Box::new(PlainStore), Box::new(id.clone()));
    let (cpath, _) = r.write_cli(Some(&claude_cred(1, "max")), None);
    let a = r
        .vault
        .add_account("claude", "c", claude_cred(1, "max"), "import", Some(&cpath))
        .unwrap();
    assert_eq!(a.cred_fp(), Some("claude:max:1"));
    let aid = a.id().unwrap();
    // Adoption without fps leaves the old stamp.
    r.vault
        .update_cred(aid, claude_cred(2, "max"), None)
        .unwrap();
    assert_eq!(
        r.vault.get_account(aid).unwrap().cred_fp(),
        Some("claude:max:1")
    );
    id.set(&cpath, "uuid-one");
    let fps = r
        .vault
        .cred_fingerprint_candidates("claude", &claude_cred(5, "max"), Some(&cpath));
    assert_eq!(fps, ["claude:acct:uuid-one", "claude:max:5"]);
    r.vault
        .update_cred(aid, claude_cred(5, "max"), Some(&fps))
        .unwrap();
    let got = r.vault.get_account(aid).unwrap();
    assert_eq!(got.cred_fp(), Some("claude:acct:uuid-one"));
    assert_eq!(
        got.get("fps"),
        Some(&json!(["claude:acct:uuid-one", "claude:max:5"]))
    );
}

#[test]
fn durable_stamp_matches_after_refresh_and_ranks_first() {
    let id = FakeIdent::default();
    let r = Rig::with(Box::new(PlainStore), Box::new(id.clone()));
    let (cpath, _) = r.write_cli(Some(&claude_cred(1000, "max")), None);
    id.set(&cpath, "uuid-one");
    let src = r.src();
    let row = r.vault.import_from_cli(&src).unwrap().new.remove(0);
    assert_eq!(row.cred_fp(), Some("claude:acct:uuid-one"));
    // CLI silently refreshed: legacy fp drifts, durable one still matches.
    let refreshed = claude_cred(9000, "max");
    r.write_cli(Some(&refreshed), None);
    assert!(
        r.vault.import_from_cli(&src).unwrap().new.is_empty(),
        "same account is not re-added"
    );
    assert_eq!(r.vault.forget_account(row.id().unwrap()), Ok(true));
    let m = r
        .vault
        .tombstone_match("claude", Some(&refreshed), Some(&cpath))
        .unwrap();
    assert_eq!(m.reason, "durable-fp");
    assert!(m.durable);
    assert_eq!(m.fp.as_deref(), Some("claude:acct:uuid-one"));
    // Different account on another path: no match at all.
    id.set("elsewhere", "uuid-two");
    assert!(
        r.vault
            .tombstone_match("claude", Some(&refreshed), Some("elsewhere"))
            .is_none()
    );
}

// ============================================ edge cases

#[test]
fn legacy_fingerprint_shapes() {
    assert_eq!(
        legacy_fingerprint("claude", &claude_cred(1700000000000, "max")).as_deref(),
        Some("claude:max:1700000000000")
    );
    assert_eq!(
        legacy_fingerprint("claude", &json!({"claudeAiOauth": {}})).as_deref(),
        Some("claude:?:0")
    );
    assert_eq!(
        legacy_fingerprint(
            "claude",
            &json!({"claudeAiOauth": {"subscriptionType": "", "expiresAt": 0}})
        )
        .as_deref(),
        Some("claude:?:0")
    );
    assert_eq!(
        legacy_fingerprint("claude", &json!({"claudeAiOauth": {"expiresAt": 1.5}})).as_deref(),
        Some("claude:?:1.5")
    );
    assert_eq!(
        legacy_fingerprint("claude", &json!({"claudeAiOauth": {"expiresAt": 2.0}})).as_deref(),
        Some("claude:?:2.0")
    );
    assert_eq!(
        legacy_fingerprint("claude", &json!({"claudeAiOauth": "x"})),
        None
    );
    assert_eq!(
        legacy_fingerprint("codex", &codex_cred("acct-1")).as_deref(),
        Some("codex:acct-1")
    );
    assert_eq!(
        legacy_fingerprint("codex", &json!({"tokens": {"account_id": ""}})),
        None
    );
    assert_eq!(legacy_fingerprint("cursor", &json!({})), None);
    assert_eq!(legacy_fingerprint("codex", &json!([1])), None);
    assert!(NoProviders.is_durable("codex:x"));
    assert!(!NoProviders.is_durable("claude:max:1"));
}

#[test]
fn stored_fingerprints_reads_legacy_fp_and_fps() {
    let m = json!({"fps": ["a", "", "b", "a", 3], "fp": "c", "cred_fp": "d"});
    assert_eq!(stored_fingerprints(m.as_object().unwrap()), ["a", "b", "c"]);
    let m = json!({"fp": "", "cred_fp": "d"});
    assert_eq!(stored_fingerprints(m.as_object().unwrap()), ["d"]);
}

#[test]
fn import_label_dedupes_from_two() {
    let mk =
        |l: &str| Account::from_map(json!({"id": "x", "label": l}).as_object().unwrap().clone());
    assert_eq!(import_label("claude", &[]), "claude");
    assert_eq!(import_label("claude", &[mk("claude")]), "claude 2");
    assert_eq!(
        import_label("claude", &[mk("claude"), mk("claude 2"), mk("claude 4")]),
        "claude 3"
    );
    let r = Rig::new();
    r.vault
        .add_account("claude", "", claude_cred(1, "max"), "weird", None)
        .unwrap();
    let rows = r.vault.list_accounts();
    assert_eq!(rows[0].label(), Some("claude"));
    assert_eq!(rows[0].source(), Some("manual"));
    // Second claude copy via import gets "claude 2".
    let (_, _) = r.write_cli(Some(&claude_cred(77, "pro")), None);
    let n = r.vault.import_from_cli(&r.src()).unwrap().new;
    assert_eq!(n[0].label(), Some("claude 2"));
}

#[test]
fn cli_cred_paths_order_and_dedupe() {
    let home = if cfg!(windows) { "C:\\U" } else { "/u" };
    let env = HashMap::from([
        ("USERPROFILE".to_string(), home.to_string()),
        ("HOME".to_string(), home.to_string()),
        ("X".to_string(), "xx".to_string()),
        (
            "CLAUDE_CRED_PATHS".to_string(),
            " %X%/a.json ; ;%X%/a.json".to_string(),
        ),
    ]);
    let cfg = Config::from_maps(HashMap::new(), env);
    let def = Path::new(home)
        .join(".claude")
        .join(".credentials.json")
        .to_string_lossy()
        .into_owned();
    let p = cli_cred_paths(&cfg, "claude", &[home.to_string(), "W".into()]);
    let w = Path::new("W")
        .join(".claude")
        .join(".credentials.json")
        .to_string_lossy()
        .into_owned();
    assert_eq!(p, ["xx/a.json".to_string(), def, w]);
    assert!(cli_cred_paths(&cfg, "cursor", &[]).is_empty());
    let x = cli_cred_paths(&cfg, "codex", &[]);
    assert_eq!(
        x,
        [Path::new(home)
            .join(".codex")
            .join("auth.json")
            .to_string_lossy()
            .into_owned()]
    );
}

struct StaleSrc {
    paths: Vec<String>,
    creds: HashMap<String, Value>,
    verdicts: Vec<(String, CandVerdict)>,
}
impl CliSource for StaleSrc {
    fn cred_paths(&self, p: &str) -> Vec<String> {
        if p == "claude" {
            self.paths.clone()
        } else {
            Vec::new()
        }
    }
    fn read_json(&self, path: &str) -> Option<Value> {
        self.creds.get(path).cloned()
    }
    fn verdicts(&self, p: &str) -> Vec<(String, CandVerdict)> {
        if p == "claude" {
            self.verdicts.clone()
        } else {
            Vec::new()
        }
    }
}

#[test]
fn stale_copy_refused_before_dedupe() {
    let id = FakeIdent::default();
    id.set("win", "uuid-one");
    id.set("wsl", "uuid-one");
    let r = Rig::with(Box::new(PlainStore), Box::new(id));
    let dead = json!({"claudeAiOauth": {"accessToken": "", "expiresAt": 0}});
    let live = claude_cred(5_000, "max");
    let src = StaleSrc {
        paths: vec!["win".into(), "wsl".into(), "empty".into()],
        creds: HashMap::from([
            ("win".into(), dead),
            ("wsl".into(), live.clone()),
            ("empty".into(), json!({})),
        ]),
        verdicts: vec![(
            "WIN".into(),
            CandVerdict {
                state: Some("stale".into()),
                reason: None,
            },
        )],
    };
    let out = r.vault.import_from_cli(&src).unwrap();
    // normcase makes "WIN" match "win" only on Windows.
    if cfg!(windows) {
        assert_eq!(out.skipped.len(), 1);
        assert_eq!(out.skipped[0].path, "win");
        assert_eq!(
            out.skipped[0].reason,
            "win is past the refresh-token lifetime, so it cannot be renewed and only a real re-login revives it"
        );
        assert_eq!(out.new.len(), 1);
        assert_eq!(out.new[0].cred(), Some(&live));
    } else {
        assert!(out.skipped.is_empty());
    }
    // An explicit reason travels verbatim.
    let r2 = Rig::new();
    let src = StaleSrc {
        paths: vec!["p".into()],
        creds: HashMap::from([("p".into(), live)]),
        verdicts: vec![(
            "p".into(),
            CandVerdict {
                state: Some("stale".into()),
                reason: Some("R_STALE text".into()),
            },
        )],
    };
    let out = r2.vault.import_from_cli(&src).unwrap();
    assert_eq!(out.skipped[0].reason, "R_STALE text");
    assert!(out.new.is_empty());
    assert!(!r2.vault.path().exists(), "nothing new → no save");
}

#[test]
fn tombstone_file_format_and_invalid_entries_dropped() {
    let r = Rig::new();
    let (cpath, _) = r.write_cli(None, Some(&codex_cred("acct-9")));
    let a = r
        .vault
        .add_account("codex", "w", codex_cred("acct-9"), "import", Some(&cpath))
        .unwrap();
    // Manual row with no fingerprint and no path: nothing to tombstone.
    let m = r
        .vault
        .add_account("cursor", "m", json!({"k": 1}), "manual", None)
        .unwrap();
    assert_eq!(r.vault.forget_account(m.id().unwrap()), Ok(true));
    assert!(!r.vault.tombstones_path().exists());
    assert_eq!(r.vault.forget_account(a.id().unwrap()), Ok(true));
    let raw: Value = serde_json::from_slice(&fs::read(r.vault.tombstones_path()).unwrap()).unwrap();
    assert_eq!(raw["version"], json!(1));
    let t = &raw["forgotten"][0];
    let keys: Vec<_> = t.as_object().unwrap().keys().cloned().collect();
    assert_eq!(
        keys,
        [
            "provider",
            "fp",
            "cred_path",
            "removed_at",
            "cred_fp",
            "fps"
        ]
    );
    assert_eq!(t["fp"], json!("codex:acct-9"));
    assert_eq!(t["cred_path"], json!(normcase(&cpath)));
    let text = String::from_utf8(fs::read(r.vault.tombstones_path()).unwrap()).unwrap();
    assert!(
        !text.contains(FAKE_REFRESH) && !text.contains(FAKE_ACCESS),
        "no secrets in tombstones"
    );
    // Junk entries are dropped on load.
    let mut v = raw.clone();
    v["forgotten"].as_array_mut().unwrap().extend([
        json!({"provider": "codex"}),
        json!({"fp": "x"}),
        json!(3),
    ]);
    fs::write(r.vault.tombstones_path(), serde_json::to_vec(&v).unwrap()).unwrap();
    assert_eq!(r.vault.list_forgotten().len(), 1);
    fs::write(r.vault.tombstones_path(), b"garbage").unwrap();
    assert!(r.vault.list_forgotten().is_empty());
}

#[test]
fn allow_reimport_by_fp_and_clear_all() {
    let r = Rig::new();
    for acct in ["a1", "a2"] {
        let a = r
            .vault
            .add_account("codex", acct, codex_cred(acct), "manual", None)
            .unwrap();
        r.vault.forget_account(a.id().unwrap()).unwrap();
    }
    let c = r
        .vault
        .add_account("claude", "c", claude_cred(1, "max"), "manual", None)
        .unwrap();
    r.vault.forget_account(c.id().unwrap()).unwrap();
    assert_eq!(r.vault.list_forgotten().len(), 3);
    assert_eq!(r.vault.allow_reimport("", None, None), 0);
    assert_eq!(r.vault.allow_reimport("codex", None, Some("codex:nope")), 0);
    assert_eq!(r.vault.allow_reimport("codex", None, Some("codex:a1")), 1);
    assert_eq!(r.vault.allow_reimport("codex", None, None), 1);
    assert_eq!(r.vault.list_forgotten().len(), 1);
    assert!(
        r.vault
            .is_tombstoned("claude", Some(&claude_cred(1, "max")), None)
    );
    assert!(
        !r.vault
            .is_tombstoned("", Some(&claude_cred(1, "max")), None)
    );
}

#[test]
fn coerce_rules() {
    let d = VaultDoc::coerce(
        &json!({"version": 7, "accounts": [{"id": "a"}, {"id": ""}, {"x": 1}, 5], "junk": 1}),
    );
    assert_eq!(d.version, json!(7));
    assert_eq!(d.accounts.len(), 1);
    assert_eq!(
        VaultDoc::coerce(&json!({"version": "1", "accounts": {}})).version,
        json!(1)
    );
    assert_eq!(VaultDoc::coerce(&json!({"version": 1.5})).version, json!(1));
    assert_eq!(VaultDoc::coerce(&json!("x")), VaultDoc::empty());
    let v = VaultDoc::coerce(&json!({"accounts": [], "imported_from_cli": null}));
    assert_eq!(
        v.imported_from_cli,
        Some(Value::Null),
        "key presence is what is allowlisted"
    );
}

#[test]
fn document_byte_shape_matches_python_json_dumps_indent2() {
    let v = json!({"version": 1, "accounts": [{"id": "ab", "label": "کار\u{1F600}", "n": [], "o": {}}]});
    let got = String::from_utf8(dumps_indent2(&v).unwrap()).unwrap();
    // python: json.dumps(v, indent=2)
    let want = "{\n  \"version\": 1,\n  \"accounts\": [\n    {\n      \"id\": \"ab\",\n      \"label\": \"\\u06a9\\u0627\\u0631\\ud83d\\ude00\",\n      \"n\": [],\n      \"o\": {}\n    }\n  ]\n}";
    assert_eq!(got, want);
    let r = Rig::new();
    let a = r
        .vault
        .add_account("codex", "w", codex_cred("z"), "manual", None)
        .unwrap();
    let text = String::from_utf8(fs::read(r.vault.path()).unwrap()).unwrap();
    assert!(text.starts_with("{\n  \"version\": 1,\n  \"accounts\": [\n    {\n      \"id\": "));
    let keys: Vec<_> = a.as_map().keys().cloned().collect();
    assert_eq!(
        keys,
        [
            "id", "provider", "label", "added_at", "source", "cred", "cred_fp", "fps"
        ]
    );
}

#[test]
fn iso_format_like_python() {
    let t = time::macros::datetime!(2026-12-16 03:04:05.000123 UTC);
    assert_eq!(iso_utc(t), "2026-12-16T03:04:05.000123+00:00");
    let t = time::macros::datetime!(2026-12-16 03:04:05 UTC);
    assert_eq!(iso_utc(t), "2026-12-16T03:04:05+00:00");
}

#[test]
fn debug_never_prints_secrets() {
    let r = Rig::new();
    let a = r
        .vault
        .add_account("codex", "w", codex_cred("z"), "manual", None)
        .unwrap();
    let s = format!("{a:?} {:?}", r.vault.load());
    assert!(!s.contains(FAKE_ACCESS) && !s.contains(FAKE_REFRESH));
    let red = a.redacted().to_string();
    assert!(!red.contains(FAKE_ACCESS));
    assert!(red.contains("\"cred_path\":null"));
}

// ============================================ first-run import latch (core.py)

#[test]
fn migrate_once_notes_and_latch() {
    let r = Rig::new();
    r.write_cli(None, Some(&codex_cred("acct-1")));
    let src = r.src();
    let mut swept = 0;
    let (n, note) = r.vault.migrate_once(&src, &mut || {
        swept += 1;
        0
    });
    assert_eq!((n, note.as_str()), (1, "imported"));
    assert_eq!(swept, 1);
    assert!(
        r.vault.load().imported_from_cli.is_some(),
        "stamp lands in the vault"
    );
    assert!(!r.vault.marker_path().exists());
    assert_eq!(r.vault.migrate_once(&src, &mut || 0).1, "already imported");
}

#[test]
fn migrate_once_vault_not_empty_and_import_failed() {
    let r = Rig::new();
    r.vault
        .add_account("codex", "w", codex_cred("acct-1"), "manual", None)
        .unwrap();
    assert_eq!(
        r.vault.migrate_once(&r.src(), &mut || 0),
        (0, "vault not empty".to_string())
    );
    assert!(r.vault.migrated_already());

    let f = Rig::with(Box::new(FailingStore), Box::new(NoProviders));
    f.write_cli(None, Some(&codex_cred("acct-1")));
    assert_eq!(
        f.vault.migrate_once(&f.src(), &mut || 0),
        (0, "import failed (VaultNotSavedError)".to_string())
    );
    assert!(
        !f.vault.migrated_already(),
        "a failed import is not stamped"
    );
}

#[test]
fn mark_migrated_never_writes_back_a_lossy_load() {
    let r = Rig::new();
    fs::write(r.vault.path(), b"\x01\x02 unreadable blob").unwrap();
    let before = fs::read(r.vault.path()).unwrap();
    assert!(!r.vault.load_trustworthy(&r.vault.load()));
    assert!(r.vault.mark_migrated());
    assert_eq!(fs::read(r.vault.path()).unwrap(), before, "vault untouched");
    let m = fs::read_to_string(r.vault.marker_path()).unwrap();
    assert!(m.parse::<i64>().unwrap() > 1_700_000_000);
    assert!(r.vault.migrated_already());
}

#[test]
fn marker_used_when_vault_write_fails() {
    let r = Rig::with(Box::new(FailingStore), Box::new(NoProviders));
    assert!(r.vault.mark_migrated());
    assert!(r.vault.marker_path().exists());
}

#[cfg(unix)]
#[test]
fn unix_writes_are_owner_only() {
    use std::os::unix::fs::PermissionsExt;
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("sub").join("accounts.json");
    PlainStore.write(&p, b"{}", false).unwrap();
    assert_eq!(
        fs::metadata(&p).unwrap().permissions().mode() & 0o777,
        0o600
    );
    // overwrite with a loose stale temp present: result still 0600
    let mut t = p.as_os_str().to_owned();
    t.push(".tmp");
    fs::write(&t, b"x").unwrap();
    fs::set_permissions(&t, fs::Permissions::from_mode(0o644)).unwrap();
    PlainStore.write(&p, b"{\"a\":1}", false).unwrap();
    assert_eq!(
        fs::metadata(&p).unwrap().permissions().mode() & 0o777,
        0o600
    );
    assert_eq!(fs::read(&p).unwrap(), b"{\"a\":1}");
}
