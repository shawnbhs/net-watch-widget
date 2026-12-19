//! net-watch: the Rust/GPUI Net Watch widget binary.

mod app;
mod cli;
mod logger;
mod overlay;
mod plan;

use cli::Route;

fn main() {
    // Velopack hook first: install/uninstall/update callbacks exit here.
    nw_updater::run_startup_hook();
    let args: Vec<String> = std::env::args().collect();
    match cli::route(args) {
        Err(e) => e.exit(),
        Ok(Route::Acct(a)) => std::process::exit(nw_acct::run(a)),
        Ok(Route::Migrate(a)) => std::process::exit(nw_migrate::run_cli(&a)),
        Ok(Route::Pets(a)) => {
            let cfg = nw_core::Config::load_default();
            match nw_petmaker::run_cli(&cfg, &a) {
                Ok(out) => {
                    println!("{out}");
                    std::process::exit(0)
                }
                Err(e) => {
                    eprintln!("{e}");
                    std::process::exit(1)
                }
            }
        }
        Ok(Route::ShimejiCheck(a)) => {
            let Some(dir) = a.first() else {
                eprintln!("usage: net-watch shimeji-check PACKDIR");
                std::process::exit(2)
            };
            match nw_shimeji::Pack::load(std::path::Path::new(dir)) {
                Ok(p) => {
                    for c in &p.characters {
                        println!(
                            "{}: {} actions, {} behaviors",
                            c.name,
                            c.actions.len(),
                            c.behaviors.len()
                        );
                    }
                    std::process::exit(0)
                }
                Err(e) => {
                    eprintln!("{e}");
                    std::process::exit(1)
                }
            }
        }
        Ok(Route::Widget(run)) => {
            let mut waiter = None;
            let mut _guard = None;
            if !run.fake() {
                let cfg = nw_core::Config::load_default();
                let name = "net-watch-widget";
                match nw_winshell::instance::acquire(name) {
                    nw_winshell::instance::Instance::Second => {
                        nw_winshell::instance::signal_show(name);
                        return;
                    }
                    nw_winshell::instance::Instance::First(g) => {
                        waiter = g.waiter();
                        _guard = Some(g);
                    }
                }
                let _ = nw_winshell::autostart::RunEntry::run().repoint_self();
                let dir = nw_core::app_data_dir(&cfg);
                let _ = std::fs::create_dir_all(&dir);
                logger::install(
                    nw_shelllogic::daylog::DayLog::new(
                        dir.join("logs"),
                        None,
                        Box::new(nw_shelllogic::daylog::system_local_now),
                    ),
                    false,
                );
            }
            app::run(run, waiter);
        }
    }
}
