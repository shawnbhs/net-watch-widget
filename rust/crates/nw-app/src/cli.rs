//! Command line (F4 §9, F8 §6). `net-watch acct <verb> ...` is routed BEFORE
//! clap so the account tool never opens GPUI and keeps aiacct.py's own
//! argument grammar (nw-acct parses it).

use std::path::PathBuf;

use clap::Parser;

/// Widget flags. No args = the widget.
#[derive(Parser, Debug, Clone, Default, PartialEq)]
#[command(name = "net-watch", about = "Net Watch desktop widget")]
pub struct Opts {
    /// Autostart launch: start without stealing focus.
    #[arg(long)]
    pub hidden: bool,
    /// Fake engine (nw-host fixture messages), for tests and screenshots.
    #[arg(long)]
    pub fake: bool,
    /// Render `--scenario` into the real window, capture it to this PNG
    /// (+ `<png>.ok`), then quit. Implies `--fake`.
    #[arg(long, value_name = "PNG")]
    pub shot: Option<PathBuf>,
    /// nw-ui-state fixture name (default `full`).
    #[arg(long, value_name = "NAME")]
    pub scenario: Option<String>,
    /// Open, run 3 s on the fake engine, write
    /// `%TEMP%/net-watch-smoke-ok.txt`, quit.
    #[arg(long)]
    pub smoke: bool,
}

/// What `main` does.
#[derive(Debug, Clone, PartialEq)]
pub enum Route {
    /// `acct <args...>`: run nw-acct, exit with its code, no window.
    Acct(Vec<String>),
    /// `migrate <args...>`: nw-migrate CLI.
    Migrate(Vec<String>),
    /// `pets <args...>`: nw-petmaker CLI.
    Pets(Vec<String>),
    /// `shimeji-check PACKDIR`.
    ShimejiCheck(Vec<String>),
    Widget(Run),
}

/// The resolved run mode of the widget.
#[derive(Debug, Clone, PartialEq)]
pub enum Run {
    Normal { fake: bool, hidden: bool },
    Shot { png: PathBuf, scenario: String },
    Smoke,
}

impl Run {
    /// Fake engine / scratch data dir (never the real `%APPDATA%`).
    pub fn fake(&self) -> bool {
        !matches!(self, Run::Normal { fake: false, .. })
    }
}

pub const DEFAULT_SCENARIO: &str = "full";

/// `args` is the full argv (program name first).
pub fn route(args: Vec<String>) -> Result<Route, clap::Error> {
    if args.get(1).map(String::as_str) == Some("acct") {
        return Ok(Route::Acct(args.into_iter().skip(2).collect()));
    }
    let rest = || args.iter().skip(2).cloned().collect::<Vec<_>>();
    match args.get(1).map(String::as_str) {
        Some("migrate") => return Ok(Route::Migrate(rest())),
        Some("pets") => return Ok(Route::Pets(rest())),
        Some("shimeji-check") => return Ok(Route::ShimejiCheck(rest())),
        _ => {}
    }
    let o = Opts::try_parse_from(args)?;
    Ok(Route::Widget(resolve(o)))
}

fn resolve(o: Opts) -> Run {
    if let Some(png) = o.shot {
        return Run::Shot {
            png,
            scenario: o.scenario.unwrap_or_else(|| DEFAULT_SCENARIO.into()),
        };
    }
    if o.smoke {
        return Run::Smoke;
    }
    Run::Normal {
        fake: o.fake,
        hidden: o.hidden,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn r(a: &[&str]) -> Route {
        let mut v = vec!["net-watch".to_string()];
        v.extend(a.iter().map(|s| s.to_string()));
        route(v).expect("parse")
    }

    #[test]
    fn no_args_is_the_widget() {
        assert_eq!(
            r(&[]),
            Route::Widget(Run::Normal {
                fake: false,
                hidden: false
            })
        );
        assert!(
            !Run::Normal {
                fake: false,
                hidden: true
            }
            .fake()
        );
    }

    #[test]
    fn acct_passes_everything_through_untouched() {
        assert_eq!(
            r(&["acct", "list", "--json", "--hidden"]),
            Route::Acct(vec!["list".into(), "--json".into(), "--hidden".into()])
        );
        assert_eq!(r(&["acct"]), Route::Acct(vec![]));
    }

    #[test]
    fn library_subcommands_route() {
        assert_eq!(
            r(&["migrate", "apply", "--yes"]),
            Route::Migrate(vec!["apply".into(), "--yes".into()])
        );
        assert_eq!(r(&["pets", "list"]), Route::Pets(vec!["list".into()]));
        assert_eq!(
            r(&["shimeji-check", "dir"]),
            Route::ShimejiCheck(vec!["dir".into()])
        );
    }

    #[test]
    fn flags() {
        assert_eq!(
            r(&["--hidden"]),
            Route::Widget(Run::Normal {
                fake: false,
                hidden: true
            })
        );
        let fake = r(&["--fake"]);
        assert_eq!(
            fake,
            Route::Widget(Run::Normal {
                fake: true,
                hidden: false
            })
        );
        assert_eq!(r(&["--smoke"]), Route::Widget(Run::Smoke));
        assert!(Run::Smoke.fake());
    }

    #[test]
    fn shot_defaults_scenario_and_is_fake() {
        let Route::Widget(run) = r(&["--fake", "--shot", "a.png"]) else {
            panic!()
        };
        assert_eq!(
            run,
            Run::Shot {
                png: "a.png".into(),
                scenario: "full".into()
            }
        );
        assert!(run.fake());
        assert_eq!(
            r(&["--scenario", "mini_top", "--shot", "b.png"]),
            Route::Widget(Run::Shot {
                png: "b.png".into(),
                scenario: "mini_top".into()
            })
        );
    }

    #[test]
    fn unknown_flag_is_an_error() {
        assert!(route(vec!["net-watch".into(), "--nope".into()]).is_err());
        assert!(route(vec!["net-watch".into(), "--shot".into()]).is_err());
    }
}
