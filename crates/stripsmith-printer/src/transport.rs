//! Byte transports to a printer: raw TCP, file dump and an in-memory buffer
//! for tests.

use std::fs::{File, OpenOptions};
use std::io::{ErrorKind, Read, Write};
use std::net::{Shutdown, SocketAddr, TcpStream, ToSocketAddrs};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard};
use std::time::Duration;

use crate::error::{Error, Result};
use crate::uri::PrinterUri;

/// Connect timeout. The printer sleeps when idle and then drops SYNs; 5 s is
/// long enough for an awake printer on Wi-Fi (connects took < 100 ms in the
/// spike) and short enough to report a sleeping one quickly.
pub const CONNECT_TIMEOUT: Duration = Duration::from_secs(5);

/// Timeout of each write call. Writes go out in [`WRITE_CHUNK`] pieces, so
/// the timeout bounds a stall, not the whole job.
pub const WRITE_TIMEOUT: Duration = Duration::from_secs(5);

/// Size of each write call on a socket.
const WRITE_CHUNK: usize = 4096;

/// A byte channel to one printer, open for one job.
pub trait Transport {
    /// Sends all of `bytes`.
    fn send(&mut self, bytes: &[u8]) -> Result<()>;

    /// Reads available bytes into `buf`, waiting at most `timeout`. Returns
    /// 0 when nothing arrived in time or the peer closed the connection.
    fn receive(&mut self, buf: &mut [u8], timeout: Duration) -> Result<usize>;

    /// Returns a short description for messages, e.g. `tcp://host:9100`.
    fn describe(&self) -> String;
}

/// Opens a new [`Transport`] per job. The driver opens one connection per
/// job: chain printing works across connections (plan, "Print
/// experiments"), and a held connection would keep the printer awake.
pub trait Connector {
    fn open(&self) -> Result<Box<dyn Transport>>;

    fn describe(&self) -> String;
}

/// Timeouts of a TCP connection.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct TcpOptions {
    pub connect_timeout: Duration,
    pub write_timeout: Duration,
}

impl Default for TcpOptions {
    fn default() -> Self {
        Self {
            connect_timeout: CONNECT_TIMEOUT,
            write_timeout: WRITE_TIMEOUT,
        }
    }
}

/// Resolves `host:port` to its first socket address.
pub(crate) fn resolve(host: &str, port: u16) -> Result<SocketAddr> {
    (host, port)
        .to_socket_addrs()
        .map_err(|e| Error::Connect {
            host: host.to_owned(),
            source: e,
        })?
        .next()
        .ok_or_else(|| Error::Connect {
            host: host.to_owned(),
            source: std::io::Error::new(ErrorKind::NotFound, "no address for host"),
        })
}

/// Connects with `timeout`, mapping a timeout to [`Error::Unreachable`].
pub(crate) fn connect_tcp(host: &str, port: u16, timeout: Duration) -> Result<TcpStream> {
    let addr = resolve(host, port)?;
    TcpStream::connect_timeout(&addr, timeout).map_err(|e| connect_error(host, timeout, e))
}

/// Maps a connect failure: a timeout means no answer at all, which is how
/// the sleeping printer behaves.
pub(crate) fn connect_error(host: &str, timeout: Duration, e: std::io::Error) -> Error {
    match e.kind() {
        ErrorKind::TimedOut | ErrorKind::WouldBlock => Error::Unreachable {
            host: host.to_owned(),
            timeout,
        },
        _ => Error::Connect {
            host: host.to_owned(),
            source: e,
        },
    }
}

/// Raw TCP connection to the print port.
#[derive(Debug)]
pub struct TcpTransport {
    stream: TcpStream,
    host: String,
    port: u16,
}

impl TcpTransport {
    /// Connects to `host:port`.
    pub fn connect(host: &str, port: u16, options: TcpOptions) -> Result<Self> {
        let stream = connect_tcp(host, port, options.connect_timeout)?;
        stream
            .set_write_timeout(Some(options.write_timeout))
            .map_err(|e| Error::io("Cannot set write timeout", e))?;
        stream
            .set_nodelay(true)
            .map_err(|e| Error::io("Cannot set TCP_NODELAY", e))?;
        Ok(Self {
            stream,
            host: host.to_owned(),
            port,
        })
    }
}

impl Transport for TcpTransport {
    fn send(&mut self, bytes: &[u8]) -> Result<()> {
        let what = self.describe();
        for chunk in bytes.chunks(WRITE_CHUNK) {
            self.stream
                .write_all(chunk)
                .map_err(|e| Error::io(format!("Cannot send to {what}"), e))?;
        }
        self.stream
            .flush()
            .map_err(|e| Error::io(format!("Cannot send to {what}"), e))
    }

    fn receive(&mut self, buf: &mut [u8], timeout: Duration) -> Result<usize> {
        // A zero timeout means "block forever" to set_read_timeout.
        let timeout = timeout.max(Duration::from_millis(1));
        self.stream
            .set_read_timeout(Some(timeout))
            .map_err(|e| Error::io("Cannot set read timeout", e))?;
        loop {
            match self.stream.read(buf) {
                Ok(n) => return Ok(n),
                Err(e) if e.kind() == ErrorKind::Interrupted => {}
                Err(e) if matches!(e.kind(), ErrorKind::WouldBlock | ErrorKind::TimedOut) => {
                    return Ok(0);
                }
                Err(e) => {
                    return Err(Error::io(
                        format!("Cannot read from {}", self.describe()),
                        e,
                    ));
                }
            }
        }
    }

    fn describe(&self) -> String {
        PrinterUri::Tcp {
            host: self.host.clone(),
            port: self.port,
        }
        .to_string()
    }
}

impl Drop for TcpTransport {
    fn drop(&mut self) {
        // Signals end of data; the kernel still delivers queued bytes.
        let _ = self.stream.shutdown(Shutdown::Write);
    }
}

/// Connector for a raw TCP print port.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TcpConnector {
    pub host: String,
    pub port: u16,
    pub options: TcpOptions,
}

impl Connector for TcpConnector {
    fn open(&self) -> Result<Box<dyn Transport>> {
        Ok(Box::new(TcpTransport::connect(
            &self.host,
            self.port,
            self.options,
        )?))
    }

    fn describe(&self) -> String {
        PrinterUri::Tcp {
            host: self.host.clone(),
            port: self.port,
        }
        .to_string()
    }
}

/// Appends everything sent to a file, so a whole session can be dumped.
#[derive(Debug)]
pub struct FileTransport {
    file: File,
    path: PathBuf,
}

impl FileTransport {
    /// Opens `path` for appending, creating it if needed.
    pub fn open(path: &Path) -> Result<Self> {
        let file = OpenOptions::new()
            .create(true)
            .append(true)
            .open(path)
            .map_err(|e| Error::io(format!("Cannot open `{}`", path.display()), e))?;
        Ok(Self {
            file,
            path: path.to_owned(),
        })
    }
}

impl Transport for FileTransport {
    fn send(&mut self, bytes: &[u8]) -> Result<()> {
        self.file
            .write_all(bytes)
            .and_then(|()| self.file.flush())
            .map_err(|e| Error::io(format!("Cannot write `{}`", self.path.display()), e))
    }

    fn receive(&mut self, _buf: &mut [u8], _timeout: Duration) -> Result<usize> {
        Ok(0)
    }

    fn describe(&self) -> String {
        PrinterUri::File {
            path: self.path.clone(),
        }
        .to_string()
    }
}

/// Connector that appends to a dump file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileConnector {
    pub path: PathBuf,
}

impl Connector for FileConnector {
    fn open(&self) -> Result<Box<dyn Transport>> {
        Ok(Box::new(FileTransport::open(&self.path)?))
    }

    fn describe(&self) -> String {
        PrinterUri::File {
            path: self.path.clone(),
        }
        .to_string()
    }
}

#[derive(Debug, Default)]
struct MemoryState {
    sent: Vec<u8>,
    opened: usize,
}

/// In-memory transport for tests. Clones share one buffer; as a
/// [`Connector`] it hands out clones and counts the connections opened.
#[derive(Debug, Clone, Default)]
pub struct MemoryTransport {
    state: Arc<Mutex<MemoryState>>,
}

impl MemoryTransport {
    pub fn new() -> Self {
        Self::default()
    }

    fn lock(&self) -> MutexGuard<'_, MemoryState> {
        // A panic in another test thread must not hide the bytes.
        self.state
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Returns a copy of all bytes sent so far.
    pub fn sent(&self) -> Vec<u8> {
        self.lock().sent.clone()
    }

    /// Returns and clears the bytes sent so far.
    pub fn take(&self) -> Vec<u8> {
        std::mem::take(&mut self.lock().sent)
    }

    /// Returns how many connections were opened through [`Connector::open`].
    pub fn connections(&self) -> usize {
        self.lock().opened
    }
}

impl Transport for MemoryTransport {
    fn send(&mut self, bytes: &[u8]) -> Result<()> {
        self.lock().sent.extend_from_slice(bytes);
        Ok(())
    }

    fn receive(&mut self, _buf: &mut [u8], _timeout: Duration) -> Result<usize> {
        Ok(0)
    }

    fn describe(&self) -> String {
        "memory".to_owned()
    }
}

impl Connector for MemoryTransport {
    fn open(&self) -> Result<Box<dyn Transport>> {
        self.lock().opened += 1;
        Ok(Box::new(self.clone()))
    }

    fn describe(&self) -> String {
        "memory".to_owned()
    }
}

/// Connector of a page printer URI. Page printers take documents over IPP
/// ([`crate::page`]), not raw bytes, so opening fails.
#[derive(Debug, Clone)]
pub struct PagePrinterConnector {
    pub uri: PrinterUri,
}

impl Connector for PagePrinterConnector {
    fn open(&self) -> Result<Box<dyn Transport>> {
        Err(Error::NotRawPrinter(self.uri.to_string()))
    }

    fn describe(&self) -> String {
        self.uri.to_string()
    }
}

/// Returns the connector for a URI with default TCP timeouts. An `ipp://`
/// URI gets a [`PagePrinterConnector`], which refuses to open.
pub fn connector_for(uri: &PrinterUri) -> Box<dyn Connector + Send + Sync> {
    match uri {
        PrinterUri::Ipp { .. } => Box::new(PagePrinterConnector { uri: uri.clone() }),
        PrinterUri::Tcp { host, port } => Box::new(TcpConnector {
            host: host.clone(),
            port: *port,
            options: TcpOptions::default(),
        }),
        PrinterUri::File { path } => Box::new(FileConnector { path: path.clone() }),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::net::TcpListener;

    #[test]
    fn page_printer_refuses_raw_bytes() {
        let uri: PrinterUri = "ipp://localhost/printers/q".parse().unwrap();
        let e = connector_for(&uri).open().err().unwrap();
        assert_eq!(
            e.to_string(),
            "[printer error]: Cannot send raw printer data to page printer `ipp://localhost:631/printers/q`"
        );
    }

    #[test]
    fn memory_shares_buffer() {
        let m = MemoryTransport::new();
        let mut t = m.open().unwrap();
        t.send(b"ab").unwrap();
        let mut t2 = m.open().unwrap();
        t2.send(b"c").unwrap();
        assert_eq!(m.sent(), b"abc");
        assert_eq!(m.connections(), 2);
        assert_eq!(m.take(), b"abc");
        assert!(m.sent().is_empty());
    }

    #[test]
    fn file_appends() {
        let dir = std::env::temp_dir().join(format!("stripsmith-ft-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("dump.bin");
        let _ = std::fs::remove_file(&path);
        let c = FileConnector { path: path.clone() };
        c.open().unwrap().send(b"one").unwrap();
        c.open().unwrap().send(b"two").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"onetwo");
        assert_eq!(c.describe(), PrinterUri::File { path }.to_string());
        std::fs::remove_dir_all(&dir).unwrap();
    }

    #[test]
    fn tcp_sends_and_receives() {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let server = std::thread::spawn(move || {
            let (mut s, _) = listener.accept().unwrap();
            let mut got = Vec::new();
            let mut buf = [0u8; 3];
            s.read_exact(&mut buf).unwrap();
            got.extend_from_slice(&buf);
            s.write_all(b"ok").unwrap();
            s.read_to_end(&mut got).unwrap();
            got
        });
        let mut t = TcpTransport::connect("127.0.0.1", port, TcpOptions::default()).unwrap();
        assert_eq!(t.describe(), format!("tcp://127.0.0.1:{port}"));
        t.send(b"abc").unwrap();
        let mut buf = [0u8; 8];
        let mut n = 0;
        while n < 2 {
            n += t.receive(&mut buf[n..], Duration::from_secs(2)).unwrap();
        }
        assert_eq!(&buf[..2], b"ok");
        t.send(&vec![7u8; 10_000]).unwrap();
        drop(t);
        let got = server.join().unwrap();
        assert_eq!(got.len(), 10_003);
    }

    #[test]
    fn closed_port_is_connect_error() {
        // Bind and drop to get a local port with no listener.
        let port = TcpListener::bind("127.0.0.1:0")
            .unwrap()
            .local_addr()
            .unwrap()
            .port();
        let e = TcpTransport::connect("127.0.0.1", port, TcpOptions::default()).unwrap_err();
        assert!(
            e.to_string()
                .starts_with("[printer error]: Cannot connect to printer at 127.0.0.1: "),
            "{e}"
        );
    }

    #[test]
    fn timeout_maps_to_unreachable() {
        let e = connect_error(
            "10.1.2.3",
            Duration::from_secs(5),
            std::io::Error::from(ErrorKind::TimedOut),
        );
        assert_eq!(
            e.to_string(),
            "[printer error]: Cannot reach printer at 10.1.2.3: no answer within 5 s (asleep or off)"
        );
    }

    #[test]
    fn unroutable_host_times_out() {
        // TEST-NET-1 (RFC 5737) is never routed; depending on the local
        // network the connect times out or fails at once as unreachable.
        let opts = TcpOptions {
            connect_timeout: Duration::from_millis(300),
            write_timeout: WRITE_TIMEOUT,
        };
        match TcpTransport::connect("192.0.2.1", 9100, opts) {
            Err(e @ Error::Unreachable { .. }) => assert_eq!(
                e.to_string(),
                "[printer error]: Cannot reach printer at 192.0.2.1: no answer within 0.3 s (asleep or off)"
            ),
            Err(Error::Connect { .. }) => {}
            other => panic!("unexpected result: {other:?}"),
        }
    }
}
