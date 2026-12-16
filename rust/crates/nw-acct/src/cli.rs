//! argparse-shaped parser for aiacct.py:1257-1310 (build_parser).
//! ponytail: help layout approximates argparse (no terminal-width wrapping);
//! texts and exit codes (0 help / 2 error) match. Swap for clap if wrapping matters.

use std::collections::{HashMap, HashSet};
use std::io::Write;

const VERBS: &str = "{list,show,add,remove,rename,import,usage,providers,doctor,repair}";

struct Verb {
    name: &'static str,
    help: &'static str,
    /// (metavar, help) positionals.
    pos: &'static [(&'static str, &'static str)],
    /// (long, short, value metavar or "", help)
    opts: &'static [(&'static str, &'static str, &'static str, &'static str)],
}

const VID: &str = "full id or any unique prefix";
const VERBS_T: &[Verb] = &[
    Verb {
        name: "list",
        help: "show every registered account",
        pos: &[],
        opts: &[
            ("full-ids", "", "", "print untruncated account ids"),
            (
                "provider",
                "",
                "PROVIDER",
                "only show one provider's accounts",
            ),
            (
                "json",
                "",
                "",
                "machine-readable output (credential omitted)",
            ),
            (
                "watch",
                "",
                "SECONDS",
                "re-render every SECONDS until Ctrl-C",
            ),
        ],
    },
    Verb {
        name: "show",
        help: "detail for one account",
        pos: &[("account_id", VID)],
        opts: &[],
    },
    Verb {
        name: "add",
        help: "register an account from a credential file",
        pos: &[("provider", ""), ("label", "")],
        opts: &[(
            "from-file",
            "",
            "PATH",
            "path to a credential file written by the vendor CLI",
        )],
    },
    Verb {
        name: "remove",
        help: "unregister an account",
        pos: &[("account_id", VID)],
        opts: &[("yes", "y", "", "skip the confirmation prompt (for scripts)")],
    },
    Verb {
        name: "rename",
        help: "change an account's label",
        pos: &[("account_id", VID), ("NEW_LABEL", "")],
        opts: &[],
    },
    Verb {
        name: "import",
        help: "register logins the CLIs already have",
        pos: &[],
        opts: &[],
    },
    Verb {
        name: "usage",
        help: "fetch one account's quota (touches the network)",
        pos: &[("account_id", VID)],
        opts: &[],
    },
    Verb {
        name: "providers",
        help: "list every known vendor",
        pos: &[],
        opts: &[("hints", "", "", "also print each vendor's login hint")],
    },
    Verb {
        name: "doctor",
        help: "diagnose the vault and CLI logins",
        pos: &[],
        opts: &[],
    },
    Verb {
        name: "repair",
        help: "fix what doctor found, asking before each step",
        pos: &[],
        opts: &[(
            "yes",
            "y",
            "",
            "skip every confirmation prompt (for scripts)",
        )],
    },
];

pub struct Parsed {
    pub cmd: String,
    pos: Vec<String>,
    vals: HashMap<&'static str, String>,
    flags: HashSet<&'static str>,
    watch: Option<f64>,
}

impl Parsed {
    pub fn pos(&self, i: usize) -> &str {
        self.pos.get(i).map_or("", String::as_str)
    }
    pub fn val(&self, k: &str) -> Option<&str> {
        self.vals.get(k).map(String::as_str)
    }
    pub fn flag(&self, k: &str) -> bool {
        self.flags.contains(k)
    }
    pub fn float(&self, k: &str) -> Option<f64> {
        if k == "watch" { self.watch } else { None }
    }
}

fn top_usage() -> String {
    format!("usage: aiacct [-h] {VERBS} ...")
}

fn top_help() -> String {
    let mut s = format!(
        "{}\n\nInspect and repair the AI subscription account vault from a terminal, without the widget running.\n\npositional arguments:\n  {VERBS}\n",
        top_usage()
    );
    for v in VERBS_T {
        s.push_str(&format!("    {:<19} {}\n", v.name, v.help));
    }
    s.push_str("\noptions:\n  -h, --help            show this help message and exit\n\nNo command in this tool ever prints a credential value.");
    s
}

fn verb_usage(v: &Verb) -> String {
    let mut s = format!("usage: aiacct {} [-h]", v.name);
    for (l, sh, m, _) in v.opts {
        let flag = if sh.is_empty() {
            format!("--{l}")
        } else {
            format!("-{sh}")
        };
        if m.is_empty() {
            s.push_str(&format!(" [{flag}]"));
        } else {
            s.push_str(&format!(" [--{l} {m}]"));
        }
    }
    for (p, _) in v.pos {
        s.push_str(&format!(" {p}"));
    }
    s
}

fn verb_help(v: &Verb) -> String {
    let mut s = format!("{}\n\n", verb_usage(v));
    if !v.pos.is_empty() {
        s.push_str("positional arguments:\n");
        for (p, h) in v.pos {
            s.push_str(
                format!(
                    "  {p:<21}{h}
"
                )
                .trim_end(),
            );
            s.push('\n');
        }
        s.push('\n');
    }
    s.push_str("options:\n  -h, --help            show this help message and exit\n");
    for (l, sh, m, h) in v.opts {
        let left = match (sh.is_empty(), m.is_empty()) {
            (true, true) => format!("--{l}"),
            (true, false) => format!("--{l} {m}"),
            (false, _) => format!("-{sh}, --{l}"),
        };
        s.push_str(&format!("  {left:<21} {h}\n"));
    }
    s.trim_end().to_string()
}

pub fn parse(args: &[String], out: &mut dyn Write, err: &mut dyn Write) -> Result<Parsed, i32> {
    let mut a = args.iter();
    let first = match a.next() {
        None => {
            let _ = writeln!(out, "{}", top_help());
            return Err(2);
        }
        Some(x) if x == "-h" || x == "--help" => {
            let _ = writeln!(out, "{}", top_help());
            return Err(0);
        }
        Some(x) => x,
    };
    let Some(v) = VERBS_T.iter().find(|v| v.name == first) else {
        let _ = writeln!(
            err,
            "{}\naiacct: error: argument command: invalid choice: '{first}' (choose from list, show, add, remove, rename, import, usage, providers, doctor, repair)",
            top_usage()
        );
        return Err(2);
    };
    let mut p = Parsed {
        cmd: v.name.to_string(),
        pos: vec![],
        vals: HashMap::new(),
        flags: HashSet::new(),
        watch: None,
    };
    let bad = |err: &mut dyn Write, m: String| {
        let _ = writeln!(err, "{}\naiacct {}: error: {m}", verb_usage(v), v.name);
        Err(2)
    };
    let mut rest: Vec<&String> = a.collect();
    rest.reverse();
    let mut only_pos = false;
    while let Some(x) = rest.pop() {
        if !only_pos && x == "--" {
            only_pos = true;
        } else if !only_pos && (x == "-h" || x == "--help") {
            let _ = writeln!(out, "{}", verb_help(v));
            return Err(0);
        } else if !only_pos && x.starts_with('-') && x.len() > 1 {
            let (name, inline) = match x.split_once('=') {
                Some((n, val)) if n.starts_with("--") => (n.to_string(), Some(val.to_string())),
                _ => (x.clone(), None),
            };
            let Some(o) = v.opts.iter().find(|(l, sh, _, _)| {
                name == format!("--{l}") || (!sh.is_empty() && name == format!("-{sh}"))
            }) else {
                return bad(err, format!("unrecognized arguments: {x}"));
            };
            if o.2.is_empty() {
                p.flags.insert(o.0);
            } else {
                let Some(val) = inline.or_else(|| rest.pop().cloned()) else {
                    return bad(err, format!("argument --{}: expected one argument", o.0));
                };
                if o.0 == "watch" {
                    match val.trim().parse::<f64>() {
                        Ok(f) => p.watch = Some(f),
                        Err(_) => {
                            return bad(
                                err,
                                format!("argument --watch: invalid float value: '{val}'"),
                            );
                        }
                    }
                }
                p.vals.insert(o.0, val);
            }
        } else {
            p.pos.push(x.clone());
        }
    }
    if p.pos.len() < v.pos.len() {
        let missing: Vec<&str> = v.pos[p.pos.len()..].iter().map(|(n, _)| *n).collect();
        return bad(
            err,
            format!(
                "the following arguments are required: {}",
                missing.join(", ")
            ),
        );
    }
    if p.pos.len() > v.pos.len() {
        return bad(
            err,
            format!("unrecognized arguments: {}", p.pos[v.pos.len()..].join(" ")),
        );
    }
    Ok(p)
}
