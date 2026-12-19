//! Tiny CLI: `list | install | remove | build`.

use crate::*;
use std::path::{Path, PathBuf};

fn opt<'a>(a: &'a [String], k: &str) -> Option<&'a str> {
    a.iter()
        .position(|x| x == k)
        .and_then(|i| a.get(i + 1))
        .map(String::as_str)
}

fn num<T: std::str::FromStr>(a: &[String], k: &str) -> Result<Option<T>> {
    opt(a, k)
        .map(|v| {
            v.parse()
                .map_err(|_| Error::Invalid(format!("{k}: bad number {v:?}")))
        })
        .transpose()
}

fn read_pngs(dir: &Path) -> Result<Vec<Vec<u8>>> {
    let mut p: Vec<PathBuf> = std::fs::read_dir(dir)?
        .flatten()
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e.eq_ignore_ascii_case("png")))
        .collect();
    p.sort();
    p.iter().map(|p| Ok(std::fs::read(p)?)).collect()
}

fn need(s: &str) -> Error {
    Error::Invalid(s.into())
}

/// `["list"]`, `["install", PATH, "--name", N, "--replace"]`,
/// `["remove", "pets|shimeji", NAME]`, `["build", "--name", N, ("--gif", F |
/// "--sheet", F, "--rows", R, "--cols", C, ["--count", N] | "--frames-dir", D),
/// "--action", "idle=0-3" ..., "--fps", "--size", "--variant", "--display", "--author"]`.
/// Returns the text to print.
pub fn run_cli(cfg: &nw_core::Config, args: &[String]) -> Result<String> {
    let rest = args.get(1..).unwrap_or(&[]);
    match args.first().map(String::as_str) {
        Some("list") => Ok(list_installed(cfg)
            .iter()
            .map(|i| {
                format!(
                    "{}\t{}\t{}",
                    if i.kind == Kind::Pet {
                        "pet"
                    } else {
                        "shimeji"
                    },
                    i.name,
                    i.path.display()
                )
            })
            .collect::<Vec<_>>()
            .join("\n")),
        Some("install") => {
            let src = rest.first().ok_or_else(|| need("install PATH"))?;
            let r = install_pack(
                cfg,
                Path::new(src),
                opt(rest, "--name"),
                rest.iter().any(|x| x == "--replace"),
            )?;
            Ok(format!(
                "installed {} -> {} ({} files, {} bytes, {} skipped)",
                r.installed.name,
                r.installed.path.display(),
                r.files,
                r.bytes,
                r.skipped
            ))
        }
        Some("remove") => {
            let kind = match rest.first().map(String::as_str) {
                Some("pets") => Kind::Pet,
                Some("shimeji") => Kind::Shimeji,
                _ => return Err(need("remove pets|shimeji NAME")),
            };
            let n = rest
                .get(1)
                .ok_or_else(|| need("remove pets|shimeji NAME"))?;
            Ok(format!(
                "moved to {}",
                remove_installed(cfg, kind, n)?.display()
            ))
        }
        Some("build") => {
            let frames = if let Some(g) = opt(rest, "--gif") {
                frames_from_gif(&std::fs::read(g)?)?
            } else if let Some(s) = opt(rest, "--sheet") {
                let img = image::open(s)?.to_rgba8();
                let r = num(rest, "--rows")?.ok_or_else(|| need("--rows"))?;
                let c = num(rest, "--cols")?.ok_or_else(|| need("--cols"))?;
                frames_from_sheet(&img, r, c, num(rest, "--count")?)?
            } else if let Some(d) = opt(rest, "--frames-dir") {
                frames_from_pngs(&read_pngs(Path::new(d))?)?
            } else {
                return Err(need("need --gif, --sheet or --frames-dir"));
            };
            let mut actions = Vec::new();
            for (i, a) in rest.iter().enumerate() {
                if a == "--action" {
                    let v = rest.get(i + 1).map(String::as_str).unwrap_or("");
                    let bad = || Error::Invalid(format!("--action {v:?}: want ACTION=START-END"));
                    let (n, r) = v.split_once('=').ok_or_else(bad)?;
                    let (s, e) = r.split_once('-').unwrap_or((r, r));
                    actions.push(ActionMap {
                        action: n.into(),
                        start: s.parse().map_err(|_| bad())?,
                        end: e.parse().map_err(|_| bad())?,
                    });
                }
            }
            let name = opt(rest, "--name").ok_or_else(|| need("--name"))?;
            let spec = BuildSpec {
                name: name.into(),
                display_name: opt(rest, "--display").unwrap_or(name).into(),
                author: opt(rest, "--author").unwrap_or("").into(),
                variant: opt(rest, "--variant").unwrap_or("default").into(),
                fps: num(rest, "--fps")?.unwrap_or(8),
                size: num(rest, "--size")?.unwrap_or(96),
                actions,
            };
            Ok(format!(
                "built {}",
                build_species(&pets_dir(cfg), &frames, &spec)?.display()
            ))
        }
        _ => Err(need(
            "usage: list | install PATH | remove pets|shimeji NAME | build ...",
        )),
    }
}
