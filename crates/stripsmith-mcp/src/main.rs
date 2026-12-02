//! `stripsmith-mcp`: MCP server on stdio.

use std::path::PathBuf;
use std::process::ExitCode;
use std::sync::{Arc, Mutex};

use stripsmith_app::{Workspace, WorkspaceOptions};
use stripsmith_mcp::{ServerOptions, serve_stdio, server};

const USAGE: &str = "\
Usage: stripsmith-mcp [--allow-print] [--printer NAME|URI] [--root DIR]

  --allow-print      Register the printer tools (they consume tape).
  --printer NAME|URI Default printer of the printer tools.
  --root DIR         Restrict file paths of the tools to DIR.";

fn parse_args() -> Result<Option<ServerOptions>, String> {
    let mut options = ServerOptions::default();
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        let (flag, inline) = match arg.split_once('=') {
            Some((f, v)) => (f.to_owned(), Some(v.to_owned())),
            None => (arg, None),
        };
        let mut value = |name: &str| {
            inline
                .clone()
                .or_else(|| args.next())
                .ok_or_else(|| format!("[usage error]: Missing value for `{name}`"))
        };
        match flag.as_str() {
            "--allow-print" => options.allow_print = true,
            "--printer" => options.printer = Some(value("--printer")?),
            "--root" => options.root = Some(PathBuf::from(value("--root")?)),
            "-h" | "--help" => return Ok(None),
            _ => return Err(format!("[usage error]: Unknown argument `{flag}`")),
        }
    }
    Ok(Some(options))
}

#[tokio::main]
async fn main() -> ExitCode {
    let options = match parse_args() {
        Ok(Some(o)) => o,
        Ok(None) => {
            println!("{USAGE}");
            return ExitCode::SUCCESS;
        }
        Err(e) => {
            eprintln!("{e}\n{USAGE}");
            return ExitCode::from(2);
        }
    };
    let result = match Workspace::new(WorkspaceOptions::default()) {
        Ok(ws) => serve_stdio(server(Arc::new(Mutex::new(ws)), options)).await,
        Err(e) => Err(e.to_string()),
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("{e}");
            ExitCode::FAILURE
        }
    }
}
