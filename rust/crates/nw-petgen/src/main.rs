//! `nw-petgen`: regenerates the original pet packs and `metrics.json`
//! (replaces `app/tools/make_{heroes,warriors,fairies}.py` and `gen-metrics.py`).

mod draw;
mod fairies;
mod gif;
mod heroes;
mod metrics;
mod pets;
mod warriors;

use anyhow::Result;
use clap::{Parser, ValueEnum};
use std::path::{Path, PathBuf};

#[derive(Clone, Copy, ValueEnum)]
enum Cmd {
    Metrics,
    Heroes,
    Warriors,
    Fairies,
}

#[derive(Parser)]
#[command(about = "Regenerate the pet sprite packs and metrics.json")]
struct Cli {
    cmd: Cmd,
    /// Pets root (app/assets/pets). Packs go to <out>/hero|warrior|fairy, metrics to <out>/metrics.json.
    #[arg(long)]
    out: PathBuf,
    /// Pets root to measure for `metrics` (defaults to --out).
    #[arg(long)]
    src: Option<PathBuf>,
}

fn run(cmd: Cmd, out: &Path, src: Option<&Path>) -> Result<String> {
    Ok(match cmd {
        Cmd::Metrics => {
            let n = metrics::write(src.unwrap_or(out), &out.join("metrics.json"))?;
            format!("wrote {} ({n} clips)", out.join("metrics.json").display())
        }
        Cmd::Heroes => pack(
            &heroes::HEROES,
            |h| h.id,
            heroes::draw,
            &out.join("hero"),
            "heroes",
        )?,
        Cmd::Warriors => pack(
            &warriors::WARRIORS,
            |w| w.id,
            warriors::draw,
            &out.join("warrior"),
            "warriors",
        )?,
        Cmd::Fairies => pack(
            &fairies::FAIRIES,
            |f| f.id,
            fairies::draw,
            &out.join("fairy"),
            "fairies",
        )?,
    })
}

fn pack<T>(
    chars: &[T],
    id: fn(&T) -> &str,
    draw: fn(&T, &pets::Pose) -> draw::Img,
    dir: &Path,
    what: &str,
) -> Result<String> {
    let n = pets::write_pack(chars, id, draw, dir)?;
    Ok(format!(
        "wrote {n} clips for {} {what} into {}",
        chars.len(),
        dir.display()
    ))
}

fn main() -> Result<()> {
    let cli = Cli::parse();
    println!("{}", run(cli.cmd, &cli.out, cli.src.as_deref())?);
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::AnimationDecoder;
    use std::collections::BTreeMap;

    fn pixels(p: &Path) -> Vec<Vec<u8>> {
        if p.extension().is_some_and(|e| e == "gif") {
            let d = image::codecs::gif::GifDecoder::new(std::io::BufReader::new(
                std::fs::File::open(p).unwrap(),
            ))
            .unwrap();
            d.into_frames()
                .map(|f| f.unwrap().into_buffer().into_raw())
                .collect()
        } else {
            vec![image::open(p).unwrap().to_rgba8().into_raw()]
        }
    }

    fn json(p: &Path) -> BTreeMap<String, [u32; 6]> {
        serde_json::from_slice(&std::fs::read(p).unwrap()).unwrap()
    }

    /// Synthetic end-to-end: a pack writes one GIF per action plus icons,
    /// and metrics reads them back with the box inside the canvas.
    #[test]
    fn fairies_pack_and_metrics_roundtrip() {
        let t = tempfile::tempdir().unwrap();
        run(Cmd::Fairies, t.path(), None).unwrap();
        assert_eq!(
            std::fs::read_dir(t.path().join("fairy")).unwrap().count(),
            2 * 8 + 2 + 1
        );
        run(Cmd::Metrics, t.path(), None).unwrap();
        let idle = json(&t.path().join("metrics.json"))["fairy/blossom_idle_8fps.gif"];
        assert_eq!((idle[0], idle[1]), (46 * 4, 36 * 4));
        assert!(idle[2] + idle[4] <= idle[0] && idle[3] + idle[5] <= idle[1]);
    }

    /// Full regeneration against the committed assets. Prints per-pack counts.
    /// `cargo test -p nw-petgen -- --ignored --nocapture full_asset_comparison`
    #[test]
    #[ignore]
    fn full_asset_comparison() {
        let assets = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../../app/assets/pets");
        let t = tempfile::tempdir().unwrap();
        let mut all_ok = true;
        for (cmd, dir) in [
            (Cmd::Heroes, "hero"),
            (Cmd::Warriors, "warrior"),
            (Cmd::Fairies, "fairy"),
        ] {
            run(cmd, t.path(), None).unwrap();
            let (mut total, mut bytes, mut px) = (0, 0usize, 0usize);
            let mut bad = Vec::new();
            for e in std::fs::read_dir(t.path().join(dir)).unwrap() {
                let p = e.unwrap().path();
                let want = assets.join(dir).join(p.file_name().unwrap());
                total += 1;
                let is_gif = p.extension().is_some_and(|e| e == "gif");
                let same_bytes = std::fs::read(&p).unwrap() == std::fs::read(&want).unwrap();
                let same_px = same_bytes || pixels(&p) == pixels(&want);
                bytes += same_bytes as usize;
                px += same_px as usize;
                // Contract: GIFs byte-exact (hand-rolled Pillow writer); PNG icons pixel-exact
                // (Pillow's zlib stream is not reproduced).
                if !(if is_gif { same_bytes } else { same_px }) {
                    bad.push(p.file_name().unwrap().to_string_lossy().into_owned());
                }
            }
            let committed = std::fs::read_dir(assets.join(dir)).unwrap().count();
            println!(
                "{dir}: generated {total}, committed {committed}, byte-equal {bytes}, pixel-equal {px}, differ {bad:?}"
            );
            all_ok &= bad.is_empty() && total == committed;
        }
        let m = t.path().join("metrics.json");
        metrics::write(&assets, &m).unwrap();
        let same =
            std::fs::read(&m).unwrap() == std::fs::read(assets.join("metrics.json")).unwrap();
        let (ours, theirs) = (json(&m), json(&assets.join("metrics.json")));
        let diff: Vec<_> = theirs
            .iter()
            .filter(|(k, v)| ours.get(*k) != Some(v))
            .map(|(k, _)| k)
            .collect();
        println!(
            "metrics.json: byte-equal {same}, clips ours {} committed {}, differing {}: {diff:?}",
            ours.len(),
            theirs.len(),
            diff.len()
        );
        all_ok &= same;
        assert!(all_ok);
    }
}
