//! Printer library of stripsmith: connection URIs, byte transports, status
//! probes (IPP, SNMP) and the Brother P-touch raster driver.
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
pub mod job;
pub mod probe;
pub mod transport;
pub mod uri;

pub use driver::{BrotherPt, CompletionPolicy, Printer};
pub use error::{Error, Result};
pub use job::{Completion, CutMode, JobOptions, JobReport, Label};
pub use probe::{FakeProbe, NetworkProbe, PrinterState, Probe, ProbeResult, ProbeSource};
pub use transport::{
    Connector, FileConnector, FileTransport, MemoryTransport, TcpConnector, TcpOptions,
    TcpTransport, Transport,
};
pub use uri::PrinterUri;
