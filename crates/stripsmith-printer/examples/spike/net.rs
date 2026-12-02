//! TCP helpers for the raw port: bounded connect retries, timed reads and a
//! background status monitor.

use std::io::{ErrorKind, Read};
use std::net::{SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread::{self, JoinHandle};
use std::time::{Duration, Instant};

use stripsmith_printer::brother::status::{STATUS_HEADER, STATUS_LEN, Status};

use crate::{SpikeError, hex};

pub const TIMEOUT: Duration = Duration::from_secs(5);

/// Connect attempts before giving up; the printer may be asleep, and
/// hammering it does not wake it faster.
const CONNECT_ATTEMPTS: u32 = 3;
const RETRY_PAUSE: Duration = Duration::from_secs(2);

/// Resolves `host:port` to one socket address.
pub fn resolve(host: &str, port: u16) -> Result<SocketAddr, SpikeError> {
    (host, port)
        .to_socket_addrs()
        .map_err(|e| SpikeError::io(format!("Cannot resolve {host}:{port}"), e))?
        .next()
        .ok_or_else(|| SpikeError::Usage(format!("Invalid host `{host}`: no address")))
}

/// Connects with a 5 s timeout per attempt and sets 5 s read and write
/// timeouts.
pub fn connect(host: &str, port: u16) -> Result<TcpStream, SpikeError> {
    let addr = resolve(host, port)?;
    let mut last = None;
    for attempt in 1..=CONNECT_ATTEMPTS {
        let t0 = Instant::now();
        match TcpStream::connect_timeout(&addr, TIMEOUT) {
            Ok(s) => {
                eprintln!("connected to {addr} in {} ms", t0.elapsed().as_millis());
                s.set_read_timeout(Some(TIMEOUT))
                    .map_err(|e| SpikeError::io("Cannot set read timeout", e))?;
                s.set_write_timeout(Some(TIMEOUT))
                    .map_err(|e| SpikeError::io("Cannot set write timeout", e))?;
                s.set_nodelay(true)
                    .map_err(|e| SpikeError::io("Cannot set TCP_NODELAY", e))?;
                return Ok(s);
            }
            Err(e) => {
                eprintln!(
                    "[io error]: Cannot connect to {addr} (attempt {attempt}/{CONNECT_ATTEMPTS}): {e}"
                );
                last = Some(e);
                if attempt < CONNECT_ATTEMPTS {
                    thread::sleep(RETRY_PAUSE);
                }
            }
        }
    }
    Err(SpikeError::io(
        format!("Cannot connect to printer at {addr} after {CONNECT_ATTEMPTS} attempts"),
        last.expect("at least one attempt"),
    ))
}

/// Reads up to `n` bytes, stopping at EOF or the first timeout. Returns the
/// bytes and the error that stopped the read, if any.
pub fn read_up_to(stream: &mut TcpStream, n: usize) -> (Vec<u8>, Option<std::io::Error>) {
    let mut buf = vec![0u8; n];
    let mut got = 0;
    while got < n {
        match stream.read(&mut buf[got..]) {
            Ok(0) => {
                buf.truncate(got);
                return (
                    buf,
                    Some(std::io::Error::new(
                        ErrorKind::UnexpectedEof,
                        "connection closed by printer",
                    )),
                );
            }
            Ok(k) => got += k,
            Err(e) if e.kind() == ErrorKind::Interrupted => {}
            Err(e) => {
                buf.truncate(got);
                return (buf, Some(e));
            }
        }
    }
    (buf, None)
}

/// Background reader that prints every status block the printer sends.
pub struct Monitor {
    stop: Arc<AtomicBool>,
    handle: JoinHandle<Vec<Status>>,
}

impl Monitor {
    /// Starts reading from a clone of `stream`; timestamps are relative to `t0`.
    pub fn spawn(stream: &TcpStream, t0: Instant) -> Result<Self, SpikeError> {
        let mut s = stream
            .try_clone()
            .map_err(|e| SpikeError::io("Cannot clone socket", e))?;
        s.set_read_timeout(Some(Duration::from_millis(300)))
            .map_err(|e| SpikeError::io("Cannot set read timeout", e))?;
        let stop = Arc::new(AtomicBool::new(false));
        let stop2 = Arc::clone(&stop);
        let handle = thread::spawn(move || {
            let mut seen = Vec::new();
            let mut buf = Vec::new();
            let mut chunk = [0u8; 256];
            while !stop2.load(Ordering::Relaxed) {
                match s.read(&mut chunk) {
                    Ok(0) => {
                        println!(
                            "[t={:7.2}s] connection closed by printer",
                            t0.elapsed().as_secs_f64()
                        );
                        break;
                    }
                    Ok(k) => {
                        buf.extend_from_slice(&chunk[..k]);
                        drain_statuses(&mut buf, t0, &mut seen);
                    }
                    Err(e)
                        if matches!(
                            e.kind(),
                            ErrorKind::WouldBlock | ErrorKind::TimedOut | ErrorKind::Interrupted
                        ) => {}
                    Err(e) => {
                        println!(
                            "[t={:7.2}s] [io error]: Cannot read from printer: {e}",
                            t0.elapsed().as_secs_f64()
                        );
                        break;
                    }
                }
            }
            if !buf.is_empty() {
                println!(
                    "[t={:7.2}s] leftover bytes: {}",
                    t0.elapsed().as_secs_f64(),
                    hex(&buf)
                );
            }
            seen
        });
        Ok(Self { stop, handle })
    }

    /// Stops the reader and returns the statuses it decoded.
    pub fn finish(self) -> Vec<Status> {
        self.stop.store(true, Ordering::Relaxed);
        self.handle.join().unwrap_or_default()
    }
}

fn drain_statuses(buf: &mut Vec<u8>, t0: Instant, seen: &mut Vec<Status>) {
    loop {
        if buf.len() >= 4 && buf[..4] != STATUS_HEADER {
            // Resynchronise on the next header; report the skipped bytes.
            let skip = (1..buf.len())
                .find(|&i| buf[i..].starts_with(&STATUS_HEADER[..(buf.len() - i).min(4)]))
                .unwrap_or(buf.len());
            println!(
                "[t={:7.2}s] non-status bytes: {}",
                t0.elapsed().as_secs_f64(),
                hex(&buf[..skip])
            );
            buf.drain(..skip);
            continue;
        }
        if buf.len() < STATUS_LEN {
            return;
        }
        let block: Vec<u8> = buf.drain(..STATUS_LEN).collect();
        match Status::decode(&block) {
            Ok(s) => {
                println!(
                    "[t={:7.2}s] status: {}",
                    t0.elapsed().as_secs_f64(),
                    crate::status_summary(&s)
                );
                println!("             raw: {}", hex(&block));
                seen.push(s);
            }
            Err(e) => println!(
                "[t={:7.2}s] {e}: {}",
                t0.elapsed().as_secs_f64(),
                hex(&block)
            ),
        }
    }
}
