//! In-process IPP responder on 127.0.0.1: answers requests with a handler
//! and keeps them for checks.

// Each test binary uses another part.
#![allow(dead_code)]

use std::io::{Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use stripsmith_printer::PrinterUri;
use stripsmith_printer::ipp::{Message, decode_request};
use stripsmith_printer::page::{PagePrinter, PageTimeouts};

/// One request the responder received.
#[derive(Debug, Clone)]
pub struct Seen {
    pub path: String,
    /// The IPP message bytes, without document data.
    pub ipp: Vec<u8>,
    pub msg: Message,
    pub doc: Vec<u8>,
}

type Handler = dyn Fn(&Message, &[Seen]) -> Message + Send + Sync;

pub struct Responder {
    pub port: u16,
    seen: Arc<Mutex<Vec<Seen>>>,
}

impl Responder {
    /// Serves IPP on 127.0.0.1 from a thread; `handler` answers each request
    /// given the requests before it. The thread ends with the test process.
    pub fn start(handler: impl Fn(&Message, &[Seen]) -> Message + Send + Sync + 'static) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let seen = Arc::new(Mutex::new(Vec::new()));
        let log = Arc::clone(&seen);
        let handler: Arc<Handler> = Arc::new(handler);
        std::thread::spawn(move || {
            for conn in listener.incoming() {
                let Ok(conn) = conn else { continue };
                serve(conn, &log, handler.as_ref());
            }
        });
        Self { port, seen }
    }

    pub fn uri(&self) -> PrinterUri {
        format!("ipp://127.0.0.1:{}/ipp/print", self.port)
            .parse()
            .unwrap()
    }

    pub fn printer(&self) -> PagePrinter {
        let mut p = PagePrinter::new(&self.uri()).unwrap();
        p.timeouts = PageTimeouts {
            request: Duration::from_secs(5),
            print: Duration::from_secs(5),
            print_per_mib: Duration::from_secs(1),
            job_wait: Duration::from_secs(5),
            poll_interval: Duration::from_millis(10),
        };
        p
    }

    pub fn seen(&self) -> Vec<Seen> {
        self.seen.lock().unwrap().clone()
    }

    pub fn ops(&self) -> Vec<u16> {
        self.seen().iter().map(|s| s.msg.code).collect()
    }
}

fn serve(mut conn: TcpStream, log: &Mutex<Vec<Seen>>, handler: &Handler) {
    conn.set_read_timeout(Some(Duration::from_secs(5))).unwrap();
    let mut buf = Vec::new();
    let mut chunk = [0u8; 65536];
    let head_end = loop {
        if let Some(p) = buf.windows(4).position(|w| w == b"\r\n\r\n") {
            break p + 4;
        }
        let n = conn.read(&mut chunk).unwrap();
        assert!(n > 0, "connection closed in header");
        buf.extend_from_slice(&chunk[..n]);
    };
    let head = String::from_utf8_lossy(&buf[..head_end]).into_owned();
    let path = head.split(' ').nth(1).unwrap().to_owned();
    assert!(head.contains("Content-Type: application/ipp\r\n"), "{head}");
    let len: usize = head
        .lines()
        .find_map(|l| l.strip_prefix("Content-Length: "))
        .unwrap()
        .trim()
        .parse()
        .unwrap();
    while buf.len() < head_end + len {
        let n = conn.read(&mut chunk).unwrap();
        assert!(n > 0, "connection closed in body");
        buf.extend_from_slice(&chunk[..n]);
    }
    let body = &buf[head_end..head_end + len];
    let (msg, doc) = decode_request(body).unwrap();
    let ipp = body[..body.len() - doc.len()].to_vec();
    let seen = Seen {
        path,
        ipp,
        msg: msg.clone(),
        doc: doc.to_vec(),
    };
    let before = log.lock().unwrap().clone();
    let mut resp = handler(&msg, &before);
    resp.request_id = msg.request_id;
    log.lock().unwrap().push(seen);
    let out = resp.encode();
    let mut reply = format!(
        "HTTP/1.1 200 OK\r\nContent-Type: application/ipp\r\nContent-Length: {}\r\n\r\n",
        out.len()
    )
    .into_bytes();
    reply.extend_from_slice(&out);
    let _ = conn.write_all(&reply);
}

/// Returns a response with `status` and the operation group.
pub fn reply(status: u16) -> Message {
    let mut m = Message::request(status, 0, None);
    m.code = status;
    m
}
