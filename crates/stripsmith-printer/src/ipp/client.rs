//! IPP operations against one printer resource or the CUPS server.

use std::sync::atomic::{AtomicU32, Ordering};
use std::time::Duration;

use super::{Attribute, IppValue, Message, group, http, op, truncate};
use crate::error::{Error, Result};
use crate::uri::PrinterUri;

/// Largest name value (RFC 8011 section 5.1.3: name is at most 255
/// octets).
const MAX_NAME: usize = 255;

static NEXT_REQUEST_ID: AtomicU32 = AtomicU32::new(1);

fn next_request_id() -> u32 {
    // RFC 8010 section 3.4.1: request-id 0 is not allowed.
    NEXT_REQUEST_ID.fetch_add(1, Ordering::Relaxed).max(1)
}

/// Returns the user name sent as `requesting-user-name`: `USER` or
/// `USERNAME` from the environment, else `stripsmith`. CUPS records it as
/// the job owner.
pub fn requesting_user_name() -> String {
    let name = ["USER", "USERNAME"]
        .iter()
        .filter_map(|k| std::env::var(k).ok())
        .find(|v| !v.trim().is_empty())
        .unwrap_or_else(|| "stripsmith".to_owned());
    truncate(name.trim(), MAX_NAME).to_owned()
}

/// Job attributes of a Validate-Job or Print-Job request.
#[derive(Debug, Clone, PartialEq)]
pub struct JobTicket {
    pub job_name: String,
    /// MIME type of the document, e.g. `image/pwg-raster`.
    pub document_format: String,
    /// Job template attributes (RFC 8011 section 5.2), sent in the job
    /// attributes group.
    pub template: Vec<Attribute>,
}

/// An HTTP resource that answers IPP: a printer (`/ipp/print`), a CUPS
/// queue (`/printers/<name>`) or the CUPS server (`/`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoint {
    /// Host name or address; IPv6 without brackets.
    pub host: String,
    pub port: u16,
    /// Resource path, starting with `/`.
    pub path: String,
}

impl Endpoint {
    /// Returns the endpoint of `host:port` at `path`.
    pub fn new(host: &str, port: u16, path: &str) -> Self {
        Self {
            host: host.to_owned(),
            port,
            path: path.to_owned(),
        }
    }

    /// Returns the endpoint of an `ipp://` URI.
    pub fn from_uri(uri: &PrinterUri) -> Result<Self> {
        match uri {
            PrinterUri::Ipp { host, port, path } => Ok(Self::new(host, *port, path)),
            other => Err(Error::InvalidUri {
                uri: other.to_string(),
                reason: "expected ipp://host[:port]/path".to_owned(),
            }),
        }
    }

    /// Returns the local CUPS server, `localhost:631` at `/`, the target of
    /// CUPS-Get-Printers and CUPS-Get-Default.
    pub fn cups_server() -> Self {
        Self::new("localhost", super::IPP_PORT, "/")
    }

    /// Returns the `ipp://` URI of the resource, the `printer-uri`
    /// operation attribute of requests.
    pub fn printer_uri(&self) -> String {
        format!(
            "ipp://{}:{}{}",
            http::authority_host(&self.host),
            self.port,
            self.path
        )
    }

    /// Sends an encoded request followed by `document` and returns the raw
    /// response body.
    pub fn exchange_raw(
        &self,
        request: &[u8],
        document: &[u8],
        timeout: Duration,
    ) -> Result<Vec<u8>> {
        http::post(
            &self.host, self.port, &self.path, request, document, timeout,
        )
    }

    /// Sends `request` followed by `document` and decodes the response,
    /// whatever its status code.
    pub fn exchange(
        &self,
        request: &Message,
        document: &[u8],
        timeout: Duration,
    ) -> Result<Message> {
        super::decode(&self.exchange_raw(&request.encode(), document, timeout)?)
    }

    /// Sends `request` and returns the response if its status code is
    /// successful, else [`Error::IppStatus`].
    pub fn call(
        &self,
        operation: &str,
        request: &Message,
        document: &[u8],
        timeout: Duration,
    ) -> Result<Message> {
        let resp = self.exchange(request, document, timeout)?;
        check(operation, resp)
    }

    /// Returns a request to this printer with the common operation
    /// attributes.
    pub fn request(&self, operation: u16) -> Message {
        let mut m = Message::request(operation, next_request_id(), Some(&self.printer_uri()));
        m.group_mut(group::OPERATION).push(
            "requesting-user-name",
            vec![IppValue::Name(requesting_user_name())],
        );
        m
    }

    /// Sends Get-Printer-Attributes (RFC 8011 section 4.2.5) for the
    /// `requested` attributes.
    pub fn get_printer_attributes(&self, requested: &[&str], timeout: Duration) -> Result<Message> {
        let mut m = self.request(op::GET_PRINTER_ATTRIBUTES);
        push_requested(&mut m, requested);
        self.call("Get-Printer-Attributes", &m, &[], timeout)
    }

    fn job_request(&self, operation: u16, ticket: &JobTicket) -> Message {
        let mut m = self.request(operation);
        let ops = m.group_mut(group::OPERATION);
        ops.push(
            "job-name",
            vec![IppValue::Name(
                truncate(&ticket.job_name, MAX_NAME).to_owned(),
            )],
        );
        ops.push(
            "document-format",
            vec![IppValue::MimeMediaType(ticket.document_format.clone())],
        );
        if !ticket.template.is_empty() {
            m.group_mut(group::JOB)
                .attributes
                .extend(ticket.template.iter().cloned());
        }
        m
    }

    /// Sends Validate-Job (RFC 8011 section 4.2.3): the printer checks the
    /// ticket without a document.
    pub fn validate_job(&self, ticket: &JobTicket, timeout: Duration) -> Result<Message> {
        let m = self.job_request(op::VALIDATE_JOB, ticket);
        self.call("Validate-Job", &m, &[], timeout)
    }

    /// Sends Print-Job (RFC 8011 section 4.2.1) with `document` after the
    /// attributes and returns the response, which holds `job-id`.
    pub fn print_job(
        &self,
        ticket: &JobTicket,
        document: &[u8],
        timeout: Duration,
    ) -> Result<Message> {
        let m = self.job_request(op::PRINT_JOB, ticket);
        self.call("Print-Job", &m, document, timeout)
    }

    /// Sends Get-Job-Attributes (RFC 8011 section 4.3.4) for job `job_id`
    /// of this printer.
    pub fn get_job_attributes(
        &self,
        job_id: i32,
        requested: &[&str],
        timeout: Duration,
    ) -> Result<Message> {
        let mut m = self.request(op::GET_JOB_ATTRIBUTES);
        m.group_mut(group::OPERATION)
            .push("job-id", vec![IppValue::Integer(job_id)]);
        push_requested(&mut m, requested);
        self.call("Get-Job-Attributes", &m, &[], timeout)
    }

    /// Sends CUPS-Get-Printers (0x4002) to the CUPS server: one printer
    /// group per queue.
    pub fn cups_get_printers(&self, requested: &[&str], timeout: Duration) -> Result<Message> {
        let mut m = Message::request(op::CUPS_GET_PRINTERS, next_request_id(), None);
        m.group_mut(group::OPERATION).push(
            "requesting-user-name",
            vec![IppValue::Name(requesting_user_name())],
        );
        push_requested(&mut m, requested);
        self.call("CUPS-Get-Printers", &m, &[], timeout)
    }

    /// Sends CUPS-Get-Default (0x4001) to the CUPS server. Returns the
    /// response whatever its status: `client-error-not-found` means no
    /// default queue.
    pub fn cups_get_default(&self, requested: &[&str], timeout: Duration) -> Result<Message> {
        let mut m = Message::request(op::CUPS_GET_DEFAULT, next_request_id(), None);
        push_requested(&mut m, requested);
        self.exchange(&m, &[], timeout)
    }
}

fn push_requested(m: &mut Message, requested: &[&str]) {
    if requested.is_empty() {
        return;
    }
    m.group_mut(group::OPERATION).push(
        "requested-attributes",
        requested
            .iter()
            .map(|k| IppValue::Keyword((*k).to_owned()))
            .collect(),
    );
}

/// Returns `resp` if its status code is successful, else
/// [`Error::IppStatus`] with the names from the unsupported attributes
/// group.
pub fn check(operation: &str, resp: Message) -> Result<Message> {
    if resp.is_success() {
        return Ok(resp);
    }
    let unsupported = resp
        .groups_of(group::UNSUPPORTED)
        .flat_map(|g| g.attributes.iter().map(|a| a.name.clone()))
        .collect();
    Err(Error::IppStatus {
        operation: operation.to_owned(),
        code: resp.code,
        message: resp.status_message().map(str::to_owned),
        unsupported,
    })
}
