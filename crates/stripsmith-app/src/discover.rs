//! mDNS browsing for network printers.

use std::collections::BTreeSet;
use std::time::{Duration, Instant};

use mdns_sd::{ServiceDaemon, ServiceEvent};
use serde::Serialize;

use crate::error::AppError;

const SERVICE_TYPES: [&str; 2] = ["_ipp._tcp.local.", "_pdl-datastream._tcp.local."];
const RAW_PORT: u16 = 9100;

/// Network printer found by mDNS.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Serialize)]
pub struct DiscoveredPrinter {
    /// Service instance name.
    pub name: String,
    pub host: String,
    pub port: u16,
    /// Service type without `.local.`, e.g. `_ipp._tcp`.
    pub service: String,
    /// URI to configure for this printer.
    pub uri: String,
}

/// Browses for `timeout` and returns the resolved services, sorted and
/// deduplicated.
pub fn discover(timeout: Duration) -> Result<Vec<DiscoveredPrinter>, AppError> {
    let err = |e: mdns_sd::Error| AppError::Discover(format!("Cannot browse mDNS: {e}"));
    let daemon = ServiceDaemon::new().map_err(err)?;
    let receivers = SERVICE_TYPES
        .iter()
        .map(|t| daemon.browse(t).map(|rx| (*t, rx)))
        .collect::<Result<Vec<_>, _>>()
        .map_err(err)?;
    let mut found = BTreeSet::new();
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
                    let port = info.get_port();
                    // IPP advertises port 631, which is not the print port;
                    // only a raw-port advertisement names a custom port.
                    let uri = if *ty == SERVICE_TYPES[1] && port != RAW_PORT {
                        format!("tcp://{host}:{port}")
                    } else {
                        format!("tcp://{host}")
                    };
                    found.insert(DiscoveredPrinter {
                        name,
                        host,
                        port,
                        service: ty.trim_end_matches(".local.").to_owned(),
                        uri,
                    });
                }
            }
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    let _ = daemon.shutdown();
    Ok(found.into_iter().collect())
}
