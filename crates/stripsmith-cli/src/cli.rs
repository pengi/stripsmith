//! Argument definitions.

use std::path::PathBuf;

use clap::{Args, Parser, Subcommand};

#[derive(Debug, Parser)]
#[command(
    name = "stripsmith",
    version,
    about = "Label designer for Brother P-touch printers"
)]
pub struct Cli {
    /// Skips installed fonts; only embedded and `--font-dir` fonts resolve.
    #[arg(long, global = true)]
    pub no_system_fonts: bool,
    /// Adds the `.ttf`, `.otf` and `.ttc` files of a directory (repeatable).
    #[arg(long, global = true, value_name = "DIR")]
    pub font_dir: Vec<PathBuf>,
    #[command(subcommand)]
    pub command: Cmd,
}

#[derive(Debug, Subcommand)]
pub enum Cmd {
    /// Renders PNG previews of a template.
    Preview(PreviewArgs),
    /// Validates a template, its assets and its data rows.
    Validate(ValidateArgs),
    /// Prints a JSON Schema.
    Schema {
        #[arg(value_enum)]
        kind: SchemaKind,
    },
    /// Lists font families and faces.
    Fonts {
        /// Shows only families containing TEXT, ignoring case.
        #[arg(long, value_name = "TEXT")]
        search: Option<String>,
    },
    /// Writes an empty template bundle.
    New(NewArgs),
}

#[derive(Debug, Clone, Copy, clap::ValueEnum)]
pub enum SchemaKind {
    Template,
    Command,
}

/// Template and data selection shared by `preview` and `validate`.
#[derive(Debug, Args)]
pub struct Input {
    /// `.strip` file, bundle directory or bare `.json` template.
    pub template: PathBuf,
    /// CSV (header row = field names) or JSON (array of objects, or one object).
    #[arg(long, value_name = "FILE")]
    pub data: Option<PathBuf>,
    /// Printer profile id; overrides the template's `device`.
    #[arg(long, value_name = "ID")]
    pub device: Option<String>,
}

#[derive(Debug, Args)]
pub struct PreviewArgs {
    #[command(flatten)]
    pub input: Input,
    /// Overrides a field value (repeatable).
    #[arg(short, long = "set", value_name = "FIELD=VALUE")]
    pub set: Vec<String>,
    /// Renders only this 1-based data row.
    #[arg(long, value_name = "N")]
    pub row: Option<usize>,
    /// Output PNG; `{n}` stands for the 1-based row number.
    #[arg(short, long, value_name = "PATH")]
    pub output: Option<String>,
    /// Preview pixels per printer dot.
    #[arg(long, default_value_t = 4, value_name = "N")]
    pub scale: u32,
    /// Outlines the printable area and marks the margins.
    #[arg(long)]
    pub overlays: bool,
}

#[derive(Debug, Args)]
pub struct ValidateArgs {
    #[command(flatten)]
    pub input: Input,
    /// Checks against a loaded tape of this width.
    #[arg(long, value_name = "MM")]
    pub tape_width: Option<f64>,
    /// Media of the loaded tape (e.g. `laminated`).
    #[arg(long, value_name = "KIND")]
    pub media: Option<String>,
    /// Tape colour of the loaded tape (e.g. `white`).
    #[arg(long, value_name = "C")]
    pub tape_color: Option<String>,
    /// Text colour of the loaded tape (e.g. `black`).
    #[arg(long, value_name = "C")]
    pub text_color: Option<String>,
}

#[derive(Debug, Args)]
pub struct NewArgs {
    /// Output path: a `.strip` ZIP if it ends in `.strip`, else a directory.
    pub path: PathBuf,
    /// Tape width in mm.
    #[arg(long, default_value_t = 12.0, value_name = "MM")]
    pub tape_width: f64,
    /// Template name; defaults to the file name stem.
    #[arg(long)]
    pub name: Option<String>,
}
