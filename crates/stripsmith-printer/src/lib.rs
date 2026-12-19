//! Printer library of stripsmith: connection URIs, byte transports, status
//! probes (IPP, SNMP), the Brother P-touch raster driver, and page printers
//! over IPP ([`page`]).
//!
//! ```no_run
//! use stripsmith_printer::{BrotherPt, JobOptions, Label, Printer, PrinterUri};
//! # fn run(bitmap: &stripsmith_model::Bitmap) -> stripsmith_printer::Result<()> {
//! let uri: PrinterUri = "tcp://printer.local".parse()?;
//! let mut printer = BrotherPt::new(&uri, stripsmith_model::pt_p750w());
//! let opts = JobOptions { chain: true, ..JobOptions::new(12.0) };
//! let report = printer.print(&[Label::with_margins_mm(bitmap, 180, 2.0, 2.0)], &opts)?;
//! printer.finish(&opts)?;
//! # let _ = report; Ok(()) }
//! ```

pub mod brother;
pub mod driver;
pub mod error;
pub mod ipp;
pub mod job;
pub mod page;
pub mod probe;
pub mod transport;
pub mod uri;

pub use driver::{BrotherPt, CompletionPolicy, Printer};
pub use error::{Error, Result};
pub use job::{Completion, CutMode, JobOptions, JobReport, Label};
pub use page::{
    CupsQueue, DocumentFormat, JobMedia, JobOutcome, JobState, Margins, PageCapabilities,
    PagePrinter, cups_queues, page_capabilities, print_pages, print_pdf,
};
pub use probe::{FakeProbe, NetworkProbe, PrinterState, Probe, ProbeResult, ProbeSource};
pub use transport::{
    Connector, FileConnector, FileTransport, MemoryTransport, TcpConnector, TcpOptions,
    TcpTransport, Transport,
};
pub use uri::PrinterUri;
