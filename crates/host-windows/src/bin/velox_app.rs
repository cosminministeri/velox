#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]
#![cfg_attr(all(windows, debug_assertions), windows_subsystem = "windows")]

use std::ffi::OsString;
use std::process::ExitCode;

fn main() -> ExitCode {
    let raw_args: Vec<OsString> = std::env::args_os().skip(1).collect();
    let portable_flag = raw_args.iter().any(|a| a.to_str() == Some("--portable"));
    velox_host_windows::service::init_portable_mode(portable_flag);
    if let Some(code) = velox_host_windows::try_handle_explorer_cli_action(&raw_args) {
        return code;
    }
    velox_host_windows::run_gui_app()
}
