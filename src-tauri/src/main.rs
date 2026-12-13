// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    if std::env::args().nth(1).as_deref() == Some("--worker") {
        std::process::exit(whistle_dictation_app_lib::run_worker());
    }
    whistle_dictation_app_lib::run()
}
