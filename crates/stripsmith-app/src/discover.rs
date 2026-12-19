//! Printer discovery: mDNS browsing for network printers and the queues of
//! the local CUPS server.
//!
//! Each row is one printer configuration (kind and URI); the discovery
//! method is not part of it. Rules per mDNS record:
//!
//! - `_ipp._tcp`: a model (TXT `ty`, else `product`) of the device profile
//!   table gives a P-touch row `tcp://host`; TXT `pdl` listing
//!   `image/pwg-raster` or `application/pdf` gives a page row
//!   `ipp://host:port/<rp>`. Both apply to a P-touch that also prints
//!   pages; neither to other printers.
//! - `_pdl-datastream._tcp`: a P-touch row `tcp://host[:port]` for a model
//!   of the device profile table only.
//!
//! CUPS queues give system rows `ipp://localhost:631/printers/<queue>`;
//! an unreachable CUPS server gives none. Records that give the same
//! configuration are one row.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use mdns_sd::{ServiceDaemon, ServiceEvent};
use serde::Serialize;
use stripsmith_model::device_profile_by_model;
use stripsmith_printer::page::caps::{PDF, PWG_RASTER};
use stripsmith_printer::uri::DEFAULT_IPP_PATH;
use stripsmith_printer::{CupsQueue, PrinterUri, cups_queues};

use crate::config::PrinterKind;
use crate::error::AppError;

const IPP_SERVICE: &str = "_ipp._tcp";
const RAW_SERVICE: &str = "_pdl-datastream._tcp";
const SERVICE_TYPES: [&str; 2] = ["_ipp._tcp.local.", "_pdl-datastream._tcp.local."];
const RAW_PORT: u16 = 9100;

/// Kind of a discovered configuration.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum DiscoveredKind {
    /// Brother P-touch raster over `tcp://`.
    Ptouch,
    /// Driverless page printer over `ipp://` (IPP Everywhere).
    Page,
    /// Queue of the local CUPS server, printing through the system driver.
    System {
        /// The queue is the default destination of the CUPS client.
        is_default: bool,
    },
}

impl DiscoveredKind {
    /// Returns the configuration kind the row is added as.
    pub fn printer_kind(self) -> PrinterKind {
        match self {
            Self::Ptouch => PrinterKind::Ptouch,
            Self::Page | Self::System { .. } => PrinterKind::Page,
        }
    }

    /// Returns `ptouch`, `page`, `system` or `system default`.
    pub fn label(self) -> &'static str {
        match self {
            Self::Ptouch => "ptouch",
            Self::Page => "page",
            Self::System { is_default: false } => "system",
            Self::System { is_default: true } => "system default",
        }
    }
}

/// Printer configuration found by discovery.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct DiscoveredPrinter {
    /// Service instance name, or the CUPS queue name.
    pub name: String,
    pub host: String,
    /// URI to configure for this printer.
    pub uri: String,
    pub kind: DiscoveredKind,
}

/// Resolved mDNS record before grouping.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct Resolved {
    /// Service instance name.
    pub name: String,
    pub host: String,
    /// Service type without `.local.`, e.g. `_ipp._tcp`.
    pub service: String,
    pub port: u16,
    /// TXT `rp`: resource path of the IPP service, without leading `/`.
    pub rp: Option<String>,
    /// TXT `ty`, else `product` without its parentheses.
    pub model: Option<String>,
    /// TXT `pdl`: document formats, lowercase.
    pub pdl: Vec<String>,
}

impl Resolved {
    /// Tells whether the advertised model is in the device profile table.
    fn is_ptouch(&self) -> bool {
        self.model
            .as_deref()
            .is_some_and(|m| device_profile_by_model(m).is_some())
    }

    /// Returns the configurations the record gives (see the module rules).
    fn configurations(&self) -> Vec<(DiscoveredKind, String)> {
        let mut out = Vec::new();
        let ptouch = self.is_ptouch();
        if self.service == RAW_SERVICE {
            if ptouch {
                let uri = if self.port == RAW_PORT {
                    format!("tcp://{}", self.host)
                } else {
                    format!("tcp://{}:{}", self.host, self.port)
                };
                out.push((DiscoveredKind::Ptouch, uri));
            }
            return out;
        }
        if self.service == IPP_SERVICE {
            // IPP advertises port 631, which is not the raw print port.
            if ptouch {
                out.push((DiscoveredKind::Ptouch, format!("tcp://{}", self.host)));
            }
            if self.pdl.iter().any(|f| f == PWG_RASTER || f == PDF) {
                let path = match self.rp.as_deref().map(|p| p.trim_matches('/')) {
                    Some(p) if !p.is_empty() => format!("/{p}"),
                    _ => DEFAULT_IPP_PATH.to_owned(),
                };
                let uri = PrinterUri::Ipp {
                    host: self.host.clone(),
                    port: self.port,
                    path,
                };
                out.push((DiscoveredKind::Page, uri.to_string()));
            }
        }
        out
    }
}

/// Returns the model of TXT `ty`, else of `product` (`(PT-P750W)`).
pub fn txt_model(ty: Option<&str>, product: Option<&str>) -> Option<String> {
    let clean = |s: &str| {
        let s = s
            .trim()
            .trim_start_matches('(')
            .trim_end_matches(')')
            .trim();
        (!s.is_empty()).then(|| s.to_owned())
    };
    ty.and_then(clean).or_else(|| product.and_then(clean))
}

/// Returns the formats of TXT `pdl`, lowercase.
pub fn txt_pdl(pdl: Option<&str>) -> Vec<String> {
    pdl.map(|p| {
        p.split(',')
            .map(|f| f.trim().to_ascii_lowercase())
            .filter(|f| !f.is_empty())
            .collect()
    })
    .unwrap_or_default()
}

/// Groups mDNS records and CUPS queues into one row per configuration
/// (kind and URI). A row takes the name of its `_pdl-datastream._tcp`
/// record when present, since that is the raw print service; otherwise the
/// first name in sorted order. The result is sorted by name, then URI.
pub fn group(
    resolved: impl IntoIterator<Item = Resolved>,
    queues: &[CupsQueue],
) -> Vec<DiscoveredPrinter> {
    let mut by_config: BTreeMap<(String, DiscoveredKind), Vec<Resolved>> = BTreeMap::new();
    for r in resolved {
        for (kind, uri) in r.configurations() {
            by_config.entry((uri, kind)).or_default().push(r.clone());
        }
    }
    let mut printers: Vec<DiscoveredPrinter> = by_config
        .into_iter()
        .map(|((uri, kind), mut records)| {
            records.sort_by(|a, b| (&a.name, &a.service).cmp(&(&b.name, &b.service)));
            let named = records
                .iter()
                .find(|r| r.service == RAW_SERVICE)
                .unwrap_or(&records[0]);
            DiscoveredPrinter {
                name: named.name.clone(),
                host: named.host.clone(),
                uri,
                kind,
            }
        })
        .collect();
    for q in queues {
        let row = DiscoveredPrinter {
            name: q.name.clone(),
            host: q.uri.host().unwrap_or_default().to_owned(),
            uri: q.uri.to_string(),
            kind: DiscoveredKind::System {
                is_default: q.is_default,
            },
        };
        if !printers
            .iter()
            .any(|p| p.uri == row.uri && p.kind == row.kind)
        {
            printers.push(row);
        }
    }
    printers.sort();
    printers
}

/// Browses mDNS for `timeout` and lists the local CUPS queues; returns one
/// row per configuration. CUPS being unreachable is not an error.
pub fn discover(timeout: Duration) -> Result<Vec<DiscoveredPrinter>, AppError> {
    let err = |e: mdns_sd::Error| AppError::Discover(format!("Cannot browse mDNS: {e}"));
    let daemon = ServiceDaemon::new().map_err(err)?;
    let receivers = SERVICE_TYPES
        .iter()
        .map(|t| daemon.browse(t).map(|rx| (*t, rx)))
        .collect::<Result<Vec<_>, _>>()
        .map_err(err)?;
    // The CUPS listing runs while mDNS answers arrive.
    let cups = std::thread::spawn(|| cups_queues().unwrap_or_default());
    let mut found = Vec::new();
    let deadline = Instant::now() + timeout;
    while Instant::now() < deadline {
        for (ty, rx) in &receivers {
            while let Ok(event) = rx.try_recv() {
                if let ServiceEvent::ServiceResolved(info) = event {
                    let host = info.get_hostname().trim_end_matches('.').to_owned();
                    let name = info
                        .get_fullname()
                        .split_once("._")
                        .map_or(info.get_fullname(), |(n, _)| n)
                        .to_owned();
                    found.push(Resolved {
                        name,
                        host,
                        service: ty.trim_end_matches(".local.").to_owned(),
                        port: info.get_port(),
                        rp: info.get_property_val_str("rp").map(str::to_owned),
                        model: txt_model(
                            info.get_property_val_str("ty"),
                            info.get_property_val_str("product"),
                        ),
                        pdl: txt_pdl(info.get_property_val_str("pdl")),
                    });
                }
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = daemon.shutdown();
    let queues = cups.join().unwrap_or_default();
    Ok(group(found, &queues))
}

#[cfg(test)]
mod tests {
    use super::*;
    use stripsmith_printer::PrinterState;

    const PAGE_PDL: &str = "application/octet-stream,image/urf,image/pwg-raster,application/pdf";

    fn rec(name: &str, host: &str, service: &str, port: u16) -> Resolved {
        Resolved {
            name: name.into(),
            host: host.into(),
            service: service.into(),
            port,
            ..Resolved::default()
        }
    }

    fn ptouch(r: Resolved) -> Resolved {
        Resolved {
            model: txt_model(None, Some("(PT-P750W)")),
            ..r
        }
    }

    fn printing_pages(r: Resolved, rp: &str) -> Resolved {
        Resolved {
            rp: Some(rp.into()),
            pdl: txt_pdl(Some(PAGE_PDL)),
            ..r
        }
    }

    fn rows(out: &[DiscoveredPrinter]) -> Vec<(&str, &str, DiscoveredKind)> {
        out.iter()
            .map(|p| (p.name.as_str(), p.uri.as_str(), p.kind))
            .collect()
    }

    #[test]
    fn same_ptouch_on_both_services_is_one_row() {
        let out = group(
            [
                ptouch(rec("Label (ipp)", "label.local", IPP_SERVICE, 631)),
                ptouch(rec("Label", "label.local", RAW_SERVICE, 9100)),
            ],
            &[],
        );
        assert_eq!(
            rows(&out),
            [("Label", "tcp://label.local", DiscoveredKind::Ptouch)]
        );
    }

    /// A laser printer on IPP and the raw port, with a model outside the
    /// device profile table, is one page row: never a `tcp://` row.
    #[test]
    fn laser_printer_is_one_page_row() {
        let laser = |r: Resolved| Resolved {
            model: txt_model(Some("Brother HL-L2350DW series"), Some("(HL-L2350DW)")),
            ..r
        };
        let out = group(
            [
                laser(printing_pages(
                    rec("Laser", "BRN123.local", IPP_SERVICE, 631),
                    "ipp/print",
                )),
                laser(rec("Laser", "BRN123.local", RAW_SERVICE, 9100)),
            ],
            &[],
        );
        assert_eq!(
            rows(&out),
            [(
                "Laser",
                "ipp://BRN123.local:631/ipp/print",
                DiscoveredKind::Page
            )]
        );
        assert_eq!(out[0].kind.printer_kind(), PrinterKind::Page);
    }

    #[test]
    fn ptouch_with_page_formats_gives_both_rows() {
        let ipp = printing_pages(ptouch(rec("Label", "label.local", IPP_SERVICE, 631)), "");
        let out = group(
            [ipp, ptouch(rec("Label", "label.local", RAW_SERVICE, 9100))],
            &[],
        );
        assert_eq!(
            rows(&out),
            [
                (
                    "Label",
                    "ipp://label.local:631/ipp/print",
                    DiscoveredKind::Page
                ),
                ("Label", "tcp://label.local", DiscoveredKind::Ptouch),
            ]
        );
    }

    #[test]
    fn unknown_printers_without_page_formats_give_no_rows() {
        let out = group(
            [
                rec("Scanner", "s.local", IPP_SERVICE, 631),
                rec("Raw", "r.local", RAW_SERVICE, 9100),
            ],
            &[],
        );
        assert!(out.is_empty(), "{out:?}");
    }

    #[test]
    fn two_printers_are_two_rows() {
        let out = group(
            [
                ptouch(rec("B", "b.local", IPP_SERVICE, 631)),
                ptouch(rec("A", "a.local", IPP_SERVICE, 631)),
                ptouch(rec("A", "a.local", IPP_SERVICE, 631)),
            ],
            &[],
        );
        let names: Vec<_> = out.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["A", "B"]);
    }

    #[test]
    fn custom_raw_port_is_a_separate_row() {
        let out = group(
            [
                ptouch(rec("P", "p.local", IPP_SERVICE, 631)),
                ptouch(rec("P", "p.local", RAW_SERVICE, 9101)),
            ],
            &[],
        );
        let uris: Vec<_> = out.iter().map(|p| p.uri.as_str()).collect();
        assert_eq!(uris, ["tcp://p.local", "tcp://p.local:9101"]);
    }

    #[test]
    fn cups_queues_are_system_rows() {
        let queue = |name: &str, is_default: bool| CupsQueue {
            name: name.into(),
            uri: format!("ipp://localhost:631/printers/{name}")
                .parse()
                .unwrap(),
            uri_supported: Vec::new(),
            make_and_model: None,
            info: None,
            location: None,
            state: PrinterState::Idle,
            state_reasons: Vec::new(),
            is_default,
        };
        // A network row of the same printer stays separate: another
        // configuration.
        let out = group(
            [printing_pages(
                rec("Office", "office.local", IPP_SERVICE, 631),
                "/ipp/print",
            )],
            &[
                queue("Office", true),
                queue("Draft", false),
                queue("Draft", false),
            ],
        );
        assert_eq!(
            rows(&out),
            [
                (
                    "Draft",
                    "ipp://localhost:631/printers/Draft",
                    DiscoveredKind::System { is_default: false }
                ),
                (
                    "Office",
                    "ipp://localhost:631/printers/Office",
                    DiscoveredKind::System { is_default: true }
                ),
                (
                    "Office",
                    "ipp://office.local:631/ipp/print",
                    DiscoveredKind::Page
                ),
            ]
        );
        assert_eq!(out[0].host, "localhost");
    }

    #[test]
    fn txt_values() {
        assert_eq!(
            txt_model(None, Some("(PT-P750W)")).as_deref(),
            Some("PT-P750W")
        );
        assert_eq!(
            txt_model(Some("Brother PT-P750W"), Some("(x)")).as_deref(),
            Some("Brother PT-P750W")
        );
        assert_eq!(txt_model(Some(" "), None), None);
        assert_eq!(
            txt_pdl(Some("Image/PWG-Raster, application/pdf")),
            ["image/pwg-raster", "application/pdf"]
        );
    }
}
