//! Application layer of stripsmith, shared by the CLI, the MCP server and
//! the GUI.
//!
//! - Printer side: configuration ([`config`]), per-printer state and lock
//!   ([`state`]), printer resolution ([`target`]: P-touch or page
//!   printer), mDNS and CUPS discovery ([`discover`]), and status, tape,
//!   session and print operations ([`printing`]; page jobs in
//!   [`page_print`]). Operations return structured outcomes; warnings and
//!   template issues are data ([`Warning`], [`Issue`]).
//! - Documents: [`Workspace`] holds open templates with undo history,
//!   resources, data rows ([`rows`]) and a shared renderer for interactive
//!   front ends; commands
//!   that leave out layout-derived values get them from the laid-out
//!   label ([`complete`]).
//! - Tape products: built-in catalogue plus `tapes.toml` ([`tapes`]).
//! - Input: template loading ([`load`]) and data rows from CSV or JSON
//!   ([`data`]).
//!
//! Environment: `STRIPSMITH_CONFIG_DIR` and `STRIPSMITH_STATE_DIR` override
//! the platform directories; `STRIPSMITH_FAKE_PROBE` is a test hook (see
//! [`target::open`]).

pub mod check;
pub mod complete;
pub mod config;
pub mod data;
pub mod discover;
pub mod error;
pub mod issue;
pub mod load;
pub mod model;
pub mod page_print;
pub mod preview;
pub mod printing;
pub mod rows;
pub mod state;
pub mod tapes;
pub mod target;
pub mod workspace;

pub use check::{RowFacts, ValidateOutcome, check_template, check_template_rows};
pub use complete::{complete_commands, layout_row};
pub use config::{
    AddPrinterOutcome, AddedPrinter, Config, DeviceChoice, PrinterEntry, PrinterKind, add_printer,
    default_dpi, remove_printer, valid_name,
};
pub use data::{Row, parse_sets, read_rows, rows_to_csv, select_rows, write_csv};
pub use discover::{DiscoveredKind, DiscoveredPrinter, discover};
pub use error::{AppError, Failure, Result};
pub use issue::{Issue, Note, Warning, has_errors, row_tag};
pub use load::{
    DesignTarget, Loaded, PAGE_PREVIEW_LONG_SIDE, TAPE_PREVIEW_SCALE, default_preview_scale,
    design_target, load_template, missing_assets, new_template, profile_for, read_font_dirs,
    renderer, template_profile, template_target,
};
pub use model::{
    DetectedModel, ModelSource, UnsupportedModel, detect_model, effective_profile,
    mismatch_warning, percent_encode,
};
pub use page_print::{PageJob, PagePlan, PlannedOutput, describe_page_size, plan_page_job};
pub use preview::{
    DrawnPreview, MAX_PREVIEW_SCALE, ModeRequest, PreviewRequest, PreviewScale, auto_mode,
    draw_preview,
};
pub use printing::{
    CheckState, Completion, DetectedTape, FinishAction, FinishOutcome, LoadedTape, PageStatus,
    PrintInput, PrintOptions, PrintOutcome, PrintedJob, PrinterTape, PtouchStatus, StartOutcome,
    StatusReport, TapeCheck, TapeCheckRow, TapeChecks, TapeJob, TapeSetOutcome, TapeSetRequest,
    TapeSource, confirmed_spec, describe_spec, describe_tape, find_product, finish, half_cut_for,
    job_warnings, loaded_tape, print, printer_tape, start, state_name, status, tape_check,
    tape_set, tape_show,
};
pub use rows::{DataRows, ImportedRows, field_renames, import_rows};
pub use state::{ConfirmedTape, PrinterStateFile, PrinterStore, Session};
pub use stripsmith_render::{
    BarcodeFacts, ElementBounds, ElementFacts, FactsKind, LabelScene, MeasuredLabel, PreviewMode,
    QrFacts, TextFacts,
};
pub use tapes::{list_tapes, parse_tapes, tape_products, tapes_path};
pub use target::{PageTarget, PtouchTarget, Target};
pub use workspace::{
    ApplyOptions, ApplyOutcome, DocId, DocumentInfo, EDITOR_ALIAS, EmbedOutcome, LayoutFacts,
    OpenDocument, PreviewOutcome, PrintSnapshot, Workspace, WorkspaceOptions, layout_of,
};
