#![cfg_attr(not(debug_assertions), windows_subsystem = "windows")]

mod model;
mod worker;

#[cfg(windows)]
mod win32;

use std::path::PathBuf;
use std::process::ExitCode;

use mcp_hub_core::default_data_root;

fn main() -> ExitCode {
    let mut args = std::env::args().skip(1);
    let mut data_root = default_data_root();
    while let Some(argument) = args.next() {
        match argument.as_str() {
            "--version" | "-V" => {
                println!("mcp-hub-tray {}", env!("CARGO_PKG_VERSION"));
                return ExitCode::SUCCESS;
            }
            "--help" | "-h" => {
                print_help();
                return ExitCode::SUCCESS;
            }
            "--data-root" => {
                let Some(path) = args.next() else {
                    eprintln!("mcp-hub-tray: --data-root requires a path");
                    return ExitCode::from(2);
                };
                data_root = PathBuf::from(path);
            }
            other => {
                eprintln!("mcp-hub-tray: unknown argument {other}");
                print_help();
                return ExitCode::from(2);
            }
        }
    }

    #[cfg(windows)]
    {
        if let Err(error) = win32::run(data_root) {
            eprintln!("mcp-hub-tray: {error}");
            return ExitCode::FAILURE;
        }
        ExitCode::SUCCESS
    }
    #[cfg(not(windows))]
    {
        let _ = data_root;
        eprintln!("mcp-hub-tray: the tray interface is supported on Windows only");
        ExitCode::FAILURE
    }
}

fn print_help() {
    println!(
        "mcp-hub-tray {}\n\n\
         Native Windows tray status and approval surface for mcp-hub.\n\n\
         USAGE:\n    mcp-hub-tray [--data-root <path>]\n\n\
         OPTIONS:\n    --data-root <path>    Override the daemon data root\n    --version             Print the version\n    --help                Print this help",
        env!("CARGO_PKG_VERSION")
    );
}
