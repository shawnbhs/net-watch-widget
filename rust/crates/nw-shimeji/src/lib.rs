//! nw-shimeji: load and run Shimeji-ee mascot packs (conf/actions.xml + conf/behaviors.xml + img/).
//! Pure logic, no GUI. Public API: [`Pack::load`], [`World::new`], [`World::tick`],
//! [`World::pointer_down`] / [`World::pointer_move`] / [`World::pointer_up`],
//! [`World::add_mascot`] / [`World::remove_mascot`].
//!
//! ponytail: expressions are re-evaluated on use (no per-run caching); Jump is linear (no parabola);
//! Breed/Transform/ScanMove/Interact are ignored with a log. Upgrade when a real pack needs them.

mod engine;
mod model;

pub use engine::{
    EnvSnapshot, EvalCtx, Evaluator, ExprEvaluator, MAX_MASCOTS, MascotId, Rect, Sprite, TICK_MS,
    World,
};
pub use model::{
    ActionDef, ActionRef, Animation, BehaviorDef, Border, Character, Embedded, Error, Kind,
    NextRef, Pack, Pose,
};
pub use nw_shimeji_expr::Value;
