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
