//! nw-petmaker: custom pet builder + pack installer (W5-PETMAKER).
//!
//! * [`build_species`]: frames / GIF / sprite sheet -> species dir in the exact
//!   layout `nw_screen_pets::manifest` parses (`<variant>_<action>_8fps.gif`).
//! * [`install_pack`]: zip/folder (Net Watch species or Shimeji-ee pack) ->
//!   validated, capped, zip-slip-safe copy. Nothing is ever executed.
//! * [`list_installed`], [`remove_installed`] (moves to `.trash`), [`run_cli`].
//!
//! ponytail: file names always say `_8fps` because `manifest::parse_clip` only
//! strips `_8fps`; the chosen fps lives in the GIF frame delay. Upgrade path:
//! teach `parse_clip` any `_<N>fps`.

mod build;
mod cli;
mod pack;

pub use build::*;
pub use cli::run_cli;
pub use pack::*;

use std::path::PathBuf;

/// Everything that can go wrong.
#[derive(Debug, thiserror::Error)]
pub enum Error {
    #[error("io: {0}")]
    Io(#[from] std::io::Error),
    #[error("image: {0}")]
    Image(#[from] image::ImageError),
    #[error("gif: {0}")]
    Gif(String),
    #[error("zip: {0}")]
    Zip(#[from] zip::result::ZipError),
    #[error("invalid input: {0}")]
    Invalid(String),
    #[error("unsafe path in pack: {0}")]
    UnsafePath(String),
    #[error("limit exceeded: {0}")]
    Limit(String),
    #[error("not a recognised pack: {0}")]
    NotAPack(String),
    #[error("already installed: {0}")]
    Exists(String),
    #[error("not installed: {0}")]
    NotFound(String),
}

pub type Result<T> = std::result::Result<T, Error>;

/// `<app_data_dir>/pets`.
pub fn pets_dir(cfg: &nw_core::Config) -> PathBuf {
    nw_core::app_data_dir(cfg).join("pets")
}

/// `<app_data_dir>/shimeji`.
pub fn shimeji_dir(cfg: &nw_core::Config) -> PathBuf {
    nw_core::app_data_dir(cfg).join("shimeji")
}

/// Lowercase `[a-z0-9_-]`, others -> `-`, trimmed, <= 48 chars; error if empty.
pub fn sanitize_name(s: &str) -> Result<String> {
    let mut out = String::new();
    for c in s.trim().chars() {
        let c = c.to_ascii_lowercase();
        out.push(if c.is_ascii_alphanumeric() || c == '_' || c == '-' {
            c
        } else {
            '-'
        });
    }
    let out: String = out.trim_matches(['-', '_']).chars().take(48).collect();
    if out.is_empty() {
        return Err(Error::Invalid(format!(
            "name {s:?} has no usable characters"
        )));
    }
    Ok(out)
}
