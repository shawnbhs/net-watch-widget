//! Linux/macOS at-rest key handling + ChaCha20-Poly1305 sealing (task A5).
//!
//! The 256-bit key lives in the OS keystore (Secret Service / Keychain, service
//! `net-watch-rs`, user `vault-key`). With no keystore (headless Linux) it falls back to a 0600
//! key file in the app data dir and logs a one-time warning. The key is never logged.

use std::fs;
use std::io::Write;
use std::path::Path;
use std::sync::Once;

#[cfg(any(target_os = "linux", target_os = "macos"))]
use super::SCHEME_AEAD;
use super::{BACKEND_AEAD_KEYFILE, BACKEND_AEAD_KEYSTORE};

const KEY_LEN: usize = 32;
#[cfg(any(target_os = "linux", target_os = "macos"))]
const NONCE_LEN: usize = 12;

/// Where the random vault key is kept. Real impl: [`KeyringStore`]; tests inject a fake.
pub trait KeyStore: Send + Sync {
    /// `Ok(None)` = no entry yet; `Err` = keystore unavailable (message must not hold secrets).
    fn load(&self) -> Result<Option<Vec<u8>>, String>;
    fn store(&self, key: &[u8]) -> Result<(), String>;
}

/// A resolved vault key. `Debug` is redacted; bytes are zeroed on drop.
pub struct VaultKey {
    bytes: [u8; KEY_LEN],
    in_keystore: bool,
}

impl std::fmt::Debug for VaultKey {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "VaultKey(<redacted>, keystore={})", self.in_keystore)
    }
}
impl PartialEq for VaultKey {
    fn eq(&self, o: &Self) -> bool {
        self.bytes == o.bytes && self.in_keystore == o.in_keystore
    }
}
impl Eq for VaultKey {}

impl Drop for VaultKey {
    fn drop(&mut self) {
        zeroize::Zeroize::zeroize(&mut self.bytes);
    }
}

impl VaultKey {
    /// Explicit-key constructor for tests / callers that resolved their own key.
    pub fn from_bytes(bytes: [u8; KEY_LEN], in_keystore: bool) -> Self {
        Self { bytes, in_keystore }
    }

    pub(crate) fn backend(&self) -> &'static str {
        if self.in_keystore {
            BACKEND_AEAD_KEYSTORE
        } else {
            BACKEND_AEAD_KEYFILE
        }
    }

    /// `nonce | ciphertext | tag`; AAD = the 7 header bytes.
    pub(crate) fn seal(&self, data: &[u8]) -> Option<Vec<u8>> {
        imp::seal(&self.bytes, data)
    }

    pub(crate) fn open(&self, payload: &[u8]) -> Option<Vec<u8>> {
        imp::open(&self.bytes, payload)
    }
}

#[cfg(any(target_os = "linux", target_os = "macos"))]
mod imp {
    use super::*;
    use ring::aead::{Aad, CHACHA20_POLY1305, LessSafeKey, Nonce, UnboundKey};
    use ring::rand::{SecureRandom, SystemRandom};

    fn aad() -> [u8; 7] {
        let mut a = [0u8; 7];
        a[..5].copy_from_slice(crate::MAGIC);
        a[5] = crate::FORMAT_VERSION;
        a[6] = SCHEME_AEAD;
        a
    }

    pub fn random_key() -> Option<[u8; KEY_LEN]> {
        let mut k = [0u8; KEY_LEN];
        SystemRandom::new().fill(&mut k).ok()?;
        Some(k)
    }

    fn key(k: &[u8; KEY_LEN]) -> Option<LessSafeKey> {
        UnboundKey::new(&CHACHA20_POLY1305, k)
            .ok()
            .map(LessSafeKey::new)
    }

    pub fn seal(k: &[u8; KEY_LEN], data: &[u8]) -> Option<Vec<u8>> {
        let mut nonce = [0u8; NONCE_LEN];
        SystemRandom::new().fill(&mut nonce).ok()?;
        let mut buf = data.to_vec();
        let sealed = key(k)?
            .seal_in_place_append_tag(
                Nonce::assume_unique_for_key(nonce),
                Aad::from(aad()),
                &mut buf,
            )
            .ok();
        if sealed.is_none() {
            zeroize::Zeroize::zeroize(&mut buf);
            return None;
        }
        let mut out = Vec::with_capacity(NONCE_LEN + buf.len());
        out.extend_from_slice(&nonce);
        out.extend_from_slice(&buf);
        zeroize::Zeroize::zeroize(&mut buf);
        Some(out)
    }

    pub fn open(k: &[u8; KEY_LEN], payload: &[u8]) -> Option<Vec<u8>> {
        if payload.len() < NONCE_LEN + 16 {
            return None;
        }
        let (n, ct) = payload.split_at(NONCE_LEN);
        let nonce = Nonce::try_assume_unique_for_key(n).ok()?;
        let mut buf = zeroize::Zeroizing::new(ct.to_vec());
        let plain_len = key(k)?
            .open_in_place(nonce, Aad::from(aad()), &mut buf)
            .ok()?
            .len();
        buf.truncate(plain_len);
        Some(std::mem::take(&mut *buf))
    }
}

/// Windows (and anything else): AEAD scheme does not exist; DPAPI is used instead.
#[cfg(not(any(target_os = "linux", target_os = "macos")))]
mod imp {
    use super::*;
    pub fn random_key() -> Option<[u8; KEY_LEN]> {
        None
    }
    pub fn seal(_: &[u8; KEY_LEN], _: &[u8]) -> Option<Vec<u8>> {
        None
    }
    pub fn open(_: &[u8; KEY_LEN], _: &[u8]) -> Option<Vec<u8>> {
        None
    }
}

fn warn_once(why: &str) {
    static W: Once = Once::new();
    W.call_once(|| {
        log::warn!(
            "nw-secrets: no OS keystore ({why}); vault key kept in an owner-only key file instead"
        );
    });
}

fn to_key(v: &[u8]) -> Option<[u8; KEY_LEN]> {
    v.try_into().ok()
}

/// Read an existing key file, or create one (0600 from the first byte on unix).
fn keyfile(path: &Path) -> Option<VaultKey> {
    if let Ok(b) = fs::read(path)
        && let Some(k) = to_key(&b)
    {
        return Some(VaultKey::from_bytes(k, false));
    }
    if path.exists() {
        return None; // wrong-size/unreadable file: never overwrite
    }
    let k = zeroize::Zeroizing::new(imp::random_key()?);
    if let Some(d) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        fs::create_dir_all(d).ok()?;
    }
    let mut o = fs::OpenOptions::new();
    o.write(true).create_new(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        o.mode(0o600);
    }
    let mut f = o.open(path).ok()?;
    if f.write_all(&*k).and_then(|_| f.sync_all()).is_err() {
        let _ = fs::remove_file(path);
        return None;
    }
    Some(VaultKey::from_bytes(*k, false))
}

/// Keystore first; key file when the keystore is unavailable. A key already in the file stays
/// authoritative when the keystore is empty (an earlier headless run sealed files with it).
pub fn resolve_key(ks: &dyn KeyStore, keyfile_path: &Path) -> Option<VaultKey> {
    match ks.load() {
        Ok(Some(v)) => {
            let v = zeroize::Zeroizing::new(v);
            if let Some(k) = to_key(&v) {
                return Some(VaultKey::from_bytes(k, true));
            }
            warn_once("keystore entry has the wrong size");
            keyfile(keyfile_path)
        }
        Ok(None) => {
            if keyfile_path.exists() {
                return keyfile(keyfile_path);
            }
            let k = zeroize::Zeroizing::new(imp::random_key()?);
            if ks.store(&*k).is_ok() {
                return Some(VaultKey::from_bytes(*k, true));
            }
            warn_once("keystore refused the new key");
            keyfile(keyfile_path)
        }
        Err(_) => {
            warn_once("keystore unavailable");
            keyfile(keyfile_path)
        }
    }
}

/// Real keystore (Linux Secret Service, macOS Keychain).
pub struct KeyringStore;

/// What `keyring` 3 searched for up to 0.2.8. Changing any of it loses the
/// vault key of existing users.
#[cfg(target_os = "linux")]
const ENTRY: [(&str, &str); 3] = [
    ("target", "default"),
    ("service", crate::KEYRING_SERVICE),
    ("username", crate::KEYRING_USER),
];

#[cfg(target_os = "linux")]
fn secret_service() -> Result<dbus_secret_service::SecretService, String> {
    use dbus_secret_service::{EncryptionType, SecretService};
    SecretService::connect(EncryptionType::Dh).map_err(|e| e.to_string())
}

#[cfg(target_os = "linux")]
impl KeyStore for KeyringStore {
    fn load(&self) -> Result<Option<Vec<u8>>, String> {
        let ss = secret_service()?;
        let found = ss.search_items(ENTRY.into()).map_err(|e| e.to_string())?;
        let mut items = found.unlocked.iter().chain(&found.locked);
        let Some(item) = items.next() else {
            return Ok(None);
        };
        if items.next().is_some() {
            return Err("more than one vault key".into());
        }
        if item.is_locked().map_err(|e| e.to_string())? {
            item.unlock().map_err(|e| e.to_string())?;
        }
        item.get_secret().map(Some).map_err(|e| e.to_string())
    }
    fn store(&self, key: &[u8]) -> Result<(), String> {
        let ss = secret_service()?;
        let c = ss.get_default_collection().map_err(|e| e.to_string())?;
        if c.is_locked().map_err(|e| e.to_string())? {
            c.unlock().map_err(|e| e.to_string())?;
        }
        c.create_item("Net Watch vault key", ENTRY.into(), key, true, "text/plain")
            .map(|_| ())
            .map_err(|e| e.to_string())
    }
}

#[cfg(target_os = "macos")]
impl KeyStore for KeyringStore {
    fn load(&self) -> Result<Option<Vec<u8>>, String> {
        let e = keyring::Entry::new(crate::KEYRING_SERVICE, crate::KEYRING_USER)
            .map_err(|e| e.to_string())?;
        match e.get_secret() {
            Ok(v) => Ok(Some(v)),
            Err(keyring::Error::NoEntry) => Ok(None),
            Err(e) => Err(e.to_string()),
        }
    }
    fn store(&self, key: &[u8]) -> Result<(), String> {
        keyring::Entry::new(crate::KEYRING_SERVICE, crate::KEYRING_USER)
            .and_then(|e| e.set_secret(key))
            .map_err(|e| e.to_string())
    }
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
impl KeyStore for KeyringStore {
    fn load(&self) -> Result<Option<Vec<u8>>, String> {
        Err("no keystore on this platform".into())
    }
    fn store(&self, _: &[u8]) -> Result<(), String> {
        Err("no keystore on this platform".into())
    }
}

/// Process-wide key, resolved once. Unit tests never touch the real keystore: they get a fixed fake.
pub(crate) fn default_key() -> Option<&'static VaultKey> {
    use std::sync::OnceLock;
    static K: OnceLock<Option<VaultKey>> = OnceLock::new();
    K.get_or_init(|| {
        #[cfg(test)]
        {
            Some(VaultKey::from_bytes([7u8; KEY_LEN], true))
        }
        #[cfg(not(test))]
        {
            let dir = nw_core::app_data_dir(nw_core::config());
            resolve_key(&KeyringStore, &dir.join(crate::KEYFILE_NAME))
        }
    })
    .as_ref()
}

#[cfg(all(test, any(target_os = "linux", target_os = "macos")))]
mod tests {
    use super::*;
    use std::sync::Mutex;

    struct Fake {
        v: Mutex<Option<Vec<u8>>>,
        down: bool,
        refuse_store: bool,
    }
    impl KeyStore for Fake {
        fn load(&self) -> Result<Option<Vec<u8>>, String> {
            if self.down {
                return Err("down".into());
            }
            Ok(self.v.lock().unwrap().clone())
        }
        fn store(&self, k: &[u8]) -> Result<(), String> {
            if self.refuse_store {
                return Err("no".into());
            }
            *self.v.lock().unwrap() = Some(k.to_vec());
            Ok(())
        }
    }
    fn fake(down: bool, refuse_store: bool) -> Fake {
        Fake {
            v: Mutex::new(None),
            down,
            refuse_store,
        }
    }

    #[test]
    fn keystore_key_created_once_and_reused() {
        let d = tempfile::tempdir().unwrap();
        let f = fake(false, false);
        let p = d.path().join("vault.key");
        let a = resolve_key(&f, &p).unwrap();
        let b = resolve_key(&f, &p).unwrap();
        assert!(a == b && a.backend() == BACKEND_AEAD_KEYSTORE);
        assert!(!p.exists());
    }

    #[test]
    fn headless_falls_back_to_0600_keyfile() {
        use std::os::unix::fs::PermissionsExt;
        let d = tempfile::tempdir().unwrap();
        let p = d.path().join("sub").join("vault.key");
        let a = resolve_key(&fake(true, false), &p).unwrap();
        assert_eq!(a.backend(), BACKEND_AEAD_KEYFILE);
        assert_eq!(
            fs::metadata(&p).unwrap().permissions().mode() & 0o777,
            0o600
        );
        let b = resolve_key(&fake(true, false), &p).unwrap();
        assert!(a == b);
        let c = resolve_key(&fake(false, true), &d.path().join("k2")).unwrap();
        assert_eq!(c.backend(), BACKEND_AEAD_KEYFILE);
    }

    #[test]
    fn seal_open_and_tamper() {
        let k = VaultKey::from_bytes([1; 32], true);
        let s1 = k.seal(b"hello-secret").unwrap();
        let s2 = k.seal(b"hello-secret").unwrap();
        assert_ne!(s1, s2, "random nonce");
        assert!(!s1.windows(12).any(|w| w == b"hello-secret"));
        assert_eq!(k.open(&s1).as_deref(), Some(&b"hello-secret"[..]));
        let mut bad = s1.clone();
        *bad.last_mut().unwrap() ^= 1;
        assert_eq!(k.open(&bad), None);
        assert_eq!(VaultKey::from_bytes([2; 32], true).open(&s1), None);
        assert_eq!(k.open(&s1[..10]), None);
        assert!(format!("{k:?}").contains("redacted"));
    }

    #[test]
    fn envelope_roundtrip_with_explicit_key() {
        let s = crate::Secrets::with_key(VaultKey::from_bytes([9; 32], false));
        let blob = s.protect(b"TOKEN-SENTINEL");
        assert_eq!(blob[6], SCHEME_AEAD);
        assert!(crate::is_protected(&blob));
        assert_eq!(s.unprotect(&blob).as_deref(), Some(&b"TOKEN-SENTINEL"[..]));
        assert_eq!(s.backend_name(), BACKEND_AEAD_KEYFILE);
        assert!(s.describe().encrypted);
        // a scheme-3 blob under a different key is Unreadable, not plaintext
        let other = crate::Secrets::with_key(VaultKey::from_bytes([8; 32], false));
        assert_eq!(other.unprotect(&blob), None);
    }
}
