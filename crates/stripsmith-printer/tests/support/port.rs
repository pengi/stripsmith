//! Ports for test servers that bind their port themselves, such as
//! `ippeveprinter`. Shared by the test crates of the workspace.

use std::net::TcpListener;

/// First port of the pairs [`PortLease`] hands out. The range ends below
/// the ephemeral ports, which the system gives to any connection.
const FIRST: u16 = 20_000;
const PAIRS: u16 = 6_000;

/// Port no other test uses while the lease lives, across processes.
///
/// A port found by binding port 0 is free again before the server binds it:
/// two tests can get the same one, and the second then talks to the server
/// of the first. A lease holds a listener on the port below instead, which
/// keeps every other lease off the pair.
#[derive(Debug)]
pub struct PortLease {
    port: u16,
    _lock: TcpListener,
}

impl PortLease {
    /// Leases a port on which nothing listens.
    pub fn take() -> Self {
        // Processes start at different pairs, so most first tries succeed.
        let start = (std::process::id() % u32::from(PAIRS)) as u16;
        (0..PAIRS)
            .map(|n| FIRST + (start + n) % PAIRS * 2)
            .find_map(|lock_port| {
                let lock = TcpListener::bind(("127.0.0.1", lock_port)).ok()?;
                let port = lock_port + 1;
                TcpListener::bind(("127.0.0.1", port)).ok()?;
                Some(Self { port, _lock: lock })
            })
            .expect("[test error]: Missing free port")
    }

    pub fn port(&self) -> u16 {
        self.port
    }
}
