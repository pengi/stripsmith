//! mDNS browsing for network printers.

use std::collections::BTreeMap;
use std::time::{Duration, Instant};

use mdns_sd::{ServiceDaemon, ServiceEvent};
use serde::Serialize;

use crate::error::AppError;

const SERVICE_TYPES: [&str; 2] = ["_ipp._tcp.local.", "_pdl-datastream._tcp.local."];
const RAW_SERVICE: &str = "_pdl-datastream._tcp";
const RAW_PORT: u16 = 9100;

/// Network printer configuration found by mDNS.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct DiscoveredPrinter {
    /// Service instance name.
    pub name: String,
    pub host: String,
    /// URI to configure for this printer.
    pub uri: String,
}

/// Resolved mDNS record before grouping.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Resolved {
    /// Service instance name.
    pub name: String,
    pub host: String,
    /// Service type without `.local.`, e.g. `_ipp._tcp`.
    pub service: String,
    pub port: u16,
}

impl Resolved {
    /// Computes the URI to configure for this record.
    fn uri(&self) -> String {
        // IPP advertises port 631, which is not the print port; only a
        // raw-port advertisement names a custom port.
        if self.service == RAW_SERVICE && self.port != RAW_PORT {
            format!("tcp://{}:{}", self.host, self.port)
        } else {
            format!("tcp://{}", self.host)
        }
    }
}

/// Groups records by URI so records that give the same configuration are
/// listed once. The group takes the name of its `_pdl-datastream._tcp`
/// record when present, since that is the print service; otherwise the
/// first name in sorted order. The result is sorted by name, then URI.
pub fn group(resolved: impl IntoIterator<Item = Resolved>) -> Vec<DiscoveredPrinter> {
    let mut by_uri: BTreeMap<String, Vec<Resolved>> = BTreeMap::new();
    for r in resolved {
        by_uri.entry(r.uri()).or_default().push(r);
    }
    let mut printers: Vec<DiscoveredPrinter> = by_uri
        .into_iter()
        .map(|(uri, mut records)| {
            records.sort_by(|a, b| (&a.name, &a.service).cmp(&(&b.name, &b.service)));
            let named = records
                .iter()
                .find(|r| r.service == RAW_SERVICE)
                .unwrap_or(&records[0]);
            let (name, host) = (named.name.clone(), named.host.clone());
            DiscoveredPrinter { name, host, uri }
        })
        .collect();
    printers.sort();
    printers
}

/// Browses for `timeout` and returns the printers found, one per URI.
pub fn discover(timeout: Duration) -> Result<Vec<DiscoveredPrinter>, AppError> {
    let err = |e: mdns_sd::Error| AppError::Discover(format!("Cannot browse mDNS: {e}"));
    let daemon = ServiceDaemon::new().map_err(err)?;
    let receivers = SERVICE_TYPES
        .iter()
        .map(|t| daemon.browse(t).map(|rx| (*t, rx)))
        .collect::<Result<Vec<_>, _>>()
        .map_err(err)?;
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
                    });
                }
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = daemon.shutdown();
    Ok(group(found))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn rec(name: &str, host: &str, service: &str, port: u16) -> Resolved {
        Resolved {
            name: name.into(),
            host: host.into(),
            service: service.into(),
            port,
        }
    }

    #[test]
    fn same_printer_on_both_services_is_one_entry() {
        let out = group([
            rec("Laser (ipp)", "laser.local", "_ipp._tcp", 631),
            rec("Laser", "laser.local", "_pdl-datastream._tcp", 9100),
        ]);
        assert_eq!(out.len(), 1);
        assert_eq!(out[0].name, "Laser");
        assert_eq!(out[0].uri, "tcp://laser.local");
    }

    #[test]
    fn two_printers_are_two_entries() {
        let out = group([
            rec("B", "b.local", "_ipp._tcp", 631),
            rec("A", "a.local", "_ipp._tcp", 631),
            rec("A", "a.local", "_ipp._tcp", 631),
        ]);
        let names: Vec<_> = out.iter().map(|p| p.name.as_str()).collect();
        assert_eq!(names, ["A", "B"]);
    }

    #[test]
    fn custom_raw_port_is_a_separate_entry() {
        let out = group([
            rec("P", "p.local", "_ipp._tcp", 631),
            rec("P", "p.local", "_pdl-datastream._tcp", 9101),
        ]);
        let uris: Vec<_> = out.iter().map(|p| p.uri.as_str()).collect();
        assert_eq!(uris, ["tcp://p.local", "tcp://p.local:9101"]);
    }
}
