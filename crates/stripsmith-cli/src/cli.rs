//! Argument definitions.

use std::path::PathBuf;

use clap::{Args, Parser, Subcommand};

#[derive(Debug, Parser)]
#[command(
    name = "stripsmith",
    version,
    about = "Label designer for Brother P-touch printers and page printers"
)]
pub struct Cli {
    /// Skips installed fonts; only embedded and `--font-dir` fonts resolve.
    #[arg(long, global = true)]
    pub no_system_fonts: bool,
    /// Adds the `.ttf`, `.otf` and `.ttc` files of a directory (repeatable).
    #[arg(long, global = true, value_name = "DIR")]
    pub font_dir: Vec<PathBuf>,
    /// Printer: a name from the configuration, or a URI (`tcp://host` for
    /// a P-touch, `ipp://host/ipp/print` for a page printer). Defaults to
    /// `default_printer` of the configuration.
    #[arg(long, global = true, value_name = "NAME|URI")]
    pub printer: Option<String>,
    #[command(subcommand)]
    pub command: Cmd,
}

#[derive(Debug, Subcommand)]
pub enum Cmd {
    /// Renders PNG previews of a template: one image per data row, or whole
    /// sheets of a label sheet template.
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
    /// Shows printer state, loaded tape and session; for a page printer,
    /// state, model and loaded paper.
    Status,
    /// Shows or sets the confirmed loaded tape.
    #[command(subcommand)]
    Tape(TapeCmd),
    /// Lists tape products of the catalogue.
    #[command(subcommand)]
    Tapes(TapesCmd),
    /// Starts a print session (P-touch only).
    Start,
    /// Prints labels in the active session; the last label stays in the
    /// printer until the next job or `finish`, unless `--finish` is given.
    /// On a page printer, prints one page per row, or label sheets with
    /// one label per row, without a session.
    Print(SessionPrintArgs),
    /// Ends the session and cuts the last label; a blank page stays in the
    /// printer as lead-in of the next job (P-touch only).
    Finish {
        /// Leaves the last label in the printer; the next job pushes it out.
        #[arg(long)]
        defer: bool,
    },
    /// Prints labels in one job outside a session, then feeds and cuts. On
    /// a page printer, prints one page per row, or label sheets with one
    /// label per row.
    Auto(PrintArgs),
    /// Prints one page on normal paper to hold against an unprinted label
    /// sheet: label borders, numbers and positions, with the paper, output
    /// and scaling of a label job (page printer, `label_sheet` template).
    ReferenceSheet(ReferenceSheetArgs),
}

#[derive(Debug, Subcommand)]
pub enum PrintersCmd {
    /// Lists configured printers: default mark, name, kind, URI, device.
    List,
    /// Adds a printer; the URI scheme gives the kind. A P-touch is probed
    /// and stored with the model it reports; an unreachable one gets the
    /// PT-P750W unless `--device` is given. A page printer's capabilities
    /// are read; failing to read them only warns.
    Add {
        name: String,
        /// P-touch: `tcp://host[:port]` or `file:///path`; page printer:
        /// `ipp://host[:port]/path` (a CUPS queue is
        /// `ipp://localhost:631/printers/<queue>`).
        uri: String,
        /// Device profile id of a P-touch; overrides the model the printer
        /// reports.
        #[arg(long, value_name = "ID")]
        device: Option<String>,
        /// Makes this the default printer.
        #[arg(long)]
        default: bool,
    },
    /// Removes a printer.
    Remove { name: String },
    /// Browses mDNS for printers and lists the local CUPS queues: name,
    /// kind (`ptouch`, `page`, `system`, `system default`), host and URI.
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
    /// no blank finish page. Refused on page printers.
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
    /// On a page printer: prints although the printer reports no paper of
    /// the template's size loaded.
    #[arg(long, visible_alias = "allow-media-mismatch")]
    pub allow_tape_mismatch: bool,
}

#[derive(Debug, Args)]
pub struct ReferenceSheetArgs {
    /// `.strip` file, bundle directory or bare `.json` template with
    /// `label_sheet` media.
    pub template: PathBuf,
    /// Prints although the printer reports no paper of the sheet's size
    /// loaded.
    #[arg(long)]
    pub allow_media_mismatch: bool,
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

/// Look of a preview image.
#[derive(Debug, Clone, Copy, clap::ValueEnum)]
pub enum ModeArg {
    Auto,
    Dots,
    Smooth,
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
    /// Writes one image per label; without it, a label sheet template
    /// writes one image per sheet, with the labels where they print.
    #[arg(long)]
    pub labels: bool,
    /// Output PNG; `{n}` stands for the 1-based row number, or the sheet
    /// number when whole sheets are written.
    #[arg(short, long, value_name = "PATH")]
    pub output: Option<String>,
    /// Preview pixels per printer dot, above 0 and at most 32. Default: 4
    /// for tape; for a page or label sheet, the scale that renders the
    /// long side of the image at 2000 px (at most 1). Tape at the
    /// default scale shows printer dots.
    #[arg(long, value_name = "N", conflicts_with = "pixels_per_mm")]
    pub scale: Option<f32>,
    /// Preview pixels per mm, an alternative to `--scale`. At most the
    /// pixels per mm of scale 32 on the media's grid. A4 at 4 gives about
    /// 840 × 1188 px.
    #[arg(long, value_name = "N")]
    pub pixels_per_mm: Option<f32>,
    /// What the image shows. `dots`: printer dots as printed, one block
    /// per dot; a page is rasterized at its full print resolution first.
    /// `smooth`: antialiased coverage at the preview scale, images in
    /// grey levels; fast for large pages. `auto`: `dots` for tape, labels
    /// and raster pages at 1 or more preview pixels per dot, `smooth`
    /// below that and for vector pages at every scale.
    #[arg(long, value_enum, default_value_t = ModeArg::Auto)]
    pub mode: ModeArg,
    /// Outlines the printable area and marks the margins; on whole label
    /// sheets, outlines every label instead.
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
