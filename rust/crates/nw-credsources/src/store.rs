//! Read-only store access: SQLite ItemTable, JSON files (aicredsources.py:331-427).

use crate::common::*;
use rusqlite::{Connection, OpenFlags};
use serde_json::Value;
use std::collections::HashMap;
use std::path::Path;
use std::time::Duration;

/// aicredsources.py:333-356 — `file:` URI with `mode=ro`. Never `immutable=1`
/// (the editor may be writing; a torn read must not look valid).
pub fn ro_uri(path: &Path) -> String {
    let abs = std::path::absolute(path).unwrap_or_else(|_| path.to_path_buf());
    let mut s = abs.to_string_lossy().replace('\\', "/");
    // ponytail: minimal percent-encoding (%, ?, #, space) — enough for sqlite's URI parser; full RFC 3986 if a path ever breaks.
    s = s
        .replace('%', "%25")
        .replace('?', "%3F")
        .replace('#', "%23")
        .replace(' ', "%20");
    if let Some(unc) = s.strip_prefix("//") {
        format!("file://{unc}?mode=ro")
    } else if s.starts_with('/') {
        format!("file://{s}?mode=ro")
    } else {
        format!("file:///{s}?mode=ro")
    }
}

/// Open a vendor database strictly read-only: URI `mode=ro` + `PRAGMA query_only=1`,
/// 1 s busy timeout (aicredsources.py:373-378). Returns the error TYPE only.
pub(crate) fn open_ro(path: &Path) -> Result<Connection, String> {
    let flags = OpenFlags::SQLITE_OPEN_READ_ONLY
        | OpenFlags::SQLITE_OPEN_URI
        | OpenFlags::SQLITE_OPEN_NO_MUTEX;
    let con = Connection::open_with_flags(ro_uri(path), flags).map_err(err_kind)?;
    con.busy_timeout(Duration::from_secs(1)).map_err(err_kind)?;
    con.pragma_update(None, "query_only", 1).map_err(err_kind)?;
    Ok(con)
}

/// Type name only — SQLite messages can echo row content (a bearer token).
pub(crate) fn err_kind(e: rusqlite::Error) -> String {
    match e {
        rusqlite::Error::SqliteFailure(f, _) => format!("{:?}", f.code),
        rusqlite::Error::InvalidColumnType(..) => "InvalidColumnType".into(),
        rusqlite::Error::InvalidPath(_) => "InvalidPath".into(),
        _ => "OperationalError".into(),
    }
}

/// aicredsources.py:359-402 — named ItemTable keys of a VS Code state.vscdb.
/// `sqlite == false` models the Python "no sqlite3 module" degrade path.
pub(crate) fn itemtable(
    sqlite: bool,
    path: &Path,
    keys: &[&str],
) -> Result<HashMap<String, String>, String> {
    let ps = p2s(path);
    if !sqlite {
        return Err(format!(
            "{R_UNREADABLE}: this build has no sqlite3 module, so SQLite-backed vendors cannot be read ({ps})"
        ));
    }
    if !exists(path) {
        return Err(format!("{R_NOT_FOUND}: {ps}"));
    }
    let read = || -> Result<HashMap<String, String>, rusqlite::Error> {
        let con = open_ro(path).map_err(rusqlite::Error::InvalidParameterName)?;
        let ph = vec!["?"; keys.len()].join(",");
        let mut st = con.prepare(&format!(
            "SELECT key, value FROM ItemTable WHERE key IN ({ph})"
        ))?;
        let rows = st.query_map(rusqlite::params_from_iter(keys.iter()), |r| {
            let k: String = r.get(0)?;
            let v = match r.get_ref(1)? {
                rusqlite::types::ValueRef::Text(t) | rusqlite::types::ValueRef::Blob(t) => {
                    Some(String::from_utf8_lossy(t).into_owned())
                }
                rusqlite::types::ValueRef::Integer(i) => Some(i.to_string()),
                rusqlite::types::ValueRef::Real(f) => Some(f.to_string()),
                rusqlite::types::ValueRef::Null => None,
            };
            Ok((k, v))
        })?;
        let mut out = HashMap::new();
        for row in rows {
            let (k, v) = row?;
            if let Some(v) = v {
                out.insert(k, v);
            }
        }
        Ok(out)
    };
    read().map_err(|e| {
        let kind = match e {
            rusqlite::Error::InvalidParameterName(k) => k,
            other => err_kind(other),
        };
        format!("{R_UNREADABLE}: {ps} (sqlite {kind})")
    })
}

/// aicredsources.py:405-418 — missing vs unreadable vs bad JSON.
pub(crate) fn read_json_file(path: &Path) -> Result<Value, String> {
    let ps = p2s(path);
    if !exists(path) {
        return Err(format!("{R_NOT_FOUND}: {ps}"));
    }
    let raw = std::fs::read(path).map_err(|e| format!("{R_UNREADABLE}: {ps} ({:?})", e.kind()))?;
    let text = String::from_utf8(raw.clone()).map_err(|_| {
        format!(
            "{R_MALFORMED}: {ps} is not valid JSON ({} bytes)",
            raw.len()
        )
    })?;
    serde_json::from_str(&text).map_err(|_| {
        format!(
            "{R_MALFORMED}: {ps} is not valid JSON ({} bytes)",
            text.len()
        )
    })
}

/// aicredsources.py:421-427
pub(crate) fn json_blob(text: &str, where_: &str, key: &str) -> Result<Value, String> {
    serde_json::from_str(text)
        .map_err(|_| format!("{R_MALFORMED}: key {key} in {where_} does not hold valid JSON"))
}
