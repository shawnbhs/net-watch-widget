//! Port of the aisecrets.py `__main__` self-test [1]-[7] (aisecrets.py:610-824)
//! plus edge cases. Temp dirs only; DPAPI round trips run for real on Windows
//! (local API, no network).

use super::*;
use std::collections::HashMap;

const SECRET: &[u8] = br#"{"version": 1, "accounts": [{"id": "a1", "refresh": "TOKEN-SENTINEL"}]}"#;
const LEGACY: &[u8] = br#"{"version": 1, "accounts": []}"#;

fn sys() -> Secrets {
    Secrets::new(false)
}
fn fallback() -> Secrets {
    Secrets::new(true)
}
fn contains(hay: &[u8], needle: &[u8]) -> bool {
    hay.windows(needle.len()).any(|w| w == needle)
}
fn listing(d: &Path) -> Vec<String> {
    let mut v: Vec<String> = fs::read_dir(d)
        .unwrap()
        .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    v.sort();
    v
}

#[test]
fn constants_are_frozen() {
    assert_eq!(MAGIC, b"NWSEC");
    assert_eq!(HEADER_LEN, 7);
    assert_eq!(FORMAT_VERSION, 1);
    assert_eq!((SCHEME_DPAPI_USER, SCHEME_PLAINTEXT), (1, 2));
    assert_eq!(ENTROPY, b"net-watch-widget/ai-credential-vault/v1");
    assert_eq!(CRYPTPROTECT_UI_FORBIDDEN, 0x01);
    assert_eq!(
        CRYPTPROTECT_UI_FORBIDDEN & 0x04,
        0,
        "LOCAL_MACHINE must never be set"
    );
    assert_eq!(DISABLE_ENV, "NET_WATCH_SECRETS_PLAINTEXT");
    let s = [
        Status::Ok,
        Status::Absent,
        Status::Unreadable,
        Status::Error,
    ]
    .map(Status::as_str);
    assert_eq!(s, ["ok", "absent", "unreadable", "error"]);
}

/// [1] round trip + header
#[test]
fn t1_round_trip() {
    for s in [sys(), fallback()] {
        let blob = s.protect(SECRET);
        assert_eq!(s.unprotect(&blob).as_deref(), Some(SECRET));
        assert!(blob.starts_with(MAGIC));
        assert_eq!(blob[MAGIC.len()], FORMAT_VERSION);
        assert!([BACKEND_DPAPI, BACKEND_AEAD, BACKEND_PLAINTEXT].contains(&blob_kind(&blob)));
    }
    // empty input round trips too
    let b = sys().protect(b"");
    assert_eq!(sys().unprotect(&b).as_deref(), Some(&b""[..]));
}

/// [2] ciphertext does not contain the plaintext (real DPAPI on Windows)
#[test]
fn t2_ciphertext_hides_plaintext() {
    let s = sys();
    if cfg!(windows) {
        assert!(s.available(), "DPAPI must be usable on a Windows test host");
        let blob = s.protect(SECRET);
        assert!(!contains(&blob, b"TOKEN-SENTINEL"));
        assert!(is_protected(&blob));
        assert_eq!(blob[MAGIC.len() + 1], SCHEME_DPAPI_USER);
        assert!(blob.len() > SECRET.len());
    } else {
        // unix: AEAD scheme 3 (fake key under cfg(test), real keystore never touched)
        assert!(s.available());
        let blob = s.protect(SECRET);
        assert!(!contains(&blob, b"TOKEN-SENTINEL"));
        assert!(is_protected(&blob));
        assert_eq!(blob[MAGIC.len() + 1], SCHEME_AEAD);
        assert_eq!(blob_kind(&blob), BACKEND_AEAD);
        let mut bad = blob.clone();
        *bad.last_mut().unwrap() ^= 1;
        assert_eq!(s.unprotect(&bad), None);
    }
}

/// [3] legacy unwrapped JSON reads back unchanged
#[test]
fn t3_legacy_unchanged() {
    for s in [sys(), fallback()] {
        assert_eq!(s.unprotect(LEGACY).as_deref(), Some(LEGACY));
    }
    assert!(!is_protected(LEGACY));
    assert_eq!(blob_kind(LEGACY), KIND_LEGACY);
    // shorter than header but starts with magic = legacy (aisecrets.py:343)
    assert_eq!(parse_header(b"NWSEC\x01"), Header::Legacy);
    assert_eq!(
        sys().unprotect(b"NWSEC\x01").as_deref(),
        Some(&b"NWSEC\x01"[..])
    );
}

/// [4] corrupt / foreign blobs → None, never panic
#[test]
fn t4_corrupt_blobs_none() {
    let s = sys();
    let blob = s.protect(SECRET);
    let truncated = blob[..HEADER_LEN + 4].to_vec();
    let mut flipped = blob.clone();
    if flipped.len() > HEADER_LEN + 16 {
        let i = flipped.len() - 12;
        flipped[i] ^= 0xFF;
    }
    let unknown = wrap(99, b"xxxx");
    let mut future = MAGIC.to_vec();
    future.extend_from_slice(&[FORMAT_VERSION + 7, 1]);
    future.extend_from_slice(b"xxxx");

    assert_eq!(s.unprotect(&unknown), None, "unknown scheme byte");
    assert_eq!(s.unprotect(&future), None, "future format version");
    assert_eq!(parse_header(&future), Header::FutureVersion);
    assert_eq!(blob_kind(&unknown), KIND_UNKNOWN);
    assert_eq!(blob_kind(&future), KIND_UNKNOWN);
    if s.available() {
        assert_eq!(s.unprotect(&truncated), None, "truncated blob");
        assert_eq!(s.unprotect(&flipped), None, "bit-flipped blob at len-12");
    } else {
        // fallback host: plaintext payload is returned (aisecrets.py:676-679)
        assert!(s.unprotect(&truncated).is_some());
    }
    // A DPAPI-claimed blob on a fallback backend is unreadable, never garbage.
    assert_eq!(fallback().unprotect(&wrap(SCHEME_DPAPI_USER, b"x")), None);
}

/// [5] write_secret / read_secret leave no temp or backup; legacy upgraded in place
#[test]
fn t5_write_no_leftovers_and_legacy_upgrade() {
    let s = sys();
    let d = tempfile::tempdir().unwrap();
    let target = d.path().join("accounts.json");
    assert_eq!(s.write_secret(&target, SECRET, false).unwrap(), target);
    assert_eq!(listing(d.path()), ["accounts.json"]);
    assert_eq!(s.read_secret(&target).as_deref(), Some(SECRET));
    let on_disk = fs::read(&target).unwrap();
    assert!(on_disk.starts_with(MAGIC));
    if s.available() {
        assert!(!contains(&on_disk, b"TOKEN-SENTINEL"));
    }
    assert_eq!(s.read_secret(&d.path().join("nope.json")), None);

    let legacy_path = d.path().join("legacy.json");
    fs::write(&legacy_path, LEGACY).unwrap();
    assert_eq!(s.read_secret(&legacy_path).as_deref(), Some(LEGACY));
    s.write_secret(&legacy_path, LEGACY, false).unwrap();
    assert!(fs::read(&legacy_path).unwrap().starts_with(MAGIC));
    assert_eq!(s.read_secret(&legacy_path).as_deref(), Some(LEGACY));
    assert_eq!(listing(d.path()), ["accounts.json", "legacy.json"]);

    let bad = d.path().join("bad.bin");
    let mut b = wrap(SCHEME_DPAPI_USER, b"not a real dpapi blob");
    fs::write(&bad, &b).unwrap();
    assert_eq!(s.read_secret(&bad), None);
    b.clear();
}

/// [5b] parent directory is created
#[test]
fn t5_creates_parent_dir() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("a").join("b").join("v.json");
    sys().write_secret(&p, SECRET, false).unwrap();
    assert!(sys().readback_ok(&p, SECRET));
    assert_eq!(listing(&d.path().join("a").join("b")), ["v.json"]);
}

/// [6] forced fallback (Python ran a child process with the env set; here the
/// switch is an explicit constructor arg / fake Config, process env untouched)
#[test]
fn t6_forced_fallback_is_loud() {
    let cfg = Config::from_maps(
        HashMap::new(),
        HashMap::from([(DISABLE_ENV.to_string(), "1".to_string())]),
    );
    let s = Secrets::from_config(&cfg);
    assert_eq!(s, fallback());
    assert!(!s.available());
    assert_eq!(s.backend_name(), BACKEND_PLAINTEXT);
    let data = br#"{"accounts": ["FALLBACK-SENTINEL"]}"#;
    let blob = s.protect(data);
    assert_eq!(blob_kind(&blob), BACKEND_PLAINTEXT);
    assert!(!is_protected(&blob));
    assert_eq!(s.unprotect(&blob).as_deref(), Some(&data[..]));
    assert!(contains(&blob, b"FALLBACK-SENTINEL"));
    assert_eq!(
        blob,
        wrap(SCHEME_PLAINTEXT, data),
        "scheme 2 payload = raw bytes"
    );
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("accounts.json");
    s.write_secret(&p, data, false).unwrap();
    assert_eq!(listing(d.path()), ["accounts.json"]);
    assert_eq!(s.read_secret(&p).as_deref(), Some(&data[..]));
    assert_eq!(
        s.unprotect(br#"{"version": 1}"#).as_deref(),
        Some(&br#"{"version": 1}"#[..])
    );
    assert_eq!(s.unprotect(&wrap(99, b"zz")), None);
    let desc = s.describe();
    assert!(desc.note.contains("plaintext"));
    assert!(!desc.encrypted);
    assert_eq!(desc.backend, BACKEND_PLAINTEXT);
}

#[test]
fn t6_disable_env_truthiness() {
    for v in ["1", "true", "YES", " on ", "True"] {
        assert!(is_truthy(v), "{v}");
    }
    for v in ["", "0", "false", "no", "off", "2", "y"] {
        assert!(!is_truthy(v), "{v}");
    }
    let unset = Config::from_maps(HashMap::new(), HashMap::new());
    assert_eq!(Secrets::from_config(&unset), sys());
    // .env file value is ignored: process env only (F8 §1)
    let file_only = Config::from_maps(
        HashMap::from([(DISABLE_ENV.to_string(), "1".to_string())]),
        HashMap::new(),
    );
    assert_eq!(Secrets::from_config(&file_only), sys());
    let off = Config::from_maps(
        HashMap::new(),
        HashMap::from([(DISABLE_ENV.to_string(), "no".to_string())]),
    );
    assert_eq!(Secrets::from_config(&off), sys());
}

/// [7] empty is not unreadable; an unreadable vault is not overwritten
#[test]
fn t7_statuses_and_refusal() {
    let s = sys();
    let d = tempfile::tempdir().unwrap();
    let missing = d.path().join("nope.json");
    assert_eq!(
        s.read_secret_ex(&missing),
        ReadOutcome {
            data: None,
            status: Status::Absent
        }
    );

    let zero = d.path().join("zero.json");
    fs::write(&zero, b"").unwrap();
    assert_eq!(s.read_secret_ex(&zero).status, Status::Absent);

    let leg = d.path().join("legacy.json");
    fs::write(&leg, LEGACY).unwrap();
    assert_eq!(
        s.read_secret_ex(&leg),
        ReadOutcome {
            data: Some(LEGACY.to_vec()),
            status: Status::Ok
        }
    );

    let sealed = d.path().join("sealed.json");
    s.write_secret(&sealed, SECRET, false).unwrap();
    assert_eq!(
        s.read_secret_ex(&sealed),
        ReadOutcome {
            data: Some(SECRET.to_vec()),
            status: Status::Ok
        }
    );
    assert!(s.readback_ok(&sealed, SECRET));
    assert!(!s.readback_ok(&sealed, b"{}"));

    let bad = d.path().join("bad.json");
    let scheme = if s.available() { SCHEME_DPAPI_USER } else { 99 };
    fs::write(&bad, wrap(scheme, b"not a real blob")).unwrap();
    let before = fs::read(&bad).unwrap();
    assert_eq!(
        s.read_secret_ex(&bad),
        ReadOutcome {
            data: None,
            status: Status::Unreadable
        }
    );
    assert_eq!(s.read_secret(&bad), None);

    let err = s.write_secret(&bad, LEGACY, false).unwrap_err();
    assert!(matches!(err, WriteError::Unreadable(ref e) if e.status == Status::Unreadable));
    assert!(err.is_refusal());
    let msg = err.to_string();
    assert!(
        msg.contains("status=unreadable") && msg.contains("bad.json"),
        "{msg}"
    );
    assert_eq!(fs::read(&bad).unwrap(), before, "original bytes untouched");
    assert!(!listing(d.path()).iter().any(|n| n.ends_with(".tmp")));

    s.write_secret(&bad, SECRET, true).unwrap();
    assert_eq!(
        s.read_secret_ex(&bad),
        ReadOutcome {
            data: Some(SECRET.to_vec()),
            status: Status::Ok
        }
    );
}

/// Decrypt to zero bytes is OK, not ABSENT (aisecrets.py:535-537).
#[test]
fn t7_zero_byte_unwrap_is_ok() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("e.json");
    sys().write_secret(&p, b"", false).unwrap();
    assert_eq!(
        sys().read_secret_ex(&p),
        ReadOutcome {
            data: Some(Vec::new()),
            status: Status::Ok
        }
    );
}

/// A directory where the vault should be: ERROR on read, and the write refuses.
#[test]
fn t7_directory_in_place_is_error_and_refused() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("vault.json");
    fs::create_dir(&p).unwrap();
    assert_eq!(sys().read_secret_ex(&p).status, Status::Error);
    let err = sys().write_secret(&p, SECRET, false).unwrap_err();
    assert!(matches!(err, WriteError::Unreadable(ref e) if e.status == Status::Error));
    assert!(err.to_string().contains("status=error"));
    assert!(p.is_dir());
    // Override is honoured but the replace itself fails: I/O error, no tmp left.
    let err = sys().write_secret(&p, SECRET, true).unwrap_err();
    assert!(matches!(err, WriteError::Io(_)));
    assert!(!err.is_refusal());
    assert_eq!(listing(d.path()), ["vault.json"]);
}

/// Path through a regular file (ENOTDIR) is ABSENT, like Python NotADirectoryError.
#[test]
fn t7_not_a_directory_is_absent_or_error() {
    let d = tempfile::tempdir().unwrap();
    let f = d.path().join("file");
    fs::write(&f, b"x").unwrap();
    let st = sys().read_secret_ex(&f.join("vault.json")).status;
    // Windows reports ERROR_PATH_NOT_FOUND (NotFound) for this; unix ENOTDIR. Both are ABSENT.
    assert_eq!(st, Status::Absent);
}

#[test]
fn errors_and_debug_never_carry_secret_bytes() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("v.json");
    sys().write_secret(&p, SECRET, false).unwrap();
    let r = sys().read_secret_ex(&p);
    let dbg = format!("{r:?}");
    assert!(!dbg.contains("TOKEN-SENTINEL"), "{dbg}");
    assert!(dbg.contains("redacted"));
    let e = VaultVerificationError { path: p.clone() };
    assert_eq!(
        e.to_string(),
        format!(
            "refusing to write a blob that does not decrypt back to its input: {}",
            p.display()
        )
    );
}

#[test]
fn describe_matches_python() {
    let s = sys();
    let dsc = s.describe();
    assert_eq!(dsc.format_version, 1);
    assert_eq!(dsc.encrypted, s.available());
    if dsc.encrypted {
        assert_eq!(
            dsc.backend,
            if cfg!(windows) {
                BACKEND_DPAPI
            } else {
                BACKEND_AEAD_KEYSTORE
            }
        );
        assert!(dsc.note.ends_with("Code running as this user can."));
    }
    let j = serde_json::to_value(fallback().describe()).unwrap();
    assert_eq!(
        j,
        serde_json::json!({
            "backend": "plaintext-fallback",
            "encrypted": false,
            "format_version": 1,
            "note": "Encryption unavailable on this platform: credentials are stored in plaintext inside a marked envelope."
        })
    );
}

/// Manual cross-check with the Python vault: `NWSEC_XCHECK_IN=<file written by
/// aisecrets.write_secret>` and `NWSEC_XCHECK_EXPECT=<plain file>`; also writes
/// `NWSEC_XCHECK_OUT` for Python to read. Ignored by default (reads env).
#[test]
#[ignore]
fn xcheck_python_vault() {
    let s = sys();
    let inp = std::env::var("NWSEC_XCHECK_IN").unwrap();
    let exp = fs::read(std::env::var("NWSEC_XCHECK_EXPECT").unwrap()).unwrap();
    assert!(
        s.readback_ok(Path::new(&inp), &exp),
        "Rust could not read the Python blob"
    );
    let out = std::env::var("NWSEC_XCHECK_OUT").unwrap();
    s.write_secret(Path::new(&out), &exp, false).unwrap();
}

#[test]
fn private_write_is_owner_only_and_leaves_no_tmp() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("v.bin");
    write_atomic_private(&p, b"one").unwrap();
    write_atomic_private(&p, b"two").unwrap();
    assert_eq!(fs::read(&p).unwrap(), b"two");
    assert!(is_owner_only(&p).unwrap(), "owner-only mode/DACL read back");
    assert_eq!(listing(d.path()), vec!["v.bin".to_string()]);
}

#[test]
fn private_write_ignores_planted_fixed_tmp_name() {
    // B14 #2/#4: a pre-planted `<path>.tmp` (loose perms / symlink target) is never used.
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("v.bin");
    fs::write(d.path().join("v.bin.tmp"), b"planted").unwrap();
    write_atomic_private(&p, b"secret").unwrap();
    assert_eq!(fs::read(&p).unwrap(), b"secret");
    assert_eq!(fs::read(d.path().join("v.bin.tmp")).unwrap(), b"planted");
    assert!(is_owner_only(&p).unwrap());
}

#[test]
fn loose_file_is_detected_not_owner_only() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("loose.bin");
    fs::write(&p, b"x").unwrap(); // inherits parent ACL / umask: broader than one owner ACE
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        fs::set_permissions(&p, fs::Permissions::from_mode(0o644)).unwrap();
    }
    assert!(!is_owner_only(&p).unwrap());
}

#[cfg(unix)]
#[test]
fn private_write_unix_mode_is_0600() {
    use std::os::unix::fs::PermissionsExt;
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("m.bin");
    write_atomic_private(&p, b"x").unwrap();
    assert_eq!(
        fs::metadata(&p).unwrap().permissions().mode() & 0o777,
        0o600
    );
}

#[test]
fn write_secret_file_is_owner_only() {
    let d = tempfile::tempdir().unwrap();
    let p = d.path().join("acc.json");
    fallback().write_secret(&p, SECRET, false).unwrap();
    assert!(is_owner_only(&p).unwrap());
}
