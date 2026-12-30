//! dns.json: everything that survives a restart.

use std::collections::BTreeMap;
use std::io::ErrorKind;
use std::net::IpAddr;
use std::path::{Path, PathBuf};

use nw_dnsctl::Snapshot;
use serde::{Deserialize, Serialize};

#[derive(Clone, Serialize, Deserialize)]
pub struct Custom {
    pub id: String,
    pub name: String,
    pub servers: Vec<IpAddr>,
}

#[derive(Clone, Serialize, Deserialize)]
pub struct Rule {
    pub domain: String,
    pub id: String,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
pub struct Data {
    pub custom: Vec<Custom>,
    pub next_id: u32,
    pub previous: Option<Snapshot>,
    /// DNS as it was before a change that has not finished.
    pub pending: Option<Snapshot>,
    pub rules: Vec<Rule>,
    /// Network key to resolver id.
    pub profiles: BTreeMap<String, String>,
    pub encrypt: bool,
    /// The user's own DoH entries that we changed.
    pub doh_undo: crate::doh::Undo,
}

pub struct Store {
    path: PathBuf,
    /// The file exists but could not be read or set aside: never overwrite it.
    locked: bool,
    pub data: Data,
}

impl Store {
    /// Returns a warning when the saved file could not be used.
    pub fn load(path: PathBuf) -> (Self, Option<&'static str>) {
        let mut store = Store {
            path,
            locked: false,
            data: Data::default(),
        };
        let warning = match std::fs::read(&store.path) {
            Err(e) if e.kind() == ErrorKind::NotFound => None,
            Err(_) => {
                store.locked = true;
                Some("Saved DNS settings could not be read")
            }
            Ok(bytes) => match serde_json::from_slice(&bytes) {
                Ok(data) => {
                    store.data = data;
                    None
                }
                Err(_) => {
                    store.locked = set_aside(&store.path).is_err();
                    Some("Saved DNS settings were damaged and have been set aside")
                }
            },
        };
        (store, warning)
    }

    pub fn save(&self) -> Result<(), String> {
        if self.locked {
            return Err("Could not save DNS settings".into());
        }
        let bytes = serde_json::to_vec_pretty(&self.data).map_err(|e| e.to_string())?;
        nw_core::atomic_write_private(&self.path, &bytes)
            .map_err(|e| format!("Could not save DNS settings: {e}"))
    }
}

fn set_aside(path: &Path) -> std::io::Result<()> {
    let aside = path.with_extension(format!("json.corrupt-{}", nw_core::now_epoch()));
    std::fs::rename(path, aside)
}
