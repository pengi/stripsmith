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
    /// Printer: a name from the configuration, or a URI (`tcp://host`).
    /// Defaults to `default_printer` of the configuration.
    #[arg(long, global = true, value_name = "NAME|URI")]
    pub printer: Option<String>,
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
    /// Manages configured printers.
    #[command(subcommand)]
    Printers(PrintersCmd),
    /// Shows printer state, loaded tape and session.
    Status,
    /// Shows or sets the confirmed loaded tape.
    #[command(subcommand)]
    Tape(TapeCmd),
    /// Lists tape products of the catalogue.
    #[command(subcommand)]
    Tapes(TapesCmd),
    /// Starts a print session.
    Start,
    /// Prints labels in the active session; the last label stays in the
    /// printer until the next job or `finish`, unless `--finish` is given.
    Print(SessionPrintArgs),
    /// Ends the session and cuts the last label; a blank page stays in the
    /// printer as lead-in of the next job.
    Finish {
        /// Leaves the last label in the printer; the next job pushes it out.
        #[arg(long)]
        defer: bool,
    },
    /// Prints labels in one job outside a session, then feeds and cuts.
    Auto(PrintArgs),
}

#[derive(Debug, Subcommand)]
pub enum PrintersCmd {
    /// Lists configured printers.
    List,
    /// Adds a printer. Probes it and stores the model it reports; an
    /// unreachable printer gets the PT-P750W unless `--device` is given.
    Add {
        name: String,
        /// `tcp://host[:port]` or `file:///path`.
        uri: String,
        /// Device profile id; overrides the model the printer reports.
        #[arg(long, value_name = "ID")]
        device: Option<String>,
        /// Makes this the default printer.
        #[arg(long)]
        default: bool,
    },
    /// Removes a printer.
    Remove { name: String },
    /// Browses mDNS for printers.
    Discover {
        /// Seconds to listen.
        #[arg(long, default_value_t = 3.0, value_name = "SECS")]
        timeout: f64,
    },
}

#[derive(Debug, Subcommand)]
pub enum TapeCmd {
    /// Shows the confirmed tape.
    Show,
    /// Stores the loaded tape. Width comes from the printer probe unless given.
    Set {
        /// Takes width, media and colours from a catalogue product (e.g.
        /// `TZe-241`); see `stripsmith tapes list`.
        #[arg(long, value_name = "CODE", conflicts_with = "from_template")]
        product: Option<String>,
        #[arg(long, value_name = "MM")]
        width: Option<f64>,
        /// Material type (default `laminated`).
        #[arg(long, value_name = "KIND")]
        media: Option<String>,
        /// Tape colour (default `white`).
        #[arg(long, value_name = "C")]
        tape_color: Option<String>,
        /// Text colour (default `black`).
        #[arg(long, value_name = "C")]
        text_color: Option<String>,
        /// Takes material type and colours from the tape media of this
        /// template.
        #[arg(long, value_name = "TEMPLATE")]
        from_template: Option<PathBuf>,
    },
}

#[derive(Debug, Subcommand)]
pub enum TapesCmd {
    /// Lists built-in products and the entries of `tapes.toml`.
    List {
        /// Shows only products whose code or description contains every
        /// word of TEXT, in any order, ignoring case.
        #[arg(long, value_name = "TEXT")]
        search: Option<String>,
    },
}

#[derive(Debug, Args)]
pub struct SessionPrintArgs {
    #[command(flatten)]
    pub print: PrintArgs,
    /// Ends the session after this job: its last label feeds and cuts, with
    /// no blank finish page.
    #[arg(long)]
    pub finish: bool,
}

#[derive(Debug, Args)]
pub struct PrintArgs {
    #[command(flatten)]
    pub input: Input,
    /// Overrides a field value (repeatable).
    #[arg(short, long = "set", value_name = "FIELD=VALUE")]
    pub set: Vec<String>,
    /// Prints only this 1-based data row.
    #[arg(long, value_name = "N")]
    pub row: Option<usize>,
    /// Disables half cuts between labels.
    #[arg(long)]
    pub no_half_cut: bool,
    /// Prints on the loaded tape although an enforced type or colour
    /// differs or is unconfirmed. A different print width still refuses.
    #[arg(long)]
    pub allow_tape_mismatch: bool,
}

#[derive(Debug, Clone, Copy, clap::ValueEnum)]
pub enum SchemaKind {
    Template,
    Command,
}

/// Template and data selection shared by `preview`, `validate`, `print` and `auto`.
#[derive(Debug, Args)]
pub struct Input {
    /// `.strip` file, bundle directory or bare `.json` template.
    pub template: PathBuf,
    /// CSV (header row = field names) or JSON (array of objects, or one object).
    #[arg(long, value_name = "FILE")]
    pub data: Option<PathBuf>,
    /// Printer profile id to check and render against. Without it,
    /// `preview` and `validate` use the pin table of the template's
    /// resolution and printing uses the printer's model.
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
    /// Material type of the loaded tape (e.g. `laminated`).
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
    /// Tape size across the feed in mm.
    #[arg(long, default_value_t = 12.0, value_name = "MM")]
    pub tape_width: f64,
    /// Resolution the label is designed for: 180 (PT-P750W, PT-H500 and
    /// PT-E families) or 360 (PT-P900 family). Defaults to the default
    /// printer's resolution, else 180.
    #[arg(long, value_name = "DPI")]
    pub dpi: Option<u32>,
    /// Template name; defaults to the file name stem.
    #[arg(long)]
    pub name: Option<String>,
}
