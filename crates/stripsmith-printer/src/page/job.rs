//! Page job flow: Get-Printer-Attributes, Validate-Job, Print-Job, then
//! Get-Job-Attributes until the job ends or the wait runs out.

use std::time::{Duration, Instant};

use stripsmith_model::Bitmap;

use super::caps::{CAPABILITY_ATTRIBUTES, DocumentFormat, PageCapabilities, PageScaling};
use super::{JobMedia, pdf, pwg};
use crate::error::{Error, Result};
use crate::ipp::client::JobTicket;
use crate::ipp::{Attribute, Endpoint, IppValue, Member, Message, group, status};
use crate::uri::PrinterUri;

/// Job state (RFC 8011 section 5.3.7).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobState {
    Pending,
    PendingHeld,
    Processing,
    ProcessingStopped,
    Canceled,
    Aborted,
    Completed,
    /// A value outside RFC 8011, or none reported.
    Unknown,
}

impl JobState {
    /// Maps a `job-state` enum value.
    pub fn from_ipp(v: i32) -> Self {
        match v {
            3 => Self::Pending,
            4 => Self::PendingHeld,
            5 => Self::Processing,
            6 => Self::ProcessingStopped,
            7 => Self::Canceled,
            8 => Self::Aborted,
            9 => Self::Completed,
            _ => Self::Unknown,
        }
    }

    /// Tells whether the job has ended: completed, canceled or aborted.
    pub fn is_terminal(self) -> bool {
        matches!(self, Self::Completed | Self::Canceled | Self::Aborted)
    }

    /// Returns the RFC 8011 keyword.
    pub fn keyword(self) -> &'static str {
        match self {
            Self::Pending => "pending",
            Self::PendingHeld => "pending-held",
            Self::Processing => "processing",
            Self::ProcessingStopped => "processing-stopped",
            Self::Canceled => "canceled",
            Self::Aborted => "aborted",
            Self::Completed => "completed",
            Self::Unknown => "unknown",
        }
    }
}

/// Result of a submitted page job. A state that is not terminal means the
/// wait ran out (or the printer forgot the job) before the job ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobOutcome {
    pub job_id: i32,
    /// Last state the printer reported.
    pub state: JobState,
    /// `job-state-reasons` without `none`.
    pub reasons: Vec<String>,
    /// `job-state-message`, when the printer sent one.
    pub message: Option<String>,
    pub format: DocumentFormat,
    /// Scaling the printer accepted the job with.
    pub scaling: PageScaling,
}

impl JobOutcome {
    /// Tells whether the job printed: state `completed` (RFC 8011 section
    /// 5.3.7.1: completed may still carry error reasons, kept in
    /// `reasons`).
    pub fn is_completed(&self) -> bool {
        self.state == JobState::Completed
    }
}

/// Deadlines of the page job flow.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct PageTimeouts {
    /// Each small request: connect, send and receive.
    pub request: Duration,
    /// Print-Job with a document of up to 1 MiB.
    pub print: Duration,
    /// Extra Print-Job time per further MiB of document.
    pub print_per_mib: Duration,
    /// Wait for the job to end after Print-Job.
    pub job_wait: Duration,
    /// Pause between Get-Job-Attributes polls.
    pub poll_interval: Duration,
}

impl Default for PageTimeouts {
    /// Returns 10 s per request, 60 s plus 10 s per MiB for Print-Job (a
    /// printer may take the document only as fast as it rasterizes), a
    /// 120 s job wait and 1 s polls.
    fn default() -> Self {
        Self {
            request: Duration::from_secs(10),
            print: Duration::from_secs(60),
            print_per_mib: Duration::from_secs(10),
            job_wait: Duration::from_secs(120),
            poll_interval: Duration::from_secs(1),
        }
    }
}

impl PageTimeouts {
    fn print_for(&self, len: usize) -> Duration {
        let extra_mib = u32::try_from(len / (1024 * 1024)).unwrap_or(u32::MAX);
        self.print
            .saturating_add(self.print_per_mib.saturating_mul(extra_mib))
    }
}

/// How a job names its media: tried in order until Validate-Job accepts
/// one.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum MediaRequest {
    /// `media-col` with `media-size` and the four margins.
    ColWithMargins,
    /// `media-col` with `media-size` alone.
    ColSize,
    /// `media` keyword (RFC 8011 section 5.2.11).
    Keyword,
}

fn media_attribute(req: MediaRequest, media: &JobMedia) -> Attribute {
    let size = Member::new(
        "media-size",
        IppValue::Collection(vec![
            Member::new("x-dimension", int(media.width)),
            Member::new("y-dimension", int(media.height)),
        ]),
    );
    let m = media.margins;
    let col = |members| Attribute {
        name: "media-col".to_owned(),
        values: vec![IppValue::Collection(members)],
    };
    match req {
        MediaRequest::ColWithMargins => col(vec![
            size,
            Member::new("media-top-margin", int(m.top)),
            Member::new("media-bottom-margin", int(m.bottom)),
            Member::new("media-left-margin", int(m.left)),
            Member::new("media-right-margin", int(m.right)),
        ]),
        MediaRequest::ColSize => col(vec![size]),
        MediaRequest::Keyword => Attribute {
            name: "media".to_owned(),
            values: vec![IppValue::Keyword(media.name.clone())],
        },
    }
}

fn int(v: u32) -> IppValue {
    IppValue::Integer(i32::try_from(v).unwrap_or(i32::MAX))
}

/// Returns the job template attributes (RFC 8011 section 5.2; PWG 5100.7
/// for `media-col`, PWG 5100.13 for `print-color-mode` and
/// `print-scaling`). `sides` and `print-color-mode` go only to printers that
/// list the value.
fn template(
    caps: &PageCapabilities,
    media: &JobMedia,
    req: MediaRequest,
    scaling: PageScaling,
) -> Vec<Attribute> {
    let mut t = vec![
        Attribute {
            name: "copies".to_owned(),
            values: vec![IppValue::Integer(1)],
        },
        media_attribute(req, media),
    ];
    if caps.sides.iter().any(|s| s == "one-sided") {
        t.push(Attribute {
            name: "sides".to_owned(),
            values: vec![IppValue::Keyword("one-sided".into())],
        });
    }
    if caps.color_modes.iter().any(|s| s == "monochrome") {
        t.push(Attribute {
            name: "print-color-mode".to_owned(),
            values: vec![IppValue::Keyword("monochrome".into())],
        });
    }
    match scaling {
        PageScaling::Off => t.push(Attribute {
            name: PRINT_SCALING.to_owned(),
            values: vec![IppValue::Keyword("none".into())],
        }),
        PageScaling::PrinterDefault => {}
    }
    t
}

const PRINT_SCALING: &str = "print-scaling";

/// Tells whether a successful response lists `print-scaling` among the
/// attributes the printer ignored or substituted (RFC 8011 section 4.1.7).
fn ignores_scaling(resp: &Message) -> bool {
    resp.groups_of(group::UNSUPPORTED)
        .any(|g| g.get(PRINT_SCALING).is_some())
}

/// Returns the attributes the printer named as the reason of a rejection.
fn rejected_attributes(e: &Error) -> &[String] {
    match e {
        Error::IppStatus { unsupported, .. } => unsupported,
        _ => &[],
    }
}

fn rejects_scaling(e: &Error) -> bool {
    rejected_attributes(e).iter().any(|a| a == PRINT_SCALING)
}

/// Job ticket with the scaling it asks for.
#[derive(Debug, Clone, PartialEq)]
struct PageTicket {
    ticket: JobTicket,
    scaling: PageScaling,
}

impl PageTicket {
    /// Returns the ticket without `print-scaling`.
    fn without_scaling(mut self) -> Self {
        self.ticket.template.retain(|a| a.name != PRINT_SCALING);
        self.scaling = PageScaling::PrinterDefault;
        self
    }
}

/// Job status from a Print-Job or Get-Job-Attributes response.
fn job_status(resp: &Message) -> (JobState, Vec<String>, Option<String>) {
    let Some(g) = resp.group(group::JOB) else {
        return (JobState::Unknown, Vec::new(), None);
    };
    let state = g
        .first("job-state")
        .and_then(IppValue::as_int)
        .map_or(JobState::Unknown, JobState::from_ipp);
    let reasons = g
        .strings("job-state-reasons")
        .into_iter()
        .filter(|r| r != "none")
        .collect();
    let message = g
        .text("job-state-message")
        .map(|m| crate::ipp::truncate(m.trim(), 512).to_owned())
        .filter(|m| !m.is_empty());
    (state, reasons, message)
}

const JOB_ATTRIBUTES: [&str; 3] = ["job-state", "job-state-reasons", "job-state-message"];

/// IPP page printer: a CUPS queue or a driverless printer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PagePrinter {
    pub endpoint: Endpoint,
    pub timeouts: PageTimeouts,
}

impl PagePrinter {
    /// Returns the printer of an `ipp://` URI with default timeouts.
    pub fn new(uri: &PrinterUri) -> Result<Self> {
        Ok(Self {
            endpoint: Endpoint::from_uri(uri)?,
            timeouts: PageTimeouts::default(),
        })
    }

    /// Reads the printer's capabilities.
    pub fn capabilities(&self) -> Result<PageCapabilities> {
        let resp = self
            .endpoint
            .get_printer_attributes(&CAPABILITY_ATTRIBUTES, self.timeouts.request)?;
        PageCapabilities::from_response(&resp)
    }

    /// Reads state, reasons and message of job `job_id`.
    pub fn job_status(&self, job_id: i32) -> Result<(JobState, Vec<String>, Option<String>)> {
        let resp =
            self.endpoint
                .get_job_attributes(job_id, &JOB_ATTRIBUTES, self.timeouts.request)?;
        Ok(job_status(&resp))
    }

    /// Prints `pages` at `dpi` on `media` as one job and waits for it to
    /// end. Every page must be [`JobMedia::size_dots`] at `dpi`.
    pub fn print(
        &self,
        pages: &[Bitmap],
        dpi: u32,
        media: &JobMedia,
        job_name: &str,
    ) -> Result<JobOutcome> {
        check_pages(pages, dpi, media)?;
        let caps = self.capabilities()?;
        let format = caps.choose_format(dpi)?;
        let ticket = self.accepted_ticket(&caps, media, format, job_name)?;
        let document = match format {
            DocumentFormat::PwgRaster(kind) => pwg::write(pages, dpi, kind, media),
            DocumentFormat::Pdf => pdf::write(pages, media),
        };
        self.submit(ticket, document, format)
    }

    /// Prints a ready PDF document on `media` as one job and waits for it
    /// to end. Its pages must have the size of `media`. Fails before
    /// sending when the printer does not take PDF.
    pub fn print_pdf(
        &self,
        document: Vec<u8>,
        media: &JobMedia,
        job_name: &str,
    ) -> Result<JobOutcome> {
        if !document.starts_with(b"%PDF-") {
            return Err(Error::InvalidJob(
                "Invalid PDF document: missing header".to_owned(),
            ));
        }
        let caps = self.capabilities()?;
        if !caps.accepts_pdf() {
            return Err(Error::UnsupportedFormat {
                supported: caps.document_formats.clone(),
            });
        }
        let format = DocumentFormat::Pdf;
        let ticket = self.accepted_ticket(&caps, media, format, job_name)?;
        self.submit(ticket, document, format)
    }

    /// Sends `document` with `ticket` (Print-Job) and waits for the job. A
    /// printer that rejects the job over `print-scaling` gets it again
    /// without: scaling alone refuses no job.
    fn submit(
        &self,
        mut ticket: PageTicket,
        document: Vec<u8>,
        format: DocumentFormat,
    ) -> Result<JobOutcome> {
        let timeout = self.timeouts.print_for(document.len());
        let send = |t: &PageTicket| self.endpoint.print_job(&t.ticket, &document, timeout);
        let resp = match (send(&ticket), ticket.scaling) {
            (Err(e), PageScaling::Off) if rejects_scaling(&e) => {
                ticket = ticket.without_scaling();
                send(&ticket)?
            }
            (resp, _) => resp?,
        };
        drop(document);
        let scaling = if ignores_scaling(&resp) {
            PageScaling::PrinterDefault
        } else {
            ticket.scaling
        };
        let job_id = resp
            .group(group::JOB)
            .and_then(|g| g.first("job-id"))
            .and_then(IppValue::as_int)
            .ok_or_else(|| Error::Ipp("Missing job-id in Print-Job response".to_owned()))?;
        let (state, reasons, message) = job_status(&resp);
        let mut outcome = JobOutcome {
            job_id,
            state,
            reasons,
            message,
            format,
            scaling,
        };
        self.wait(&mut outcome);
        Ok(outcome)
    }

    /// Returns the first ticket Validate-Job accepts, trying `media-col`
    /// with margins, `media-col` with the size alone, then the `media`
    /// keyword. A printer without Validate-Job gets the first ticket.
    ///
    /// Every media request keeps `print-scaling` until the printer names it
    /// as unsupported. A printer that rejects all of them without naming any
    /// attribute may object to it unnamed, so the requests run once more
    /// without it.
    fn accepted_ticket(
        &self,
        caps: &PageCapabilities,
        media: &JobMedia,
        format: DocumentFormat,
        job_name: &str,
    ) -> Result<PageTicket> {
        let requests: &[MediaRequest] = if caps.supports_media_col() {
            &[
                MediaRequest::ColWithMargins,
                MediaRequest::ColSize,
                MediaRequest::Keyword,
            ]
        } else {
            &[MediaRequest::Keyword]
        };
        let ticket = |req, scaling| PageTicket {
            ticket: JobTicket {
                job_name: job_name.to_owned(),
                document_format: format.mime_type().to_owned(),
                template: template(caps, media, req, scaling),
            },
            scaling,
        };
        let mut scaling = caps.scaling();
        loop {
            let mut last_err = None;
            let mut unnamed = false;
            for &req in requests {
                let mut result = self.validated(ticket(req, scaling));
                if let (Err(e), PageScaling::Off) = (&result, scaling)
                    && rejects_scaling(e)
                {
                    scaling = PageScaling::PrinterDefault;
                    result = self.validated(ticket(req, scaling));
                }
                match result {
                    Ok(t) => return Ok(t),
                    Err(
                        e @ Error::IppStatus {
                            code: status::ATTRIBUTES_NOT_SUPPORTED | status::CONFLICTING_ATTRIBUTES,
                            ..
                        },
                    ) => {
                        unnamed |= rejected_attributes(&e).is_empty();
                        last_err = Some(e);
                    }
                    Err(e) => return Err(e),
                }
            }
            if unnamed && scaling == PageScaling::Off {
                scaling = PageScaling::PrinterDefault;
                continue;
            }
            return Err(last_err.unwrap_or_else(|| Error::Ipp("Missing media request".to_owned())));
        }
    }

    /// Returns `ticket` as the printer accepts it (Validate-Job): without
    /// `print-scaling` when the printer answers that it ignores it. A
    /// printer without Validate-Job gets the ticket as it is.
    fn validated(&self, ticket: PageTicket) -> Result<PageTicket> {
        match self
            .endpoint
            .validate_job(&ticket.ticket, self.timeouts.request)
        {
            Ok(resp) if ignores_scaling(&resp) => Ok(ticket.without_scaling()),
            Ok(_)
            | Err(Error::IppStatus {
                code: status::OPERATION_NOT_SUPPORTED,
                ..
            }) => Ok(ticket),
            Err(e) => Err(e),
        }
    }

    /// Polls the job until it ends, the wait runs out, or the printer no
    /// longer knows the job. Poll failures other than not-found are
    /// retried until the wait runs out; the outcome keeps the last state
    /// read.
    fn wait(&self, outcome: &mut JobOutcome) {
        let deadline = Instant::now() + self.timeouts.job_wait;
        while !outcome.state.is_terminal() {
            let left = deadline.saturating_duration_since(Instant::now());
            if left.is_zero() {
                return;
            }
            std::thread::sleep(self.timeouts.poll_interval.min(left));
            match self.job_status(outcome.job_id) {
                Ok((state, reasons, message)) => {
                    outcome.state = state;
                    outcome.reasons = reasons;
                    outcome.message = message;
                }
                Err(Error::IppStatus {
                    code: status::NOT_FOUND,
                    ..
                }) => return,
                Err(_) => {}
            }
        }
    }
}

/// Checks that every page is the page size in dots.
fn check_pages(pages: &[Bitmap], dpi: u32, media: &JobMedia) -> Result<()> {
    if pages.is_empty() {
        return Err(Error::InvalidJob("Missing pages".to_owned()));
    }
    if dpi == 0 {
        return Err(Error::InvalidJob("Invalid resolution 0 dpi".to_owned()));
    }
    let (w, h) = media.size_dots(dpi);
    for (i, p) in pages.iter().enumerate() {
        if (p.width(), p.length()) != (w, h) {
            return Err(Error::InvalidJob(format!(
                "Invalid size of page {}: expected {w}x{h} dots for {} at {dpi} dpi, got {}x{}",
                i + 1,
                media.name,
                p.width(),
                p.length()
            )));
        }
    }
    Ok(())
}

/// Prints a ready PDF document on the page printer at `uri` with default
/// timeouts; see [`PagePrinter::print_pdf`].
pub fn print_pdf(
    uri: &PrinterUri,
    document: Vec<u8>,
    media: &JobMedia,
    job_name: &str,
) -> Result<JobOutcome> {
    PagePrinter::new(uri)?.print_pdf(document, media, job_name)
}

/// Reads the capabilities of the page printer at `uri`.
pub fn page_capabilities(uri: &PrinterUri) -> Result<PageCapabilities> {
    PagePrinter::new(uri)?.capabilities()
}

/// Prints `pages` on the page printer at `uri` with default timeouts; see
/// [`PagePrinter::print`].
pub fn print_pages(
    uri: &PrinterUri,
    pages: &[Bitmap],
    dpi: u32,
    media: &JobMedia,
    job_name: &str,
) -> Result<JobOutcome> {
    PagePrinter::new(uri)?.print(pages, dpi, media, job_name)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::page::Margins;

    #[test]
    fn job_states() {
        assert_eq!(JobState::from_ipp(9), JobState::Completed);
        assert!(JobState::from_ipp(8).is_terminal());
        assert!(!JobState::from_ipp(6).is_terminal());
        assert_eq!(JobState::from_ipp(42), JobState::Unknown);
        assert_eq!(JobState::ProcessingStopped.keyword(), "processing-stopped");
    }

    #[test]
    fn rejects_wrong_page_size() {
        let a4 = JobMedia {
            name: "iso_a4_210x297mm".into(),
            width: 21000,
            height: 29700,
            margins: Margins::default(),
        };
        assert!(check_pages(&[Bitmap::new(248, 351)], 30, &a4).is_ok());
        assert_eq!(
            check_pages(&[Bitmap::new(248, 351), Bitmap::new(248, 350)], 30, &a4)
                .unwrap_err()
                .to_string(),
            "[job error]: Invalid size of page 2: expected 248x351 dots for iso_a4_210x297mm at 30 dpi, got 248x350"
        );
        assert_eq!(
            check_pages(&[], 30, &a4).unwrap_err().to_string(),
            "[job error]: Missing pages"
        );
    }

    #[test]
    fn print_time_grows_with_size() {
        let t = PageTimeouts::default();
        assert_eq!(t.print_for(1000), Duration::from_secs(60));
        assert_eq!(t.print_for(5 * 1024 * 1024 + 1), Duration::from_secs(110));
    }
}
