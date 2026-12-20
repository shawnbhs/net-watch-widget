//! Pack installer: zip or folder -> user pets / shimeji dir.

use crate::{Error, Result, pets_dir, sanitize_name, shimeji_dir};
use nw_pets_engine::manifest::parse_clip;
use std::fs;
use std::io::{Cursor, Read, Write};
use std::path::{Component, Path, PathBuf};

/// Install caps.
#[derive(Clone, Debug)]
pub struct Limits {
    pub max_bytes: u64,
    pub max_files: usize,
    pub max_image_dim: u32,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_bytes: 200 * 1024 * 1024,
            max_files: 5000,
            max_image_dim: 4096,
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Kind {
    /// Net Watch species dir -> `pets/NAME`.
    Pet,
    /// Shimeji-ee pack (`conf/actions.xml`) -> `shimeji/NAME`.
    Shimeji,
}

#[derive(Clone, Debug)]
pub struct Installed {
    pub kind: Kind,
    pub name: String,
    pub path: PathBuf,
}

/// Result of an install.
#[derive(Clone, Debug)]
pub struct InstallReport {
    pub installed: Installed,
    pub files: usize,
    pub bytes: u64,
    /// Files with non-allowlisted extensions that were dropped (never executed).
    pub skipped: usize,
}

const ALLOWED: [&str; 8] = ["png", "gif", "xml", "txt", "json", "md", "jpg", "license"];

/// Windows reserved device names (B15 #3): stem before the first `.`, any case.
fn is_reserved(part: &str) -> bool {
    let stem = part
        .split('.')
        .next()
        .unwrap_or("")
        .trim_end()
        .to_ascii_uppercase();
    matches!(
        stem.as_str(),
        "CON" | "PRN" | "AUX" | "NUL" | "CONIN$" | "CONOUT$"
    ) || (stem.len() == 4
        && (stem.starts_with("COM") || stem.starts_with("LPT"))
        && matches!(stem.as_bytes()[3], b'1'..=b'9'))
}

/// Validate a pack-relative path; returns the normalised relative path.
pub fn safe_rel(raw: &str) -> Result<PathBuf> {
    let bad = || Error::UnsafePath(raw.to_string());
    if raw.is_empty() || raw.contains('\0') || raw.starts_with(['/', '\\']) {
        return Err(bad());
    }
    let mut out = PathBuf::new();
    for part in raw.split(['/', '\\']) {
        if part.is_empty() || part == "." {
            continue;
        }
        if part == ".." || part.contains(':') || part.ends_with(['.', ' ']) {
            return Err(bad());
        }
        if is_reserved(part) {
            return Err(bad());
        }
        out.push(part);
    }
    if out.as_os_str().is_empty() || out.components().any(|c| !matches!(c, Component::Normal(_))) {
        return Err(bad());
    }
    Ok(out)
}

struct Stager<'a> {
    root: PathBuf,
    lim: &'a Limits,
    files: usize,
    bytes: u64,
    skipped: usize,
    seen: std::collections::HashSet<String>,
}

impl Stager<'_> {
    fn add(&mut self, rel: &Path, r: &mut dyn Read) -> Result<()> {
        let ext = rel
            .extension()
            .and_then(|e| e.to_str())
            .unwrap_or("")
            .to_ascii_lowercase();
        let lic = rel
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|n| n.to_ascii_lowercase().starts_with("license"));
        if !ALLOWED.contains(&ext.as_str()) && !lic {
            self.skipped += 1;
            return Ok(());
        }
        // B15 #4: NTFS/APFS are case-insensitive; `A.xml` + `a.xml` would overwrite.
        if !self.seen.insert(rel.to_string_lossy().to_lowercase()) {
            return Err(Error::UnsafePath(format!(
                "{} (case-insensitive duplicate)",
                rel.display()
            )));
        }
        self.files += 1;
        if self.files > self.lim.max_files {
            return Err(Error::Limit(format!(
                "more than {} files",
                self.lim.max_files
            )));
        }
        let dest = self.root.join(rel);
        if let Some(p) = dest.parent() {
            fs::create_dir_all(p)?;
        }
        let mut f = fs::File::create(&dest)?;
        let room = self.lim.max_bytes.saturating_sub(self.bytes);
        let n = std::io::copy(&mut r.take(room + 1), &mut f)?;
        f.flush()?;
        self.bytes += n;
        if self.bytes > self.lim.max_bytes {
            return Err(Error::Limit(format!(
                "unpacked size over {} bytes",
                self.lim.max_bytes
            )));
        }
        if matches!(ext.as_str(), "png" | "gif") {
            let (w, h) = image::ImageReader::open(&dest)?
                .with_guessed_format()?
                .into_dimensions()?;
            if w > self.lim.max_image_dim || h > self.lim.max_image_dim {
                return Err(Error::Limit(format!("image {rel:?} is {w}x{h}")));
            }
            // B15 #7: header can lie; decode the body with limits and compare.
            let mut l = image::Limits::default();
            l.max_image_width = Some(self.lim.max_image_dim);
            l.max_image_height = Some(self.lim.max_image_dim);
            l.max_alloc = Some(256 * 1024 * 1024);
            let mut rd = image::ImageReader::open(&dest)?.with_guessed_format()?;
            rd.limits(l);
            let img = rd.decode()?;
            if (img.width(), img.height()) != (w, h) {
                return Err(Error::Limit(format!(
                    "image {rel:?} header {w}x{h} != body {}x{}",
                    img.width(),
                    img.height()
                )));
            }
        }
        Ok(())
    }
}

fn entry_name<R: Read>(e: &zip::read::ZipFile<'_, R>) -> Result<String> {
    e.name()
        .map(|n| n.into_owned())
        .map_err(|_| Error::UnsafePath("undecodable entry name".into()))
}

fn stage_zip(bytes: Vec<u8>, st: &mut Stager) -> Result<()> {
    let mut z = zip::ZipArchive::new(Cursor::new(bytes))?;
    if z.len() > st.lim.max_files * 2 {
        return Err(Error::Limit(format!("zip has {} entries", z.len())));
    }
    let mut declared = 0u64;
    for i in 0..z.len() {
        let e = z.by_index_raw(i)?;
        declared = declared.saturating_add(e.size());
        if let Some(m) = e.unix_mode()
            && m & 0o170000 == 0o120000
        {
            return Err(Error::UnsafePath(format!("{} (symlink)", entry_name(&e)?)));
        }
        safe_rel(&entry_name(&e)?)?;
    }
    if declared > st.lim.max_bytes {
        return Err(Error::Limit(format!("zip declares {declared} bytes")));
    }
    for i in 0..z.len() {
        let mut e = z.by_index(i)?;
        if e.is_dir() {
            continue;
        }
        let rel = safe_rel(&entry_name(&e)?)?;
        st.add(&rel, &mut e)?;
    }
    Ok(())
}

fn stage_dir(src: &Path, rel: &Path, st: &mut Stager, depth: u32) -> Result<()> {
    if depth > 8 {
        return Err(Error::Limit("folder nesting deeper than 8".into()));
    }
    for e in fs::read_dir(src.join(rel))? {
        let e = e?;
        let r = rel.join(e.file_name());
        let ft = fs::symlink_metadata(e.path())?.file_type();
        if ft.is_symlink() {
            return Err(Error::UnsafePath(format!("{} (symlink)", r.display())));
        }
        if ft.is_dir() {
            stage_dir(src, &r, st, depth + 1)?;
        } else {
            safe_rel(&r.to_string_lossy())?;
            st.add(&r, &mut fs::File::open(e.path())?)?;
        }
    }
    Ok(())
}

fn classify(root: &Path) -> Option<Kind> {
    let conf = fs::read_dir(root.join("conf")).ok()?;
    if conf.flatten().any(|e| {
        e.file_name()
            .to_string_lossy()
            .eq_ignore_ascii_case("actions.xml")
    }) {
        return Some(Kind::Shimeji);
    }
    None
}

fn classify_pet(root: &Path) -> Option<Kind> {
    fs::read_dir(root)
        .ok()?
        .flatten()
        .any(|e| parse_clip(&e.file_name().to_string_lossy()).is_some())
        .then_some(Kind::Pet)
}

fn classify_any(root: &Path) -> Option<(PathBuf, Kind)> {
    let one = |p: &Path| classify(p).or_else(|| classify_pet(p));
    if let Some(k) = one(root) {
        return Some((root.to_path_buf(), k));
    }
    // single wrapper dir
    let ents: Vec<_> = fs::read_dir(root).ok()?.flatten().collect();
    if ents.len() == 1 && ents[0].path().is_dir() {
        return one(&ents[0].path()).map(|k| (ents[0].path(), k));
    }
    None
}

fn trash(parent: &Path, name: &str) -> Result<()> {
    let t = parent.join(".trash");
    fs::create_dir_all(&t)?;
    let stamp = nw_core::now_epoch() as u64;
    let mut dest = t.join(format!("{name}-{stamp}"));
    let mut n = 1;
    while dest.exists() {
        dest = t.join(format!("{name}-{stamp}-{n}"));
        n += 1;
    }
    fs::rename(parent.join(name), dest)?;
    Ok(())
}

fn staging_dir(parent: &Path) -> Result<PathBuf> {
    let base = nw_core::now_epoch() as u64;
    for i in 0..1000u32 {
        let p = parent.join(format!(".staging-{base}-{i}"));
        if fs::create_dir(&p).is_ok() {
            return Ok(p);
        }
    }
    Err(Error::Io(std::io::Error::other(
        "cannot create staging dir",
    )))
}

fn install_inner(
    cfg: &nw_core::Config,
    src: &Path,
    name: Option<&str>,
    replace: bool,
    lim: &Limits,
) -> Result<InstallReport> {
    let default_name = src.file_stem().and_then(|s| s.to_str()).unwrap_or("pack");
    let name = sanitize_name(name.unwrap_or(default_name))?;
    let (pets, shim) = (pets_dir(cfg), shimeji_dir(cfg));
    fs::create_dir_all(&pets)?;
    fs::create_dir_all(&shim)?;
    // staging lives next to the targets so the final rename stays on one volume
    let stage = staging_dir(&pets)?;
    let res = (|| {
        let mut st = Stager {
            root: stage.clone(),
            lim,
            files: 0,
            bytes: 0,
            skipped: 0,
            seen: Default::default(),
        };
        if src.is_dir() {
            stage_dir(src, Path::new(""), &mut st, 0)?;
        } else {
            let len = fs::metadata(src)?.len();
            if len > lim.max_bytes {
                return Err(Error::Limit(format!("archive is {len} bytes")));
            }
            stage_zip(fs::read(src)?, &mut st)?;
        }
        let (root, kind) = classify_any(&stage).ok_or_else(|| {
            Error::NotAPack("no conf/actions.xml and no <variant>_<action>_8fps.gif clips".into())
        })?;
        let parent = if kind == Kind::Pet { &pets } else { &shim };
        let dest = parent.join(&name);
        if dest.exists() {
            if !replace {
                return Err(Error::Exists(name.clone()));
            }
            trash(parent, &name)?;
        }
        fs::rename(&root, &dest)?;
        Ok(InstallReport {
            installed: Installed {
                kind,
                name: name.clone(),
                path: dest,
            },
            files: st.files,
            bytes: st.bytes,
            skipped: st.skipped,
        })
    })();
    let _ = fs::remove_dir_all(&stage);
    res
}

/// Install a `.zip` or folder. `name` overrides the derived name.
pub fn install_pack(
    cfg: &nw_core::Config,
    src: &Path,
    name: Option<&str>,
    replace: bool,
) -> Result<InstallReport> {
    install_inner(cfg, src, name, replace, &Limits::default())
}

/// Same with custom caps (tests, stricter callers).
pub fn install_pack_with(
    cfg: &nw_core::Config,
    src: &Path,
    name: Option<&str>,
    replace: bool,
    lim: &Limits,
) -> Result<InstallReport> {
    install_inner(cfg, src, name, replace, lim)
}

/// Installed pets + shimeji packs, sorted by (kind, name); dot-dirs hidden.
pub fn list_installed(cfg: &nw_core::Config) -> Vec<Installed> {
    let mut out = Vec::new();
    for (kind, dir) in [
        (Kind::Pet, pets_dir(cfg)),
        (Kind::Shimeji, shimeji_dir(cfg)),
    ] {
        let Ok(rd) = fs::read_dir(dir) else { continue };
        let mut v: Vec<_> = rd
            .flatten()
            .filter(|e| e.path().is_dir())
            .filter_map(|e| e.file_name().into_string().ok().map(|n| (n, e.path())))
            .filter(|(n, _)| !n.starts_with('.'))
            .collect();
        v.sort();
        out.extend(
            v.into_iter()
                .map(|(name, path)| Installed { kind, name, path }),
        );
    }
    out
}

/// Move an installed pack to `<dir>/.trash/NAME-<epoch>` (recoverable).
/// Returns the `.trash` dir.
pub fn remove_installed(cfg: &nw_core::Config, kind: Kind, name: &str) -> Result<PathBuf> {
    let n = sanitize_name(name)?;
    let parent = if kind == Kind::Pet {
        pets_dir(cfg)
    } else {
        shimeji_dir(cfg)
    };
    if !parent.join(&n).is_dir() {
        return Err(Error::NotFound(n));
    }
    trash(&parent, &n)?;
    Ok(parent.join(".trash"))
}
