// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

fn main() {
    #[cfg(windows)]
    if std::env::args().any(|a| a == "--service") {
        let _ = kage_vpn_lib::run_service();
        return;
    }
    kage_vpn_lib::run()
}
