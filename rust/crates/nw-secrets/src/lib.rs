//! nw-secrets: encryption at rest for the AI credential vault.
//!
//! Byte-compatible port of `aisecrets.py` (824 lines). A blob is
//! `b"NWSEC" | format_version (1) | scheme (1 = DPAPI user, 2 = plaintext) | payload`
//! (aisecrets.py:78-90). A file without the header is a legacy plaintext vault and
//! is returned unchanged (aisecrets.py:377-393).
//!
//! Threat model (aisecrets.py:31-59): DPAPI user scope protects against another
//! account on this machine and against a copied file. It does NOT protect against
//! code running as this same user. The plaintext fallback is never silent:
//! [`Secrets::available`] is false, [`Secrets::backend_name`] says
//! `plaintext-fallback`, [`is_protected`] is false (aisecrets.py:61-76).
//!
//! Nothing in this crate ever puts secret bytes into an error, `Debug` or `Display`.

use std::fmt;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

mod aead;
pub use aead::{KeyStore, KeyringStore, VaultKey, resolve_key};

use nw_core::Config;

// ---------------------------------------------------------------- constants

/// aisecrets.py:128 — bumped only if the envelope itself changes shape.
pub const FORMAT_VERSION: u8 = 1;
/// aisecrets.py:130
pub const MAGIC: &[u8; 5] = b"NWSEC";
/// aisecrets.py:131
pub const HEADER_LEN: usize = MAGIC.len() + 2;
/// aisecrets.py:136 — on-disk constant, never reuse.
pub const SCHEME_DPAPI_USER: u8 = 1;
/// aisecrets.py:137 — on-disk constant, never reuse.
pub const SCHEME_PLAINTEXT: u8 = 2;
/// aisecrets.py:139
pub const BACKEND_DPAPI: &str = "dpapi-user";
/// aisecrets.py:140
pub const BACKEND_PLAINTEXT: &str = "plaintext-fallback";
/// aisecrets.py:425 (`blob_kind` for a header-less document)
pub const KIND_LEGACY: &str = "legacy-unwrapped";
/// aisecrets.py:430 (`blob_kind` for unknown scheme / future version)
pub const KIND_UNKNOWN: &str = "unknown";
/// aisecrets.py:176 — process env only; truthy `1,true,yes,on` forces the fallback.
pub const DISABLE_ENV: &str = "NET_WATCH_SECRETS_PLAINTEXT";
/// aisecrets.py:183 — public, frozen DPAPI domain separator (changing it strands every blob).
pub const ENTROPY: &[u8] = b"net-watch-widget/ai-credential-vault/v1";
/// aisecrets.py:185 — `CRYPTPROTECT_UI_FORBIDDEN`. `CRYPTPROTECT_LOCAL_MACHINE` (0x04)
/// is deliberately never passed (aisecrets.py:186-188).
pub const CRYPTPROTECT_UI_FORBIDDEN: u32 = 0x01;

/// Scheme 3: ChaCha20-Poly1305, random 256-bit key held in the OS keystore (or the 0600 key-file
/// fallback). Payload = `nonce(12) | ciphertext | tag(16)`; AAD = the 7 header bytes.
pub const SCHEME_AEAD: u8 = 3;
pub const BACKEND_AEAD_KEYSTORE: &str = "aead-keystore";
pub const BACKEND_AEAD_KEYFILE: &str = "aead-keyfile";
/// `blob_kind` of a scheme-3 blob (keystore vs key file is a property of the key, not the blob).
pub const BACKEND_AEAD: &str = "aead-chacha20poly1305";
/// keyring service / user.
pub const KEYRING_SERVICE: &str = "net-watch-rs";
pub const KEYRING_USER: &str = "vault-key";
/// Headless fallback key file name inside the app data dir.
pub const KEYFILE_NAME: &str = "vault.key";
const NOTE_AEAD_KEYSTORE: &str = "ChaCha20-Poly1305 with a random key held in the OS keystore \
(Secret Service / Keychain). Another user or a copied file cannot decrypt it. Code running as this user can.";
const NOTE_AEAD_KEYFILE: &str = "ChaCha20-Poly1305 with a random key in an owner-only (0600) key \
file: no OS keystore is available. Protects against a leaked vault file alone, not against \
anyone who can read the key file.";

const NOTE_DPAPI: &str = "DPAPI user scope: another user on this machine, or a copy of the \
file taken elsewhere, cannot decrypt it. Code running as this user can.";
const NOTE_PLAINTEXT: &str = "Encryption unavailable on this platform: credentials are stored \
in plaintext inside a marked envelope.";

// ---------------------------------------------------------------- status / errors

/// Read outcome of [`Secrets::read_secret_ex`] (aisecrets.py:142-149).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Status {
    Ok,
    /// Missing file, path through a non-directory, or zero bytes.
    Absent,
    /// Bytes present but they did not unwrap (other user/machine, corrupt,
    /// unknown scheme, future version). A write here would destroy them.
    Unreadable,
    /// Bytes could not be fetched (lock, permission, directory in place).
    Error,
}

impl Status {
    /// Python string value (`"ok"`, `"absent"`, `"unreadable"`, `"error"`).
    pub fn as_str(self) -> &'static str {
        match self {
            Status::Ok => "ok",
            Status::Absent => "absent",
            Status::Unreadable => "unreadable",
            Status::Error => "error",
        }
    }
}

impl fmt::Display for Status {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}

/// aisecrets.py:152-162 — raised instead of overwriting a vault that could not be read.
/// Message carries status + path only (aisecrets.py:473-479).
#[derive(Debug, thiserror::Error)]
#[error("refusing to overwrite a vault whose current contents could not be read (status={status}): {}", path.display())]
pub struct VaultUnreadableError {
    pub status: Status,
    pub path: PathBuf,
}

/// aisecrets.py:165-170 — freshly wrapped blob did not decrypt back to its input.
#[derive(Debug, thiserror::Error)]
#[error("refusing to write a blob that does not decrypt back to its input: {}", path.display())]
pub struct VaultVerificationError {
    pub path: PathBuf,
}

/// Every way [`Secrets::write_secret`] can fail. The two refusals are distinct
/// from I/O so a caller can never mistake them for a transient failure
/// (aisecrets.py:451-453; aiaccounts `VAULT_REFUSALS`).
#[derive(Debug, thiserror::Error)]
pub enum WriteError {
    #[error(transparent)]
    Unreadable(#[from] VaultUnreadableError),
    #[error(transparent)]
    Verification(#[from] VaultVerificationError),
    #[error(transparent)]
    Io(#[from] io::Error),
}

impl WriteError {
    /// True for the two deliberate refusals (aiaccounts.py `VAULT_REFUSALS`).
    pub fn is_refusal(&self) -> bool {
        !matches!(self, WriteError::Io(_))
    }
}

/// Result of [`Secrets::read_secret_ex`]. `data` is `Some` only for [`Status::Ok`].
/// `Debug` never prints the bytes.
#[derive(Clone, PartialEq, Eq)]
pub struct ReadOutcome {
    pub data: Option<Vec<u8>>,
    pub status: Status,
}

impl fmt::Debug for ReadOutcome {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("ReadOutcome")
            .field(
                "data",
                &self
                    .data
                    .as_ref()
                    .map(|d| format!("<{} bytes redacted>", d.len())),
            )
            .field("status", &self.status)
            .finish()
    }
}

/// aisecrets.py:592-607 — diagnostic dict, no secret material.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Describe {
    pub backend: &'static str,
    pub encrypted: bool,
    pub format_version: u8,
    pub note: &'static str,
}

// ---------------------------------------------------------------- pure envelope

/// Parsed header (aisecrets.py:333-352).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Header<'a> {
    /// No `NWSEC` header (or shorter than 7 bytes): legacy document.
    Legacy,
    /// Version byte != 1: blob from a future build — refuse (Python `(-1, b"")`).
    FutureVersion,
    /// Known version; scheme byte + payload.
    Scheme(u8, &'a [u8]),
}

/// aisecrets.py:333-352
pub fn parse_header(blob: &[u8]) -> Header<'_> {
    if blob.len() < HEADER_LEN || !blob.starts_with(MAGIC) {
        return Header::Legacy;
    }
    if blob[MAGIC.len()] != FORMAT_VERSION {
        return Header::FutureVersion;
    }
    Header::Scheme(blob[MAGIC.len() + 1], &blob[HEADER_LEN..])
}

/// aisecrets.py:355-356
pub fn wrap(scheme: u8, payload: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(HEADER_LEN + payload.len());
    out.extend_from_slice(MAGIC);
    out.push(FORMAT_VERSION);
    out.push(scheme);
    out.extend_from_slice(payload);
    out
}

/// aisecrets.py:403-412 — true only for a genuinely DPAPI-sealed blob.
pub fn is_protected(blob: &[u8]) -> bool {
    matches!(
        parse_header(blob),
        Header::Scheme(SCHEME_DPAPI_USER | SCHEME_AEAD, _)
    )
}

/// aisecrets.py:415-430
pub fn blob_kind(blob: &[u8]) -> &'static str {
    match parse_header(blob) {
        Header::Legacy => KIND_LEGACY,
        Header::Scheme(SCHEME_DPAPI_USER, _) => BACKEND_DPAPI,
        Header::Scheme(SCHEME_AEAD, _) => BACKEND_AEAD,
        Header::Scheme(SCHEME_PLAINTEXT, _) => BACKEND_PLAINTEXT,
        _ => KIND_UNKNOWN,
    }
}

/// aisecrets.py:210 — `strip().lower() in ("1","true","yes","on")`.
pub fn is_truthy(v: &str) -> bool {
    matches!(
        v.trim().to_ascii_lowercase().as_str(),
        "1" | "true" | "yes" | "on"
    )
}

// ---------------------------------------------------------------- backend

/// The envelope with its backend resolved once (aisecrets.py:228 resolves `_DPAPI`
/// at import so a running widget cannot be flipped underneath itself).
#[derive(Clone, Copy, PartialEq, Eq)]
enum AeadMode {
    Off,
    /// Resolve the process-wide key on first use (linux/macOS default).
    Lazy,
    Key(&'static VaultKey),
}

pub struct Secrets {
    dpapi: bool,
    aead: AeadMode,
}

impl Clone for Secrets {
    fn clone(&self) -> Self {
        *self
    }
}
impl Copy for Secrets {}
impl PartialEq for Secrets {
    fn eq(&self, o: &Self) -> bool {
        self.dpapi == o.dpapi && self.aead == o.aead
    }
}
impl Eq for Secrets {}

/// Never prints key material.
impl fmt::Debug for Secrets {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Secrets")
            .field("dpapi", &self.dpapi)
            .field("aead", &!matches!(self.aead, AeadMode::Off))
            .finish()
    }
}

impl Secrets {
    /// Linux/macOS sealer with an explicit key. The key is leaked on purpose: one per process,
    /// keeps `Secrets` `Copy`.
    pub fn with_key(key: VaultKey) -> Self {
        Self {
            dpapi: false,
            aead: AeadMode::Key(Box::leak(Box::new(key))),
        }
    }

    fn key(&self) -> Option<&'static VaultKey> {
        match self.aead {
            AeadMode::Off => None,
            AeadMode::Lazy => aead::default_key(),
            AeadMode::Key(k) => Some(k),
        }
    }

    /// `force_plaintext = true` is the `NET_WATCH_SECRETS_PLAINTEXT` switch.
    /// Non-Windows always uses the plaintext scheme (aisecrets.py:208-209).
    pub fn new(force_plaintext: bool) -> Self {
        Self {
            dpapi: cfg!(windows) && !force_plaintext,
            aead: if cfg!(any(target_os = "linux", target_os = "macos")) && !force_plaintext {
                AeadMode::Lazy
            } else {
                AeadMode::Off
            },
        }
    }

    /// aisecrets.py:200-225 — reads `DISABLE_ENV` from the PROCESS env view of
    /// `cfg` only (never the `.env` file, F8 §1).
    pub fn from_config(cfg: &Config) -> Self {
        Self::new(cfg.env_only(DISABLE_ENV).is_some_and(|v| is_truthy(&v)))
    }

    /// Process-wide instance from `nw_core::config()`, resolved once.
    pub fn global() -> &'static Secrets {
        static S: OnceLock<Secrets> = OnceLock::new();
        S.get_or_init(|| Secrets::from_config(nw_core::config()))
    }

    /// aisecrets.py:258-271 — live probe: seals the constant `b"probe"`.
    pub fn available(&self) -> bool {
        self.dpapi_protect(b"probe").is_some() || self.key().is_some()
    }

    /// aisecrets.py:274-282
    pub fn backend_name(&self) -> &'static str {
        if self.dpapi_protect(b"probe").is_some() {
            BACKEND_DPAPI
        } else if let Some(k) = self.key() {
            k.backend()
        } else {
            BACKEND_PLAINTEXT
        }
    }

    fn dpapi_protect(&self, data: &[u8]) -> Option<Vec<u8>> {
        if !self.dpapi {
            return None;
        }
        dpapi::protect(data)
    }

    fn dpapi_unprotect(&self, payload: &[u8]) -> Option<Vec<u8>> {
        if !self.dpapi {
            return None;
        }
        dpapi::unprotect(payload)
    }

    /// aisecrets.py:359-374 — always a headered blob; scheme 1 when DPAPI works,
    /// else scheme 2 carrying the raw bytes.
    pub fn protect(&self, data: &[u8]) -> Vec<u8> {
        match self.dpapi_protect(data) {
            Some(sealed) => wrap(SCHEME_DPAPI_USER, &sealed),
            None => match self.key().and_then(|k| k.seal(data)) {
                Some(sealed) => wrap(SCHEME_AEAD, &sealed),
                None => wrap(SCHEME_PLAINTEXT, data),
            },
        }
    }

    /// aisecrets.py:377-400 — legacy returned unchanged; scheme 2 → payload;
    /// scheme 1 → DPAPI; unknown scheme / future version / DPAPI failure → `None`.
    pub fn unprotect(&self, blob: &[u8]) -> Option<Vec<u8>> {
        match parse_header(blob) {
            Header::Legacy => Some(blob.to_vec()),
            Header::Scheme(SCHEME_PLAINTEXT, p) => Some(p.to_vec()),
            Header::Scheme(SCHEME_DPAPI_USER, p) => self.dpapi_unprotect(p),
            Header::Scheme(SCHEME_AEAD, p) => self.key()?.open(p),
            _ => None,
        }
    }

    /// aisecrets.py:524-557 — never fails. Zero-length file is ABSENT; a blob that
    /// unwraps to zero bytes is OK.
    pub fn read_secret_ex(&self, path: &Path) -> ReadOutcome {
        let blob = match fs::read(path) {
            Ok(b) => b,
            Err(e)
                if matches!(
                    e.kind(),
                    io::ErrorKind::NotFound | io::ErrorKind::NotADirectory
                ) =>
            {
                return ReadOutcome {
                    data: None,
                    status: Status::Absent,
                };
            }
            Err(_) => {
                return ReadOutcome {
                    data: None,
                    status: Status::Error,
                };
            }
        };
        if blob.is_empty() {
            return ReadOutcome {
                data: None,
                status: Status::Absent,
            };
        }
        match self.unprotect(&blob) {
            Some(d) => ReadOutcome {
                data: Some(d),
                status: Status::Ok,
            },
            None => ReadOutcome {
                data: None,
                status: Status::Unreadable,
            },
        }
    }

    /// aisecrets.py:560-571 — lossy view: data or `None`.
    pub fn read_secret(&self, path: &Path) -> Option<Vec<u8>> {
        self.read_secret_ex(path).data
    }

    /// aisecrets.py:574-589 — byte-exact; an unreadable file is `false`.
    pub fn readback_ok(&self, path: &Path, expected: &[u8]) -> bool {
        let r = self.read_secret_ex(path);
        r.status == Status::Ok && r.data.as_deref() == Some(expected)
    }

    /// aisecrets.py:433-521. Both refusals happen before anything is created on
    /// disk. Then: mkdir parent, `<path>.tmp` (0600 from the first byte on unix),
    /// write, flush, fsync, atomic replace; temp removed on any failure; no `.bak`.
    pub fn write_secret(
        &self,
        path: &Path,
        data: &[u8],
        allow_unreadable_overwrite: bool,
    ) -> Result<PathBuf, WriteError> {
        let status = self.read_secret_ex(path).status;
        if matches!(status, Status::Unreadable | Status::Error) && !allow_unreadable_overwrite {
            return Err(VaultUnreadableError {
                status,
                path: path.to_path_buf(),
            }
            .into());
        }
        let blob = self.protect(data);
        if self.unprotect(&blob).as_deref() != Some(data) {
            return Err(VaultVerificationError {
                path: path.to_path_buf(),
            }
            .into());
        }
        write_atomic_0600(path, &blob)?;
        Ok(path.to_path_buf())
    }

    /// aisecrets.py:592-607
    pub fn describe(&self) -> Describe {
        let backend = self.backend_name();
        let (encrypted, note) = match backend {
            BACKEND_DPAPI => (true, NOTE_DPAPI),
            BACKEND_AEAD_KEYSTORE => (true, NOTE_AEAD_KEYSTORE),
            BACKEND_AEAD_KEYFILE => (true, NOTE_AEAD_KEYFILE),
            _ => (false, NOTE_PLAINTEXT),
        };
        Describe {
            backend,
            encrypted,
            format_version: FORMAT_VERSION,
            note,
        }
    }
}

/// aisecrets.py:485-520
fn write_atomic_0600(path: &Path, blob: &[u8]) -> io::Result<()> {
    if let Some(dir) = path.parent().filter(|d| !d.as_os_str().is_empty()) {
        fs::create_dir_all(dir)?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(".tmp");
    let tmp = PathBuf::from(tmp);
    let res = (|| {
        let mut opts = fs::OpenOptions::new();
        opts.write(true).create(true).truncate(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            opts.mode(0o600);
        }
        let mut f = opts.open(&tmp)?;
        f.write_all(blob)?;
        f.flush()?;
        f.sync_all()?;
        drop(f);
        // std::fs::rename = MoveFileExW(MOVEFILE_REPLACE_EXISTING) on Windows: atomic replace.
        fs::rename(&tmp, path)
    })();
    if res.is_err() {
        let _ = fs::remove_file(&tmp);
        return res;
    }
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        // Best effort, like aisecrets.py:513-520.
        let _ = fs::set_permissions(path, fs::Permissions::from_mode(0o600));
    }
    Ok(())
}

// ---------------------------------------------------------------- DPAPI binding

/// aisecrets.py:191-330 — crypt32 `CryptProtectData` / `CryptUnprotectData`, user
/// scope, fixed entropy, `CRYPTPROTECT_UI_FORBIDDEN`, no description, output
/// always released with `LocalFree`.
#[cfg(windows)]
mod dpapi {
    use super::{CRYPTPROTECT_UI_FORBIDDEN, ENTROPY};
    use windows::Win32::Foundation::{HLOCAL, LocalFree};
    use windows::Win32::Security::Cryptography::{
        CRYPT_INTEGER_BLOB, CryptProtectData, CryptUnprotectData,
    };
    use windows::core::PCWSTR;

    // Our constant must equal the SDK's (and therefore never include LOCAL_MACHINE).
    const _: () = assert!(
        CRYPTPROTECT_UI_FORBIDDEN
            == windows::Win32::Security::Cryptography::CRYPTPROTECT_UI_FORBIDDEN
    );

    /// aisecrets.py:231-234 — input blob borrowing `d` (DPAPI only reads it).
    fn in_blob(d: &[u8]) -> Option<CRYPT_INTEGER_BLOB> {
        Some(CRYPT_INTEGER_BLOB {
            cbData: u32::try_from(d.len()).ok()?,
            pbData: d.as_ptr().cast_mut(),
        })
    }

    /// aisecrets.py:237-255 — copy the LocalAlloc'd output, wipe it if asked
    /// (plaintext), then always LocalFree.
    fn take_out(out: &mut CRYPT_INTEGER_BLOB, wipe: bool) -> Vec<u8> {
        if out.pbData.is_null() {
            return Vec::new();
        }
        let len = out.cbData as usize;
        // SAFETY: on return DPAPI hands us ownership of `cbData` bytes at `pbData`
        // (LocalAlloc'd, non-null checked above); we read them once, optionally
        // zero them, then free exactly once and null the pointer.
        let v = unsafe {
            let v = std::slice::from_raw_parts(out.pbData, len).to_vec();
            if wipe {
                std::ptr::write_bytes(out.pbData, 0, len);
            }
            let _ = LocalFree(Some(HLOCAL(out.pbData.cast())));
            v
        };
        out.pbData = std::ptr::null_mut();
        out.cbData = 0;
        v
    }

    /// aisecrets.py:285-302
    pub fn protect(data: &[u8]) -> Option<Vec<u8>> {
        let inp = in_blob(data)?;
        let ent = in_blob(ENTROPY)?;
        let mut out = CRYPT_INTEGER_BLOB::default();
        // SAFETY: `inp`/`ent` point into slices alive for the whole call; `out` is a
        // valid zeroed blob DPAPI fills; flags are UI_FORBIDDEN only (user scope).
        let r = unsafe {
            CryptProtectData(
                &inp,
                PCWSTR::null(),
                Some(&ent),
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        };
        let bytes = take_out(&mut out, false);
        r.ok().map(|_| bytes)
    }

    /// aisecrets.py:305-330 — `None` for another user's/machine's blob, truncated
    /// or tampered payload. No error text derived from the payload.
    pub fn unprotect(payload: &[u8]) -> Option<Vec<u8>> {
        let inp = in_blob(payload)?;
        let ent = in_blob(ENTROPY)?;
        let mut out = CRYPT_INTEGER_BLOB::default();
        // SAFETY: as in `protect`; description out-pointer is not requested.
        let r = unsafe {
            CryptUnprotectData(
                &inp,
                None,
                Some(&ent),
                None,
                None,
                CRYPTPROTECT_UI_FORBIDDEN,
                &mut out,
            )
        };
        let bytes = take_out(&mut out, true);
        r.ok().map(|_| bytes)
    }
}

/// Non-Windows: DPAPI does not exist; everything uses scheme 2 (aisecrets.py:208-209).
#[cfg(not(windows))]
mod dpapi {
    pub fn protect(_data: &[u8]) -> Option<Vec<u8>> {
        None
    }
    pub fn unprotect(_payload: &[u8]) -> Option<Vec<u8>> {
        None
    }
}

#[cfg(test)]
mod tests;
