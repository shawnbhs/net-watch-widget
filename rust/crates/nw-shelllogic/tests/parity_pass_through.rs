//! Parity: pass_through_regression.mjs gutter/gap vs card hit-testing.
use nw_shelllogic::passthrough::{HitTree, over_nothing};

#[test]
fn gap_passes_card_and_control_keep_mouse() {
    let mut t = HitTree::new();
    let body = t.add(None, false);
    let column = t.add(Some(body), false);
    let card = t.add(Some(column), true);
    let btn = t.add(Some(card), false);
    t.mark_page(body);
    assert!(over_nothing(t.target(body)));
    assert!(over_nothing(t.target(column)));
    assert!(!over_nothing(t.target(card)));
    assert!(!over_nothing(t.target(btn)));
    assert!(over_nothing(None));
}
