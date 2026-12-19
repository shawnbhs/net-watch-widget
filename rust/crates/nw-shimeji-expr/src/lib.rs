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
    ast: Node,
}

impl Expr {
    /// The source text without the `${`/`#{` wrapper.
    pub fn source(&self) -> &str {
        &self.src
    }
    /// Evaluate. `rand` supplies `Math.random()` (deterministic in tests).
    pub fn eval(&self, env: &dyn Env, rand: &mut dyn FnMut() -> f64) -> Result<Value, Error> {
        eval(&self.ast, env, rand)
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
    let t = attr.trim();
    let src = if t.starts_with("${") || t.starts_with("#{") {
        t.strip_suffix('}')
            .filter(|x| x.len() >= 2)
            .map(|x| &x[2..])
            .ok_or_else(|| err("unterminated wrapper"))?
    } else {
        t
    };
    if src.len() > MAX_SRC {
        return Err(err("expression too long"));
    }
    let toks = lex(src)?;
    let mut p = Parser {
        toks,
        pos: 0,
        depth: 0,
    };
    let ast = p.expr(0)?;
    if p.pos != p.toks.len() {
        return Err(err("unexpected trailing token"));
    }
    Ok(Expr {
        src: src.trim().to_string(),
        ast,
    })
}

const MAX_SRC: usize = 4096;
const MAX_DEPTH: usize = 64;
const MAX_TREE: usize = 256;

fn height(n: &Node) -> usize {
    1 + match n {
        Node::Lit(_) | Node::Path(_) => 0,
        Node::Call(_, a) => a.iter().map(height).max().unwrap_or(0),
        Node::Neg(a) | Node::Not(a) => height(a),
        Node::Bin(_, a, b) | Node::And(a, b) | Node::Or(a, b) => height(a).max(height(b)),
        Node::Cond(a, b, c) => height(a).max(height(b)).max(height(c)),
    }
}

fn err(m: &str) -> Error {
    Error(m.to_string())
}

#[derive(Debug, Clone, PartialEq)]
enum Tok {
    Num(f64),
    Str(String),
    Id(String),
    Op(&'static str),
}

const OPS: [&str; 24] = [
    "===", "!==", "==", "!=", "<=", ">=", "&&", "||", "+", "-", "*", "/", "%", "<", ">", "!", "?",
    ":", "(", ")", ",", ".", "=", "&",
];

fn lex(s: &str) -> Result<Vec<Tok>, Error> {
    let c: Vec<char> = s.chars().collect();
    let mut i = 0;
    let mut out = Vec::new();
    while i < c.len() {
        let ch = c[i];
        if ch.is_whitespace() {
            i += 1;
        } else if ch.is_ascii_digit()
            || (ch == '.' && c.get(i + 1).is_some_and(char::is_ascii_digit))
        {
            let st = i;
            while i < c.len() && (c[i].is_ascii_digit() || c[i] == '.') {
                i += 1;
            }
            if i < c.len() && (c[i] == 'e' || c[i] == 'E') {
                let mut j = i + 1;
                if j < c.len() && (c[j] == '+' || c[j] == '-') {
                    j += 1;
                }
                if j < c.len() && c[j].is_ascii_digit() {
                    while j < c.len() && c[j].is_ascii_digit() {
                        j += 1;
                    }
                    i = j;
                }
            }
            let txt: String = c[st..i].iter().collect();
            let n = txt.parse::<f64>().map_err(|_| err("bad number"))?;
            if i < c.len() && (c[i].is_alphanumeric() || c[i] == '_') {
                return Err(err("bad number"));
            }
            out.push(Tok::Num(n));
        } else if ch == '\'' || ch == '"' {
            i += 1;
            let mut st = String::new();
            loop {
                let Some(&d) = c.get(i) else {
                    return Err(err("unterminated string"));
                };
                i += 1;
                if d == ch {
                    break;
                }
                if d == '\\' {
                    let Some(&e) = c.get(i) else {
                        return Err(err("unterminated string"));
                    };
                    i += 1;
                    st.push(match e {
                        'n' => '\n',
                        't' => '\t',
                        'r' => '\r',
                        '\\' | '\'' | '"' => e,
                        _ => return Err(err("unsupported escape")),
                    });
                } else {
                    st.push(d);
                }
            }
            out.push(Tok::Str(st));
        } else if ch.is_alphabetic() || ch == '_' || ch == '$' {
            let st = i;
            while i < c.len() && (c[i].is_alphanumeric() || c[i] == '_' || c[i] == '$') {
                i += 1;
            }
            out.push(Tok::Id(c[st..i].iter().collect()));
        } else {
            let rest: String = c[i..c.len().min(i + 3)].iter().collect();
            let op = OPS
                .iter()
                .find(|o| rest.starts_with(**o))
                .ok_or_else(|| err("unexpected character"))?;
            i += op.len();
            out.push(Tok::Op(op));
        }
    }
    Ok(out)
}

#[derive(Debug, Clone, Copy, PartialEq)]
enum Bin {
    Add,
    Sub,
    Mul,
    Div,
    Rem,
    Lt,
    Gt,
    Le,
    Ge,
    Eq,
    Ne,
    Seq,
    Sne,
}

#[derive(Debug, Clone)]
enum Node {
    Lit(Value),
    Path(Vec<String>),
    Call(Vec<String>, Vec<Node>),
    Neg(Box<Node>),
    Not(Box<Node>),
    Bin(Bin, Box<Node>, Box<Node>),
    And(Box<Node>, Box<Node>),
    Or(Box<Node>, Box<Node>),
    Cond(Box<Node>, Box<Node>, Box<Node>),
}

struct Parser {
    toks: Vec<Tok>,
    pos: usize,
    depth: usize,
}

impl Parser {
    fn peek_op(&self) -> Option<&'static str> {
        match self.toks.get(self.pos) {
            Some(Tok::Op(o)) => Some(o),
            _ => None,
        }
    }
    fn eat(&mut self, op: &str) -> bool {
        if self.peek_op() == Some(op) {
            self.pos += 1;
            true
        } else {
            false
        }
    }
    fn expr(&mut self, min_bp: u8) -> Result<Node, Error> {
        self.depth += 1;
        if self.depth > MAX_DEPTH {
            return Err(err("expression nested too deeply"));
        }
        let r = self.expr_inner(min_bp);
        self.depth -= 1;
        r
    }
    fn expr_inner(&mut self, min_bp: u8) -> Result<Node, Error> {
        let mut lhs = self.prefix()?;
        while let Some(op) = self.peek_op() {
            // (left bp, right bp); ternary is right-assoc.
            let (l, r) = match op {
                "?" => (2, 1),
                "||" => (3, 4),
                "&&" => (5, 6),
                "==" | "!=" | "===" | "!==" => (7, 8),
                "<" | ">" | "<=" | ">=" => (9, 10),
                "+" | "-" => (11, 12),
                "*" | "/" | "%" => (13, 14),
                _ => break,
            };
            if l < min_bp {
                break;
            }
            self.pos += 1;
            if op == "?" {
                let a = self.expr(0)?;
                if !self.eat(":") {
                    return Err(err("expected ':'"));
                }
                let b = self.expr(r)?;
                lhs = Node::Cond(Box::new(lhs), Box::new(a), Box::new(b));
                continue;
            }
            let rhs = self.expr(r)?;
            // ponytail: left-assoc chains deepen the tree without parser recursion; cap height so eval/drop stay shallow.
            if height(&lhs) > MAX_TREE {
                return Err(err("expression too long a chain"));
            }
            let (a, b) = (Box::new(lhs), Box::new(rhs));
            lhs = match op {
                "||" => Node::Or(a, b),
                "&&" => Node::And(a, b),
                _ => Node::Bin(
                    match op {
                        "==" => Bin::Eq,
                        "!=" => Bin::Ne,
                        "===" => Bin::Seq,
                        "!==" => Bin::Sne,
                        "<" => Bin::Lt,
                        ">" => Bin::Gt,
                        "<=" => Bin::Le,
                        ">=" => Bin::Ge,
                        "+" => Bin::Add,
                        "-" => Bin::Sub,
                        "*" => Bin::Mul,
                        "/" => Bin::Div,
                        _ => Bin::Rem,
                    },
                    a,
                    b,
                ),
            };
        }
        Ok(lhs)
    }
    fn prefix(&mut self) -> Result<Node, Error> {
        let t = self
            .toks
            .get(self.pos)
            .cloned()
            .ok_or_else(|| err("unexpected end"))?;
        self.pos += 1;
        match t {
            Tok::Num(n) => Ok(Node::Lit(Value::Num(n))),
            Tok::Str(s) => Ok(Node::Lit(Value::Str(s))),
            Tok::Op("-") => Ok(Node::Neg(Box::new(self.expr(15)?))),
            Tok::Op("!") => Ok(Node::Not(Box::new(self.expr(15)?))),
            Tok::Op("(") => {
                let e = self.expr(0)?;
                if !self.eat(")") {
                    return Err(err("expected ')'"));
                }
                Ok(e)
            }
            Tok::Id(id) => match id.as_str() {
                "true" => Ok(Node::Lit(Value::Bool(true))),
                "false" => Ok(Node::Lit(Value::Bool(false))),
                "null" => Ok(Node::Lit(Value::Null)),
                _ => {
                    let mut path = vec![id];
                    while self.eat(".") {
                        match self.toks.get(self.pos) {
                            Some(Tok::Id(n)) => {
                                path.push(n.clone());
                                self.pos += 1;
                            }
                            _ => return Err(err("expected identifier after '.'")),
                        }
                    }
                    if self.eat("(") {
                        let mut args = Vec::new();
                        if !self.eat(")") {
                            loop {
                                args.push(self.expr(0)?);
                                if self.eat(")") {
                                    break;
                                }
                                if !self.eat(",") {
                                    return Err(err("expected ',' or ')'"));
                                }
                            }
                        }
                        Ok(Node::Call(path, args))
                    } else {
                        Ok(Node::Path(path))
                    }
                }
            },
            Tok::Op(_) => Err(err("unexpected operator")),
        }
    }
}

fn truthy(v: &Value) -> bool {
    match v {
        Value::Num(n) => *n != 0.0 && !n.is_nan(),
        Value::Bool(b) => *b,
        Value::Str(s) => !s.is_empty(),
        Value::Null => false,
    }
}

fn to_num(v: &Value) -> f64 {
    match v {
        Value::Num(n) => *n,
        Value::Bool(b) => f64::from(u8::from(*b)),
        Value::Null => 0.0,
        Value::Str(s) => {
            let t = s.trim();
            match t {
                "" => 0.0,
                "Infinity" | "+Infinity" => f64::INFINITY,
                "-Infinity" => f64::NEG_INFINITY,
                _ if t
                    .chars()
                    .all(|c| c.is_ascii_digit() || matches!(c, '.' | 'e' | 'E' | '+' | '-')) =>
                {
                    t.parse().unwrap_or(f64::NAN)
                }
                _ => f64::NAN,
            }
        }
    }
}

fn num_str(n: f64) -> String {
    if n.is_nan() {
        "NaN".into()
    } else if n.is_infinite() {
        if n > 0.0 { "Infinity" } else { "-Infinity" }.into()
    } else if n == 0.0 {
        "0".into()
    } else if n.abs() >= 1e21 || n.abs() < 1e-6 {
        let s = format!("{n:e}");
        if s.contains("e-") {
            s
        } else {
            s.replace('e', "e+")
        }
    } else if n.fract() == 0.0 {
        format!("{n:.0}")
    } else {
        format!("{n}")
    }
}

fn to_str(v: &Value) -> String {
    match v {
        Value::Num(n) => num_str(*n),
        Value::Bool(b) => b.to_string(),
        Value::Str(s) => s.clone(),
        Value::Null => "null".into(),
    }
}

fn strict_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Num(x), Value::Num(y)) => x == y,
        (Value::Bool(x), Value::Bool(y)) => x == y,
        (Value::Str(x), Value::Str(y)) => x == y,
        (Value::Null, Value::Null) => true,
        _ => false,
    }
}

fn loose_eq(a: &Value, b: &Value) -> bool {
    match (a, b) {
        (Value::Null, Value::Null) => true,
        (Value::Null, _) | (_, Value::Null) => false,
        (Value::Str(x), Value::Str(y)) => x == y,
        _ => to_num(a) == to_num(b),
    }
}

fn path_refs(p: &[String]) -> Vec<&str> {
    p.iter().map(String::as_str).collect()
}

fn eval(n: &Node, env: &dyn Env, rand: &mut dyn FnMut() -> f64) -> Result<Value, Error> {
    Ok(match n {
        Node::Lit(v) => v.clone(),
        Node::Path(p) => {
            if p[0] == "Math" {
                return match p.as_slice() {
                    [_, c] if c == "PI" => Ok(Value::Num(std::f64::consts::PI)),
                    _ => Err(err("unknown Math member")),
                };
            }
            env.get(&path_refs(p))
                .ok_or_else(|| Error(format!("unknown binding: {}", p.join("."))))?
        }
        Node::Call(p, args) => {
            if p[0] == "Math" {
                return math(p, args, env, rand);
            }
            let mut vals = Vec::with_capacity(args.len());
            for a in args {
                // Object arguments (e.g. `mascot.anchor`) pass as their dotted path.
                vals.push(match a {
                    Node::Path(ap) if ap[0] != "Math" => env
                        .get(&path_refs(ap))
                        .unwrap_or_else(|| Value::Str(ap.join("."))),
                    _ => eval(a, env, rand)?,
                });
            }
            env.call(&path_refs(p), &vals)
                .ok_or_else(|| Error(format!("unknown method: {}", p.join("."))))?
        }
        Node::Neg(e) => Value::Num(-to_num(&eval(e, env, rand)?)),
        Node::Not(e) => Value::Bool(!truthy(&eval(e, env, rand)?)),
        Node::And(a, b) => {
            let l = eval(a, env, rand)?;
            if truthy(&l) { eval(b, env, rand)? } else { l }
        }
        Node::Or(a, b) => {
            let l = eval(a, env, rand)?;
            if truthy(&l) { l } else { eval(b, env, rand)? }
        }
        Node::Cond(c, a, b) => {
            if truthy(&eval(c, env, rand)?) {
                eval(a, env, rand)?
            } else {
                eval(b, env, rand)?
            }
        }
        Node::Bin(op, a, b) => {
            let l = eval(a, env, rand)?;
            let r = eval(b, env, rand)?;
            match op {
                Bin::Add => {
                    if matches!(l, Value::Str(_)) || matches!(r, Value::Str(_)) {
                        Value::Str(to_str(&l) + &to_str(&r))
                    } else {
                        Value::Num(to_num(&l) + to_num(&r))
                    }
                }
                Bin::Sub => Value::Num(to_num(&l) - to_num(&r)),
                Bin::Mul => Value::Num(to_num(&l) * to_num(&r)),
                Bin::Div => Value::Num(to_num(&l) / to_num(&r)),
                Bin::Rem => Value::Num(to_num(&l) % to_num(&r)),
                Bin::Eq => Value::Bool(loose_eq(&l, &r)),
                Bin::Ne => Value::Bool(!loose_eq(&l, &r)),
                Bin::Seq => Value::Bool(strict_eq(&l, &r)),
                Bin::Sne => Value::Bool(!strict_eq(&l, &r)),
                _ => {
                    use std::cmp::Ordering::{Greater, Less};
                    let ord = if let (Value::Str(s), Value::Str(t)) = (&l, &r) {
                        Some(s.cmp(t))
                    } else {
                        to_num(&l).partial_cmp(&to_num(&r))
                    };
                    Value::Bool(match (op, ord) {
                        (_, None) => false,
                        (Bin::Lt, Some(o)) => o == Less,
                        (Bin::Gt, Some(o)) => o == Greater,
                        (Bin::Le, Some(o)) => o != Greater,
                        (_, Some(o)) => o != Less,
                    })
                }
            }
        }
    })
}

fn math(
    p: &[String],
    args: &[Node],
    env: &dyn Env,
    rand: &mut dyn FnMut() -> f64,
) -> Result<Value, Error> {
    let [_, name] = p else {
        return Err(err("unknown Math function"));
    };
    let mut v = Vec::with_capacity(args.len());
    for a in args {
        v.push(to_num(&eval(a, env, rand)?));
    }
    let one = |f: fn(f64) -> f64| -> Result<Value, Error> {
        Ok(Value::Num(f(v.first().copied().unwrap_or(f64::NAN))))
    };
    match name.as_str() {
        "random" => Ok(Value::Num(rand())),
        "floor" => one(f64::floor),
        "ceil" => one(f64::ceil),
        "round" => one(|x| (x + 0.5).floor()),
        "abs" => one(f64::abs),
        "sqrt" => one(f64::sqrt),
        "sin" => one(f64::sin),
        "cos" => one(f64::cos),
        "pow" => {
            let b = v.first().copied().unwrap_or(f64::NAN);
            let e = v.get(1).copied().unwrap_or(f64::NAN);
            Ok(Value::Num(if e == 0.0 {
                1.0
            } else if b.abs() == 1.0 && e.is_infinite() {
                f64::NAN
            } else {
                b.powf(e)
            }))
        }
        "min" | "max" => {
            let is_min = name == "min";
            let mut acc = if is_min {
                f64::INFINITY
            } else {
                f64::NEG_INFINITY
            };
            for x in v {
                if x.is_nan() || acc.is_nan() {
                    acc = f64::NAN;
                } else if (is_min && x < acc) || (!is_min && x > acc) {
                    acc = x;
                }
            }
            Ok(Value::Num(acc))
        }
        _ => Err(err("unknown Math function")),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    struct E;
    impl Env for E {
        fn get(&self, p: &[&str]) -> Option<Value> {
            match p.join(".").as_str() {
                "mascot.environment.workArea.left" => Some(Value::Num(0.0)),
                "mascot.environment.workArea.width" => Some(Value::Num(1920.0)),
                "mascot.anchor.x" => Some(Value::Num(100.0)),
                "mascot.lookRight" => Some(Value::Bool(true)),
                "mascot.name" => Some(Value::Str("Shimeji".into())),
                "mascot.none" => Some(Value::Null),
                _ => None,
            }
        }
        fn call(&self, p: &[&str], a: &[Value]) -> Option<Value> {
            match p.join(".").as_str() {
                "mascot.environment.floor.isOn" => {
                    Some(Value::Bool(a == [Value::Str("mascot.anchor".into())]))
                }
                "mascot.environment.activeIE.topBorder.isOn" => Some(Value::Bool(false)),
                _ => None,
            }
        }
    }

    fn ev(s: &str) -> Result<Value, Error> {
        compile(s)?.eval(&E, &mut || 0.5)
    }
    fn n(x: f64) -> Result<Value, Error> {
        Ok(Value::Num(x))
    }
    fn st(x: &str) -> Result<Value, Error> {
        Ok(Value::Str(x.into()))
    }
    fn b(x: bool) -> Result<Value, Error> {
        Ok(Value::Bool(x))
    }

    #[test]
    fn table() {
        let cases: Vec<(&str, Result<Value, Error>)> = vec![
            ("250", n(250.0)),
            ("-2.5", n(-2.5)),
            ("true", b(true)),
            ("null", Ok(Value::Null)),
            ("${1+2*3}", n(7.0)),
            ("${(1+2)*3}", n(9.0)),
            ("${10-4-3}", n(3.0)),
            ("${7%3}", n(1.0)),
            ("${-7%3}", n(-1.0)),
            ("${0.1+0.2}", n(0.1 + 0.2)),
            ("${1/0}", n(f64::INFINITY)),
            ("${-1/0}", n(f64::NEG_INFINITY)),
            ("${'a'+1}", st("a1")),
            ("${1+'2'}", st("12")),
            ("${'3'*'4'}", n(12.0)),
            ("${'x'+1.5+true+null}", st("x1.5truenull")),
            ("${1+true}", n(2.0)),
            ("${'a'<'b'}", b(true)),
            ("${2<10}", b(true)),
            ("${'2'<'10'}", b(false)),
            ("${1==='1'}", b(false)),
            ("${1=='1'}", b(true)),
            ("${null==0}", b(false)),
            ("${1!==2}", b(true)),
            ("${0||'x'}", st("x")),
            ("${'a'&&5}", n(5.0)),
            ("${0&&1/0}", n(0.0)),
            ("${''||0}", n(0.0)),
            ("${!0}", b(true)),
            ("${!!'a'}", b(true)),
            ("${!(0/0)}", b(true)),
            ("${1?2:3}", n(2.0)),
            ("${0?2:1?5:6}", n(5.0)),
            ("${mascot.anchor.x+64}", n(164.0)),
            ("${mascot.lookRight ? 1 : -1}", n(1.0)),
            ("${mascot.name+'!'}", st("Shimeji!")),
            ("${mascot.none}", Ok(Value::Null)),
            (
                "#{mascot.environment.floor.isOn(mascot.anchor) || mascot.environment.activeIE.topBorder.isOn(mascot.anchor)}",
                b(true),
            ),
            (
                "#{mascot.environment.activeIE.topBorder.isOn(mascot.anchor)}",
                b(false),
            ),
            (
                "${mascot.environment.workArea.left+64+Math.random()*(mascot.environment.workArea.width-128)}",
                n(64.0 + 0.5 * 1792.0),
            ),
            ("${Math.floor(2.7)}", n(2.0)),
            ("${Math.ceil(2.1)}", n(3.0)),
            ("${Math.round(2.5)}", n(3.0)),
            ("${Math.round(-2.5)}", n(-2.0)),
            ("${Math.abs(-3)}", n(3.0)),
            ("${Math.min(3,1,2)}", n(1.0)),
            ("${Math.max(3,1,2)}", n(3.0)),
            ("${Math.max()}", n(f64::NEG_INFINITY)),
            ("${Math.sqrt(16)}", n(4.0)),
            ("${Math.pow(2,10)}", n(1024.0)),
            ("${Math.sin(0)}", n(0.0)),
            ("${Math.cos(0)}", n(1.0)),
            ("${Math.PI}", n(std::f64::consts::PI)),
            ("${Math.random()}", n(0.5)),
            ("${'a\\'b'}", st("a'b")),
        ];
        for (src, want) in cases {
            assert_eq!(ev(src), want, "{src}");
        }
    }

    #[test]
    fn nan_and_formatting() {
        assert!(matches!(ev("${'abc'*2}"), Ok(Value::Num(x)) if x.is_nan()));
        assert_eq!(ev("${'' + (0/0)}"), st("NaN"));
        assert_eq!(ev("${'' + 1/0}"), st("Infinity"));
        assert_eq!(ev("${'' + 0.1+0.2}"), st("0.10.2"));
        assert_eq!(ev("${'' + (0.1+0.2)}"), st("0.30000000000000004"));
        assert_eq!(ev("${'' + 1e21}"), st("1e+21"));
        assert_eq!(ev("${'' + -0}"), st("0"));
    }

    #[test]
    fn short_circuit_skips_errors() {
        assert_eq!(ev("${1 || nope.x}"), n(1.0));
        assert_eq!(ev("${0 && nope.x}"), n(0.0));
        assert_eq!(ev("${1 ? 2 : nope.x}"), n(2.0));
    }

    #[test]
    fn dynamic_and_source() {
        assert!(is_dynamic(" #{1}"));
        assert!(!is_dynamic("${1}"));
        assert!(!is_dynamic("5"));
        assert_eq!(compile("${ 1 + 2 }").unwrap().source(), "1 + 2");
    }

    #[test]
    fn rejects() {
        for s in [
            "",
            "${}",
            "${1+}",
            "${1 2}",
            "${x=1}",
            "${x==}",
            "${a[0]}",
            "${f(}",
            "${(1}",
            "${1)}",
            "${1;2}",
            "${unknown.thing}",
            "${Math.nope(1)}",
            "${Math.random}",
            "${Math.PI()}",
            "${function(){}}",
            "${()=>1}",
            "${while(1){}}",
            "${'abc}",
            "${1 ? 2}",
            "${a.}",
            "${1 & 2}",
            "${++x}",
            "${1.2.3}",
            "${3x}",
            "${'a'.length}",
            "${#}",
            "${unknown.f(1)}",
            "${mascot.anchor.x",
            "Stand",
            "${mascot.environment.nothing()}",
            "${",
            "#{",
        ] {
            assert!(ev(s).is_err(), "should reject {s:?}");
        }
    }

    #[test]
    fn limits() {
        let ok = format!("${{{}1{}}}", "(".repeat(30), ")".repeat(30));
        assert_eq!(ev(&ok), n(1.0));
        let deep = format!("${{{}1{}}}", "(".repeat(200), ")".repeat(200));
        assert!(compile(&deep).is_err());
        let deep = format!("${{{}1}}", "-".repeat(200));
        assert!(compile(&deep).is_err());
        let long = format!("${{{}1}}", "1+".repeat(3000));
        assert!(compile(&long).is_err());
        let big = format!("${{{}1}}", "1+".repeat(200));
        assert_eq!(ev(&big), n(201.0));
        let chain = format!("${{{}1}}", "1+".repeat(1500));
        assert!(compile(&chain).is_err());
    }

    #[test]
    fn garbage_never_panics() {
        let mut r = fastrand::Rng::with_seed(0xC0FFEE);
        let alphabet: Vec<char> =
            "0123456789.+-*/%!<>=&|?:(),'\" \\abMath.randomx$#{}\u{e9}\u{1F600}"
                .chars()
                .collect();
        for _ in 0..20000 {
            let len = r.usize(0..40);
            let s: String = (0..len)
                .map(|_| alphabet[r.usize(0..alphabet.len())])
                .collect();
            let _ = ev(&s);
            let _ = ev(&format!("${{{s}}}"));
        }
        for _ in 0..2000 {
            let s: String = (0..r.usize(0..200))
                .map(|_| char::from_u32(r.u32(0..0x3000)).unwrap_or('x'))
                .collect();
            let _ = compile(&s);
        }
    }
}
