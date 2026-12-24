// Prevents additional console window on Windows in release, DO NOT REMOVE!!
#![cfg_attr(target_os = "windows", windows_subsystem = "windows")]

fn main() {
    if barqbeam_desktop_lib::is_native_messaging_invocation() {
        barqbeam_desktop_lib::run_native_host_cli();
    }
    barqbeam_desktop_lib::run()
}
