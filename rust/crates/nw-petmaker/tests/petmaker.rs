use image::{Rgba, RgbaImage};
use nw_core::Config;
use nw_petmaker::*;
use std::collections::HashMap;
use std::io::{Cursor, Write};

fn cfg(root: &std::path::Path) -> Config {
    let mut e = HashMap::new();
    for k in ["HOME", "APPDATA", "USERPROFILE"] {
        e.insert(k.into(), root.to_string_lossy().into_owned());
    }
    Config::from_maps(HashMap::new(), e)
}

fn frame(shade: u8) -> RgbaImage {
    let mut i = RgbaImage::new(40, 30);
    for x in 10..30 {
        for y in 8..20 {
            i.put_pixel(x, y, Rgba([shade, 100, 200, 255]));
        }
    }
    i
}

fn spec(actions: Vec<ActionMap>) -> BuildSpec {
    BuildSpec {
        name: "My Pet!".into(),
        display_name: "My Pet".into(),
        author: "me".into(),
        variant: "Blue".into(),
        fps: 12,
        size: 64,
        actions,
    }
}

fn am(a: &str, s: usize, e: usize) -> ActionMap {
    ActionMap {
        action: a.into(),
        start: s,
        end: e,
    }
}

#[test]
fn build_roundtrips_through_manifest() {
    let t = tempfile::tempdir().unwrap();
    let frames: Vec<_> = (0..6).map(|i| frame(i * 30)).collect();
    let dir = build_species(
        t.path(),
        &frames,
        &spec(vec![am("idle", 0, 2), am("walk_fast", 3, 5)]),
    )
    .unwrap();
    assert!(dir.ends_with("my-pet"));
    assert!(dir.join("blue_idle_8fps.gif").is_file());
    assert!(dir.join("icon.png").is_file() && dir.join("meta.json").is_file());
    let m = nw_pets_engine::manifest::build_manifest(t.path());
    assert_eq!(m.len(), 1);
    let v = &m[0].variants[0];
    assert_eq!(v.color, "blue");
    let acts: Vec<_> = v.variant.clips.iter().map(|c| c.0.as_str()).collect();
    assert!(acts.contains(&"idle") && acts.contains(&"walk_fast"));
    assert!(v.icon.as_deref().unwrap().ends_with("icon_blue.png"));
    let gif = frames_from_gif(&std::fs::read(dir.join("blue_idle_8fps.gif")).unwrap()).unwrap();
    assert_eq!(gif.len(), 3);
    assert!(gif.iter().all(|f| f.dimensions() == gif[0].dimensions()));
    assert_eq!(gif[0].width(), 64);
    let meta: serde_json::Value =
        serde_json::from_slice(&std::fs::read(dir.join("meta.json")).unwrap()).unwrap();
    assert_eq!(meta["display_name"], "My Pet");
    assert_eq!(meta["author"], "me");
    assert!(meta["created"].as_u64().unwrap() > 0);
}

#[test]
fn sheet_and_pngs_and_errors() {
    let mut sheet = RgbaImage::new(80, 60);
    for (i, (cx, cy)) in [(0, 0), (40, 0), (0, 30), (40, 30)].iter().enumerate() {
        for x in 5..15 {
            for y in 5..15 {
                sheet.put_pixel(cx + x, cy + y, Rgba([i as u8 * 50, 0, 0, 255]));
            }
        }
    }
    let fr = frames_from_sheet(&sheet, 2, 2, Some(3)).unwrap();
    assert_eq!(fr.len(), 3);
    assert_eq!(fr[0].dimensions(), (40, 30));
    assert!(frames_from_sheet(&sheet, 0, 2, None).is_err());
    let mut png = Vec::new();
    frame(1)
        .write_to(&mut Cursor::new(&mut png), image::ImageFormat::Png)
        .unwrap();
    assert_eq!(frames_from_pngs(&[png.clone(), png]).unwrap().len(), 2);
    let t = tempfile::tempdir().unwrap();
    assert!(build_species(t.path(), &fr, &spec(vec![am("bogus", 0, 1)])).is_err());
    assert!(build_species(t.path(), &fr, &spec(vec![am("idle", 0, 9)])).is_err());
    assert!(
        build_species(
            t.path(),
            &fr,
            &spec(vec![am("idle", 0, 1), am("idle", 1, 2)])
        )
        .is_err()
    );
    let blank = vec![RgbaImage::new(20, 20)];
    assert!(build_species(t.path(), &blank, &spec(vec![am("idle", 0, 0)])).is_err());
    assert!(!t.path().join("my-pet").exists());
}

fn zip_of(files: &[(&str, &[u8])], mode: Option<u32>) -> Vec<u8> {
    let mut z = zip::ZipWriter::new(Cursor::new(Vec::new()));
    let mut o = zip::write::SimpleFileOptions::default();
    if let Some(m) = mode {
        o = o.unix_permissions(m);
    }
    for (n, b) in files {
        z.start_file(*n, o).unwrap();
        z.write_all(b).unwrap();
    }
    z.finish().unwrap().into_inner()
}

fn png(w: u32, h: u32) -> Vec<u8> {
    let mut v = Vec::new();
    image::GrayImage::new(w, h)
        .write_to(&mut Cursor::new(&mut v), image::ImageFormat::Png)
        .unwrap();
    v
}

fn gif_bytes() -> Vec<u8> {
    encode_gif(&[frame(10)], 8).unwrap()
}

#[test]
fn install_species_zip_list_remove_trash() {
    let t = tempfile::tempdir().unwrap();
    let c = cfg(t.path());
    let g = gif_bytes();
    let z = t.path().join("Cool Cat.zip");
    std::fs::write(
        &z,
        zip_of(
            &[
                ("cat/red_idle_8fps.gif", &g),
                ("cat/icon.png", &png(8, 8)),
                ("cat/run.exe", b"MZ"),
            ],
            None,
        ),
    )
    .unwrap();
    let r = install_pack(&c, &z, None, false).unwrap();
    assert_eq!(r.installed.name, "cool-cat");
    assert_eq!(r.skipped, 1);
    assert!(!r.installed.path.join("run.exe").exists());
    assert_eq!(
        nw_pets_engine::manifest::build_manifest(&pets_dir(&c)).len(),
        1
    );
    assert!(matches!(
        install_pack(&c, &z, None, false),
        Err(Error::Exists(_))
    ));
    install_pack(&c, &z, None, true).unwrap();
    assert_eq!(list_installed(&c).len(), 1);
    let tr = remove_installed(&c, Kind::Pet, "cool-cat").unwrap();
    assert!(list_installed(&c).is_empty());
    assert_eq!(std::fs::read_dir(tr).unwrap().count(), 2); // replaced + removed
    assert!(matches!(
        remove_installed(&c, Kind::Pet, "cool-cat"),
        Err(Error::NotFound(_))
    ));
}

#[test]
fn install_shimeji_folder_and_zip() {
    let t = tempfile::tempdir().unwrap();
    let c = cfg(t.path());
    let src = t.path().join("shime");
    std::fs::create_dir_all(src.join("conf")).unwrap();
    std::fs::write(src.join("conf/actions.xml"), "<Mascot/>").unwrap();
    std::fs::write(src.join("shime1.png"), png(8, 8)).unwrap();
    let r = install_pack(&c, &src, Some("My Shime"), false).unwrap();
    assert_eq!(r.installed.kind, Kind::Shimeji);
    assert!(shimeji_dir(&c).join("my-shime/conf/actions.xml").is_file());
    let z = t.path().join("z.zip");
    std::fs::write(
        &z,
        zip_of(
            &[("conf/actions.xml", b"<x/>"), ("img/a.png", &png(4, 4))],
            None,
        ),
    )
    .unwrap();
    assert_eq!(
        install_pack(&c, &z, None, false).unwrap().installed.kind,
        Kind::Shimeji
    );
}

#[test]
fn zip_slip_and_symlink_rejected() {
    let t = tempfile::tempdir().unwrap();
    let c = cfg(t.path());
    let g = gif_bytes();
    for bad in [
        "../evil.gif",
        "a/../../evil.gif",
        "/abs.gif",
        "C:/x.gif",
        "..\\evil.gif",
    ] {
        let z = t.path().join("bad.zip");
        std::fs::write(&z, zip_of(&[("idle.gif", &g), (bad, &g)], None)).unwrap();
        assert!(
            matches!(
                install_pack(&c, &z, Some("p"), false),
                Err(Error::UnsafePath(_))
            ),
            "{bad}"
        );
    }
    assert!(!t.path().join("evil.gif").exists());
    let z = t.path().join("sym.zip");
    let mut w = zip::ZipWriter::new(Cursor::new(Vec::new()));
    w.start_file("idle.gif", zip::write::SimpleFileOptions::default())
        .unwrap();
    w.write_all(&g).unwrap();
    w.add_symlink(
        "link.gif",
        "/etc/passwd",
        zip::write::SimpleFileOptions::default(),
    )
    .unwrap();
    std::fs::write(&z, w.finish().unwrap().into_inner()).unwrap();
    assert!(matches!(
        install_pack(&c, &z, Some("p"), false),
        Err(Error::UnsafePath(_))
    ));
    assert!(list_installed(&c).is_empty());
    assert_eq!(
        std::fs::read_dir(pets_dir(&c)).unwrap().count(),
        0,
        "staging cleaned"
    );
}

#[test]
fn caps() {
    let t = tempfile::tempdir().unwrap();
    let c = cfg(t.path());
    let g = gif_bytes();
    let names: Vec<String> = (0..5001).map(|i| format!("f{i}.txt")).collect();
    let mut files: Vec<(&str, &[u8])> = names.iter().map(|n| (n.as_str(), &b"x"[..])).collect();
    files.push(("idle.gif", &g));
    let z = t.path().join("many.zip");
    std::fs::write(&z, zip_of(&files, None)).unwrap();
    assert!(matches!(
        install_pack(&c, &z, Some("p"), false),
        Err(Error::Limit(_))
    ));
    std::fs::write(
        &z,
        zip_of(&[("idle.gif", &g), ("a.txt", &vec![b'a'; 5000])], None),
    )
    .unwrap();
    let lim = Limits {
        max_bytes: 1000,
        ..Limits::default()
    };
    assert!(matches!(
        install_pack_with(&c, &z, Some("p"), false, &lim),
        Err(Error::Limit(_))
    ));
    std::fs::write(
        &z,
        zip_of(&[("idle.gif", &g), ("big.png", &png(300, 300))], None),
    )
    .unwrap();
    let lim = Limits {
        max_image_dim: 256,
        ..Limits::default()
    };
    assert!(matches!(
        install_pack_with(&c, &z, Some("p"), false, &lim),
        Err(Error::Limit(_))
    ));
    assert!(list_installed(&c).is_empty());
    std::fs::write(&z, zip_of(&[("readme.txt", b"hi")], None)).unwrap();
    assert!(matches!(
        install_pack(&c, &z, Some("p"), false),
        Err(Error::NotAPack(_))
    ));
}

#[test]
fn name_sanitize_and_cli() {
    assert_eq!(sanitize_name("  ../Ev il/x ").unwrap(), "ev-il-x");
    assert!(sanitize_name("...").is_err());
    let t = tempfile::tempdir().unwrap();
    let c = cfg(t.path());
    let s = |v: &[&str]| v.iter().map(|x| x.to_string()).collect::<Vec<_>>();
    let gp = t.path().join("a.gif");
    std::fs::write(&gp, encode_gif(&[frame(1), frame(2), frame(3)], 8).unwrap()).unwrap();
    let out = run_cli(
        &c,
        &s(&[
            "build",
            "--name",
            "clipet",
            "--gif",
            gp.to_str().unwrap(),
            "--action",
            "idle=0-1",
            "--action",
            "walk=2",
        ]),
    )
    .unwrap();
    assert!(out.starts_with("built"));
    assert!(run_cli(&c, &s(&["list"])).unwrap().contains("clipet"));
    assert!(
        run_cli(&c, &s(&["remove", "pets", "clipet"]))
            .unwrap()
            .contains(".trash")
    );
    assert!(run_cli(&c, &s(&["nope"])).is_err());
}

#[test]
fn c5_reserved_names_rejected() {
    for bad in [
        "conf/NUL.xml",
        "conf/con/a.xml",
        "Aux",
        "com1.txt",
        "LPT9.png",
        "x/Prn.tar.gz",
    ] {
        assert!(safe_rel(bad).is_err(), "{bad}");
    }
    for ok in ["com0.txt", "com10.txt", "console.xml", "a/lpt.gif"] {
        assert!(safe_rel(ok).is_ok(), "{ok}");
    }
}

#[test]
fn c5_case_insensitive_duplicates_rejected() {
    let t = tempfile::tempdir().unwrap();
    let c = cfg(t.path());
    let g = gif_bytes();
    let z = t.path().join("d.zip");
    std::fs::write(
        &z,
        zip_of(
            &[
                ("idle_x_8fps.gif", &g),
                ("conf/A.xml", b"<a/>"),
                ("conf/a.xml", b"<b/>"),
            ],
            None,
        ),
    )
    .unwrap();
    assert!(matches!(
        install_pack(&c, &z, Some("p"), false),
        Err(Error::UnsafePath(_))
    ));
    assert!(list_installed(&c).is_empty());
}

#[test]
fn c5_header_body_mismatch_rejected() {
    let t = tempfile::tempdir().unwrap();
    let c = cfg(t.path());
    let g = gif_bytes();
    // PNG with IHDR claiming 8x8 but body (IDAT) holding 4x4 pixels.
    let mut p = png(4, 4);
    p[16..20].copy_from_slice(&8u32.to_be_bytes());
    p[20..24].copy_from_slice(&8u32.to_be_bytes());
    let crc = {
        let mut h = crc32_ihdr(&p[12..29]);
        h ^= 0;
        h
    };
    p[29..33].copy_from_slice(&crc.to_be_bytes());
    let z = t.path().join("m.zip");
    std::fs::write(
        &z,
        zip_of(&[("idle_x_8fps.gif", &g), ("icon.png", &p)], None),
    )
    .unwrap();
    assert!(install_pack(&c, &z, Some("p"), false).is_err());
    assert!(list_installed(&c).is_empty());
}

fn crc32_ihdr(d: &[u8]) -> u32 {
    let mut c = 0xFFFF_FFFFu32;
    for &b in d {
        c ^= b as u32;
        for _ in 0..8 {
            c = if c & 1 != 0 {
                0xEDB8_8320 ^ (c >> 1)
            } else {
                c >> 1
            };
        }
    }
    !c
}
