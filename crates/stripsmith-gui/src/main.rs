//! `stripsmith-gui [TEMPLATE]`: label editor window.

use std::path::PathBuf;
use std::process::ExitCode;

use stripsmith_gui::{AppOptions, run};

const USAGE: &str = "usage: stripsmith-gui [TEMPLATE]\n\n\
TEMPLATE  .strip bundle, bundle directory or .json template to open\n\n\
Environment: STRIPSMITH_RENDERER=glow|wgpu selects the renderer\n(default: wgpu on macOS, glow elsewhere).";

fn main() -> ExitCode {
    let mut path = None;
    for arg in std::env::args_os().skip(1) {
        match arg.to_str() {
            Some("-h" | "--help") => {
                println!("{USAGE}");
                return ExitCode::SUCCESS;
            }
            Some(s) if s.starts_with('-') => {
                eprintln!("[usage error]: Unknown option `{s}`\n\n{USAGE}");
                return ExitCode::from(2);
            }
            _ if path.is_some() => {
                eprintln!("[usage error]: Expected at most one template path\n\n{USAGE}");
                return ExitCode::from(2);
            }
            _ => path = Some(PathBuf::from(arg)),
        }
    }
    match run(AppOptions {
        path,
        printers: true,
        ..AppOptions::default()
    }) {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
