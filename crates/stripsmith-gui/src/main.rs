//! `stripsmith-gui [TEMPLATE]`: label editor window.

// Release builds on Windows link as GUI programs, so starting the editor
// opens no console window; stdout and stderr then go nowhere, and
// `report` shows messages in a dialog instead.
#![cfg_attr(all(windows, not(debug_assertions)), windows_subsystem = "windows")]

use std::path::PathBuf;
use std::process::ExitCode;

use stripsmith_gui::{AppOptions, run};

const USAGE: &str = "usage: stripsmith-gui [TEMPLATE]\n\n\
TEMPLATE  .strip bundle, bundle directory or .json template to open\n\n\
Environment: STRIPSMITH_RENDERER=glow|wgpu selects the renderer\n(default: wgpu on Windows and macOS, glow elsewhere).";

/// Prints `text` to stdout (`error == false`) or stderr. Windows release
/// builds have no console, so they show it in a message box as well.
fn report(text: &str, error: bool) {
    if error {
        eprintln!("{text}");
    } else {
        println!("{text}");
    }
    #[cfg(all(windows, not(debug_assertions)))]
    {
        let level = if error {
            rfd::MessageLevel::Error
        } else {
            rfd::MessageLevel::Info
        };
        rfd::MessageDialog::new()
            .set_title("stripsmith")
            .set_description(text)
            .set_level(level)
            .show();
    }
}

fn main() -> ExitCode {
    let mut path = None;
    for arg in std::env::args_os().skip(1) {
        match arg.to_str() {
            Some("-h" | "--help") => {
                report(USAGE, false);
                return ExitCode::SUCCESS;
            }
            Some(s) if s.starts_with('-') => {
                report(
                    &format!("[usage error]: Unknown option `{s}`\n\n{USAGE}"),
                    true,
                );
                return ExitCode::from(2);
            }
            _ if path.is_some() => {
                report(
                    &format!("[usage error]: Expected at most one template path\n\n{USAGE}"),
                    true,
                );
                return ExitCode::from(2);
            }
            _ => path = Some(PathBuf::from(arg)),
        }
    }
    match run(AppOptions {
        path,
        printers: true,
        sheet_presets: Some(stripsmith_app::presets_path()),
        ..AppOptions::default()
    }) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            report(&e, true);
            ExitCode::FAILURE
        }
    }
}
