//! `stripsmith` command line: preview, validate, schema, fonts, new, printer
//! configuration and the print commands (start, print, finish, auto,
//! reference-sheet).
//!
//! Exit codes: 0 success, 1 validation errors or tape and paper refusals, 2
//! usage, I/O, configuration, session and printer errors.

mod cli;
mod printing;
mod run;

use std::process::ExitCode;

use clap::Parser;

fn main() -> ExitCode {
    let args = match cli::Cli::try_parse() {
        Ok(a) => a,
        Err(e) => {
            // clap prints help and version to stdout with exit code 0.
            let code = if e.use_stderr() { 2 } else { 0 };
            let _ = e.print();
            return ExitCode::from(code);
        }
    };
    match run::run(args) {
        Ok(true) => ExitCode::SUCCESS,
        Ok(false) => ExitCode::from(1),
        Err(e) => {
            eprintln!("{e}");
            if let Some(url) = e.issue_url() {
                eprintln!("Request support for this model: {url}");
            }
            ExitCode::from(if e.is_refusal() { 1 } else { 2 })
        }
    }
}
