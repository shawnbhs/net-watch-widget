use image::{Rgba, RgbaImage};
use nw_shimeji::*;
use std::path::Path;

fn png(p: &Path, w: u32, h: u32) {
    std::fs::create_dir_all(p.parent().unwrap()).unwrap();
    RgbaImage::from_pixel(w, h, Rgba([0, 0, 255, 255]))
        .save(p)
        .unwrap();
}

/// Stock-style pack: Fall/Dragged/Thrown are Sequences wrapping Embedded actions;
/// behaviors carry no Action attr. Red before: find_embedded returned None for all.
fn stock(root: &Path) {
    let conf = root.join("conf");
    std::fs::create_dir_all(&conf).unwrap();
    std::fs::write(
        conf.join("actions.xml"),
        r#"<Mascot xmlns="http://www.group-finity.com/Mascot"><ActionList>
<Action Name="Falling" Type="Embedded" Class="com.group_finity.mascot.action.Fall"><Animation><Pose Image="/a.png" ImageAnchor="2,4" Velocity="0,0" Duration="3"/></Animation></Action>
<Action Name="Pinched" Type="Embedded" Class="com.group_finity.mascot.action.Dragged"><Animation><Pose Image="/a.png" ImageAnchor="2,4" Velocity="0,0" Duration="3"/></Animation></Action>
<Action Name="Resisting" Type="Embedded" Class="com.group_finity.mascot.action.Thrown"><Animation><Pose Image="/a.png" ImageAnchor="2,4" Velocity="0,0" Duration="3"/></Animation></Action>
<Action Name="Fall" Type="Sequence"><ActionReference Name="Falling"/></Action>
<Action Name="Dragged" Type="Sequence" Loop="true"><ActionReference Name="Pinched"/></Action>
<Action Name="Thrown" Type="Sequence"><ActionReference Name="Resisting"/></Action>
<Action Name="Other" Type="Sequence"><ActionReference Name="Resisting"/></Action>
</ActionList></Mascot>"#,
    )
    .unwrap();
    std::fs::write(
        conf.join("behaviors.xml"),
        r#"<Mascot xmlns="http://www.group-finity.com/Mascot"><BehaviorList>
<Behavior Name="Other" Frequency="1"/>
<Behavior Name="Fall" Frequency="0"/>
<Behavior Name="Dragged" Frequency="0"/>
<Behavior Name="Thrown" Frequency="0"/>
</BehaviorList></Mascot>"#,
    )
    .unwrap();
    png(&root.join("img/a.png"), 4, 8);
}

#[test]
fn stock_sequences_resolve_by_name() {
    let td = tempfile::tempdir().unwrap();
    stock(td.path());
    let pack = Pack::load(td.path()).unwrap();
    let c = &pack.characters[0];
    assert_eq!(c.find_embedded(&Embedded::Fall), Some(1));
    assert_eq!(c.find_embedded(&Embedded::Dragged), Some(2));
    assert_eq!(c.find_embedded(&Embedded::Thrown), Some(3));
}

#[test]
fn sequence_descent_when_no_named_behavior() {
    let td = tempfile::tempdir().unwrap();
    stock(td.path());
    std::fs::write(
        td.path().join("conf/behaviors.xml"),
        r#"<Mascot xmlns="http://www.group-finity.com/Mascot"><BehaviorList>
<Behavior Name="X" Frequency="1" Action="Other"/></BehaviorList></Mascot>"#,
    )
    .unwrap();
    let pack = Pack::load(td.path()).unwrap();
    assert_eq!(pack.characters[0].find_embedded(&Embedded::Thrown), Some(0));
}

#[test]
fn image_path_cannot_escape_img_dir() {
    let td = tempfile::tempdir().unwrap();
    let img = td.path().join("img");
    png(&img.join("ok.png"), 2, 2);
    png(&td.path().join("outside.png"), 2, 2);
    assert!(Pack::contained_image(&img, "/ok.png").is_some());
    assert!(Pack::contained_image(&img, "/../outside.png").is_none());
    assert!(Pack::contained_image(&img, "..\\outside.png").is_none());
    assert!(Pack::contained_image(&img, "C:/x.png").is_none());
}

#[test]
fn oversized_image_is_refused() {
    let td = tempfile::tempdir().unwrap();
    stock(td.path());
    let big = td.path().join("img/big.png");
    png(&big, 2049, 1);
    let pack = Pack::load(td.path()).unwrap();
    assert!(pack.image(&big, false).is_none());
    let ok = td.path().join("img/a.png");
    assert!(pack.image(&ok, false).is_some());
}

/// Real licensed pack (read-only). Run: NW_REAL_PACK=<shimeji-ee-master> cargo test -- --ignored
#[test]
#[ignore]
fn real_stock_pack_resolves_drag_throw_fall() {
    let Ok(root) = std::env::var("NW_REAL_PACK") else {
        return;
    };
    let pack = Pack::load(Path::new(&root)).unwrap();
    for c in &pack.characters {
        assert!(c.find_embedded(&Embedded::Fall).is_some());
        assert!(c.find_embedded(&Embedded::Dragged).is_some());
        assert!(c.find_embedded(&Embedded::Thrown).is_some());
    }
}
