#![cfg_attr(
    all(target_os = "windows", not(debug_assertions)),
    windows_subsystem = "windows"
)]

mod audio;
mod clipboard;
#[allow(dead_code)]
mod compare;
mod details;
mod drag_out;
mod fs;
mod index;
#[allow(dead_code)]
mod library;
mod ops;
#[allow(dead_code)]
mod preview;
#[allow(dead_code)]
mod remote;
mod search;
// Not wired to the UI yet.
mod selection;
mod settings;
mod shell;
#[allow(dead_code)]
mod system;
mod terminal;
mod undo;
mod winui;

use std::path::PathBuf;

use windows_reactor::App;

fn main() {
    match system::logging::default_path().and_then(|path| system::logging::init(&path)) {
        Ok(()) => {
            let _ = system::logging::log(system::logging::Level::Info, "app started");
        }
        Err(error) => eprintln!("Cannot open the log file: {error}"),
    }
    if let Some(path) = system::elevation::elevated_job_path(std::env::args().skip(1)) {
        let code = match system::job::run_and_log(&path) {
            Ok(()) => 0,
            Err(_) => 1,
        };
        std::process::exit(code);
    }

    // A folder given on the command line wins over the saved start folder.
    let start = std::env::args_os()
        .nth(1)
        .map(PathBuf::from)
        .and_then(|path| fs::existing_folders(vec![path], fs::STARTUP_WAIT).pop());
    if let Err(error) = App::run_component::<winui::FileManager>(start) {
        eprintln!("Cannot start the window: {error}");
        std::process::exit(1);
    }
}
