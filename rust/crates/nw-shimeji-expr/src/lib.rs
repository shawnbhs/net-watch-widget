//! nw-shimeji-expr: sandboxed evaluator for the JavaScript-expression subset used by
//! Shimeji-ee packs (`${...}` evaluated once, `#{...}` re-evaluated every tick).
//! Owner: W5-EXPR. The PUBLIC API BELOW IS CONTROLLER-FROZEN (W5-SHIMEJI codes against it);
//! the owner replaces the bodies, may add private items and extra pub helpers, never changes these.

use std::fmt;

/// A runtime value. JS semantics for truthiness / number coercion are the owner's job.
#[derive(Debug, Clone, PartialEq)]
pub enum Value {
    Num(f64),
    Bool(bool),
    Str(String),
    Null,
}

/// Evaluation error. Never panics; a bad pack expression yields `Err`, the engine falls back.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Error(pub String);

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.0)
    }
}
impl std::error::Error for Error {}

/// Host bindings: `mascot.anchor.x` -> `get(&["mascot","anchor","x"])`,
/// `mascot.environment.floor.isOn(mascot.anchor)` -> `call(&["mascot","environment","floor","isOn"], args)`.
/// Objects passed as arguments are represented by their dotted path in `Value::Str` (e.g. "mascot.anchor").
pub trait Env {
    fn get(&self, path: &[&str]) -> Option<Value>;
    fn call(&self, path: &[&str], args: &[Value]) -> Option<Value>;
}

/// A parsed expression. `Send + Sync`, cheap to clone.
#[derive(Debug, Clone)]
pub struct Expr {
    src: String,
}

impl Expr {
    /// The source text without the `${`/`#{` wrapper.
    pub fn source(&self) -> &str {
        &self.src
    }
    /// Evaluate. `rand` supplies `Math.random()` (deterministic in tests).
    pub fn eval(&self, _env: &dyn Env, _rand: &mut dyn FnMut() -> f64) -> Result<Value, Error> {
        Err(Error("nw-shimeji-expr: not implemented yet".into()))
    }
}

/// `true` when the attribute is `#{...}` (re-evaluate every tick), `false` for `${...}` or a literal.
pub fn is_dynamic(attr: &str) -> bool {
    attr.trim_start().starts_with("#{")
}

/// Parse an attribute value: `${expr}`, `#{expr}`, or a bare literal (`250`, `-2.5`, `true`).
/// Hard limits (owner enforces): source <= 4 KiB, nesting depth <= 64, no loops, no assignment,
/// no function definitions, no property writes. Only `Math.*` and `Env` bindings are callable.
pub fn compile(attr: &str) -> Result<Expr, Error> {
    Ok(Expr {
        src: attr.to_string(),
    })
}
