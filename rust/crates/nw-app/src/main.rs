//! net-watch: the Rust/GPUI Net Watch widget binary.
// GUI subsystem: no console window next to the widget. CLI routes re-attach
// to the parent terminal (`attach_parent_console`) so their output still shows.
#![cfg_attr(windows, windows_subsystem = "windows")]

mod app;
mod cli;
mod logger;
mod overlay;
mod plan;
mod tip;

use cli::Route;

fn main() {
    // Velopack hook first: install/uninstall/update callbacks exit here.
    nw_updater::run_startup_hook(|| {
        let _ = nw_winshell::autostart::RunEntry::run().remove();
    });
    let args: Vec<String> = std::env::args().collect();
    let route = cli::route(args);
    if !matches!(route, Ok(Route::Widget(_))) {
        attach_parent_console();
    }
    match route {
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
                let dir = nw_core::app_data_dir(&cfg);
                let _ = std::fs::create_dir_all(&dir);
                // Update.exe launches us with cwd = current\; every child we
                // spawn inherits it and a survivor blocks the next apply.
                let _ = std::env::set_current_dir(&dir);
                // Installed builds start with the OS once (marker = done, so a
                // user who later turns it off in the OS stays off).
                let autostart = nw_winshell::autostart::RunEntry::run();
                if nw_updater::is_installed() {
                    let _ = autostart.enable_once(&dir.join(AUTOSTART_MARKER));
                }
                let _ = autostart.repoint_self();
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

/// Data-dir marker: autostart was set up once for this install.
const AUTOSTART_MARKER: &str = "autostart.init";

/// Windows GUI-subsystem exe started from a terminal: write CLI output there.
fn attach_parent_console() {
    #[cfg(windows)]
    {
        use windows::Win32::System::Console::{ATTACH_PARENT_PROCESS, AttachConsole};
        // SAFETY: plain call; fails harmlessly when there is no parent console.
        let _ = unsafe { AttachConsole(ATTACH_PARENT_PROCESS) };
    }
}
