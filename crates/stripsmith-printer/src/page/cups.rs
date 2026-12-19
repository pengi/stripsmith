//! CUPS queue listing over CUPS-Get-Printers and CUPS-Get-Default on the
//! local CUPS server. Read-only: no job reaches a queue from here.

use std::path::PathBuf;
use std::time::Duration;

use crate::error::{Error, Result};
use crate::ipp::{Endpoint, Group, IppValue, Message, group, status};
use crate::probe::PrinterState;
use crate::uri::PrinterUri;

/// Timeout of each request to the CUPS server.
pub const CUPS_TIMEOUT: Duration = Duration::from_secs(5);

/// Attributes read per queue.
pub const QUEUE_ATTRIBUTES: [&str; 7] = [
    "printer-name",
    "printer-uri-supported",
    "printer-make-and-model",
    "printer-info",
    "printer-location",
    "printer-state",
    "printer-state-reasons",
];

/// Longest queue name CUPS accepts (127 characters).
const MAX_QUEUE_NAME: usize = 127;

/// One CUPS queue (printer or class).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CupsQueue {
    /// `printer-name`, the queue name.
    pub name: String,
    /// Where jobs for the queue go: the queue's resource on the CUPS server
    /// that was asked, e.g. `ipp://localhost:631/printers/<name>`.
    pub uri: PrinterUri,
    /// `printer-uri-supported` as CUPS reports it; may name the host by
    /// its network name.
    pub uri_supported: Vec<String>,
    pub make_and_model: Option<String>,
    /// `printer-info`, the queue's description.
    pub info: Option<String>,
    pub location: Option<String>,
    pub state: PrinterState,
    /// `printer-state-reasons` without `none`.
    pub state_reasons: Vec<String>,
    /// The queue is the default destination: from `LPDEST`, `PRINTER`,
    /// `~/.cups/lpoptions`, `/etc/cups/lpoptions`, else the server default
    /// (the order of the CUPS client).
    pub is_default: bool,
}

fn opt_text(g: &Group, name: &str) -> Option<String> {
    g.text(name)
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|s| crate::ipp::truncate(s, 1024).to_owned())
}

/// Tells whether `name` is a queue name CUPS would accept: printable,
/// without space, `/`, `#` or `\`.
fn valid_queue_name(name: &str) -> bool {
    !name.is_empty()
        && name.len() <= MAX_QUEUE_NAME
        && name
            .chars()
            .all(|c| !c.is_control() && !c.is_whitespace() && !matches!(c, '/' | '#' | '\\'))
}

/// Returns the resource path of the first `ipp://` or `ipps://` value of
/// `printer-uri-supported`, if it is a plain absolute path.
fn resource_path(uris: &[String]) -> Option<String> {
    uris.iter().find_map(|u| {
        let lower = u.to_ascii_lowercase();
        let rest = lower
            .strip_prefix("ipp://")
            .or_else(|| lower.strip_prefix("ipps://"))
            .map(|r| &u[u.len() - r.len()..])?;
        let path = &rest[rest.find('/')?..];
        let plain = path.len() > 1
            && !path
                .chars()
                .any(|c| c.is_control() || c.is_whitespace() || matches!(c, '?' | '#'));
        plain.then(|| path.to_owned())
    })
}

/// Reads one printer group of a CUPS-Get-Printers response; `None` for a
/// group without a valid `printer-name`.
fn queue_from_group(g: &Group, server: &Endpoint, default: Option<&str>) -> Option<CupsQueue> {
    let name = g.text("printer-name")?.to_owned();
    if !valid_queue_name(&name) {
        return None;
    }
    let uri_supported = g.strings("printer-uri-supported");
    let path = resource_path(&uri_supported).unwrap_or_else(|| format!("/printers/{name}"));
    let state = match g.first("printer-state").and_then(IppValue::as_int) {
        Some(3) => PrinterState::Idle,
        Some(4) => PrinterState::Processing,
        Some(5) => PrinterState::Stopped,
        _ => PrinterState::Unknown,
    };
    Some(CupsQueue {
        uri: PrinterUri::Ipp {
            host: server.host.clone(),
            port: server.port,
            path,
        },
        uri_supported,
        make_and_model: opt_text(g, "printer-make-and-model"),
        info: opt_text(g, "printer-info"),
        location: opt_text(g, "printer-location"),
        state,
        state_reasons: g
            .strings("printer-state-reasons")
            .into_iter()
            .filter(|r| r != "none")
            .collect(),
        is_default: default == Some(name.as_str()),
        name,
    })
}

/// Reads the queues of a CUPS-Get-Printers response, in reply order.
pub fn queues_from_response(
    resp: &Message,
    server: &Endpoint,
    default: Option<&str>,
) -> Vec<CupsQueue> {
    resp.groups_of(group::PRINTER)
        .filter_map(|g| queue_from_group(g, server, default))
        .collect()
}

/// Returns the queue of the last `Default` line of lpoptions text
/// (`Default <queue>[/<instance>] [options]`).
fn lpoptions_default(text: &str) -> Option<String> {
    text.lines()
        .filter_map(|l| {
            let mut words = l.split_whitespace();
            match (words.next(), words.next()) {
                (Some(k), Some(dest)) if k.eq_ignore_ascii_case("default") => {
                    Some(dest.split('/').next().unwrap_or(dest).to_owned())
                }
                _ => None,
            }
        })
        .next_back()
}

/// Returns the default queue the user chose on this computer, before the
/// server default: `LPDEST`, `PRINTER`, then the `Default` line of
/// `~/.cups/lpoptions` and `/etc/cups/lpoptions`.
fn client_default() -> Option<String> {
    for var in ["LPDEST", "PRINTER"] {
        if let Ok(v) = std::env::var(var) {
            let v = v.trim();
            if !v.is_empty() {
                return Some(v.split('/').next().unwrap_or(v).to_owned());
            }
        }
    }
    let mut files = Vec::new();
    if let Some(home) = std::env::var_os("HOME") {
        files.push(PathBuf::from(home).join(".cups/lpoptions"));
    }
    files.push(PathBuf::from("/etc/cups/lpoptions"));
    files.into_iter().find_map(|f| {
        // lpoptions files are small; a larger one is not read.
        let meta = std::fs::metadata(&f).ok()?;
        if meta.len() > 1024 * 1024 {
            return None;
        }
        lpoptions_default(&std::fs::read_to_string(f).ok()?)
    })
}

/// Lists the queues of the CUPS server at `server`. A server without
/// queues gives an empty list.
pub fn queues_at(server: &Endpoint, timeout: Duration) -> Result<Vec<CupsQueue>> {
    let resp = match server.cups_get_printers(&QUEUE_ATTRIBUTES, timeout) {
        Ok(r) => r,
        // CUPS answers not-found when it has no destinations.
        Err(Error::IppStatus {
            code: status::NOT_FOUND,
            ..
        }) => return Ok(Vec::new()),
        Err(e) => return Err(e),
    };
    let names: Vec<String> = resp
        .groups_of(group::PRINTER)
        .filter_map(|g| g.text("printer-name").map(str::to_owned))
        .collect();
    let default = match client_default().filter(|d| names.contains(d)) {
        Some(d) => Some(d),
        None => server
            .cups_get_default(&["printer-name"], timeout)
            .ok()
            .filter(Message::is_success)
            .and_then(|m| {
                m.group(group::PRINTER)
                    .and_then(|g| g.text("printer-name"))
                    .map(str::to_owned)
            }),
    };
    Ok(queues_from_response(&resp, server, default.as_deref()))
}

/// Lists the queues of the local CUPS server (`localhost:631`).
pub fn cups_queues() -> Result<Vec<CupsQueue>> {
    queues_at(&Endpoint::cups_server(), CUPS_TIMEOUT)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn reply() -> Message {
        let mut m = Message::request(0, 1, None);
        for (name, uri, state) in [
            ("Office", "ipp://desk.local:631/printers/Office", 3),
            ("Labels", "ipps://desk.local/classes/Labels", 5),
            ("bad name", "ipp://x/printers/bad", 3),
            ("Plain", "file:///dev/null", 4),
        ] {
            m.groups.push(Group::new(group::PRINTER));
            let g = m.groups.last_mut().unwrap();
            g.push("printer-name", vec![IppValue::Name(name.into())]);
            g.push("printer-uri-supported", vec![IppValue::Uri(uri.into())]);
            g.push("printer-state", vec![IppValue::Enum(state)]);
            g.push(
                "printer-state-reasons",
                vec![
                    IppValue::Keyword("none".into()),
                    IppValue::Keyword("paused".into()),
                ],
            );
            g.push(
                "printer-info",
                vec![IppValue::Text(format!(" {name} info "))],
            );
        }
        crate::ipp::decode(&m.encode()).unwrap()
    }

    #[test]
    fn reads_queues() {
        let server = Endpoint::cups_server();
        let q = queues_from_response(&reply(), &server, Some("Labels"));
        let names: Vec<_> = q.iter().map(|q| q.name.as_str()).collect();
        assert_eq!(names, ["Office", "Labels", "Plain"]);
        assert_eq!(q[0].uri.to_string(), "ipp://localhost:631/printers/Office");
        assert_eq!(q[1].uri.to_string(), "ipp://localhost:631/classes/Labels");
        assert_eq!(q[2].uri.to_string(), "ipp://localhost:631/printers/Plain");
        assert_eq!(q[0].state, PrinterState::Idle);
        assert_eq!(q[1].state, PrinterState::Stopped);
        assert_eq!(q[0].state_reasons, ["paused"]);
        assert_eq!(q[0].info.as_deref(), Some("Office info"));
        assert_eq!(q[0].location, None);
        assert!(!q[0].is_default && q[1].is_default);
    }

    #[test]
    fn lpoptions() {
        assert_eq!(
            lpoptions_default("Dest A\nDefault Office/draft sides=one-sided\n"),
            Some("Office".into())
        );
        assert_eq!(lpoptions_default("Dest A media=a4\n"), None);
        assert_eq!(
            lpoptions_default("Default A\nDefault B\n"),
            Some("B".into())
        );
    }
}
