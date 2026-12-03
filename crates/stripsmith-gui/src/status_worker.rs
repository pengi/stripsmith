//! Background status polling of the selected printer.
//!
//! One worker thread calls `stripsmith_app::status` for the selected
//! printer: right away when the selection changes or a refresh is asked
//! for, then every [`FOCUSED_INTERVAL`] while the window has focus and
//! every [`UNFOCUSED_INTERVAL`] otherwise. A probe of a sleeping printer
//! takes seconds; the UI thread only sends messages and drains results, so
//! it never waits. Each result wakes the UI with `request_repaint`.

use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, Sender};
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use eframe::egui;
use stripsmith_app::StatusReport;

/// Poll interval while the window has focus.
pub const FOCUSED_INTERVAL: Duration = Duration::from_secs(10);
/// Poll interval while the window is in the background.
pub const UNFOCUSED_INTERVAL: Duration = Duration::from_secs(60);

/// Result of one status poll.
#[derive(Debug)]
pub struct StatusUpdate {
    /// Printer name the poll was for.
    pub printer: String,
    /// Status report, or the message of a failure before the probe
    /// (configuration, state file).
    pub result: Result<StatusReport, String>,
    pub at: Instant,
}

enum Msg {
    Select(Option<String>),
    Interval(Duration),
    Refresh,
}

/// Handle of the polling thread; dropping it stops the thread after the
/// poll in progress.
pub struct StatusWorker {
    tx: Sender<Msg>,
    rx: Receiver<Arc<StatusUpdate>>,
    interval: Duration,
    _thread: JoinHandle<()>,
}

impl StatusWorker {
    /// Starts polling `printer` (none: idle until one is selected).
    pub fn spawn(ctx: egui::Context, printer: Option<String>) -> Self {
        let (tx, msgs) = mpsc::channel();
        let (results, rx) = mpsc::channel();
        let thread = std::thread::Builder::new()
            .name("stripsmith-status".to_owned())
            .spawn(move || run(ctx, printer, msgs, results))
            .expect("spawning a thread succeeds");
        Self {
            tx,
            rx,
            interval: FOCUSED_INTERVAL,
            _thread: thread,
        }
    }

    /// Switches to `printer` and polls it at once.
    pub fn select(&self, printer: Option<String>) {
        let _ = self.tx.send(Msg::Select(printer));
    }

    /// Polls at once.
    pub fn refresh(&self) {
        let _ = self.tx.send(Msg::Refresh);
    }

    /// Sets the interval from the window focus.
    pub fn set_focused(&mut self, focused: bool) {
        let interval = if focused {
            FOCUSED_INTERVAL
        } else {
            UNFOCUSED_INTERVAL
        };
        if interval != self.interval {
            self.interval = interval;
            let _ = self.tx.send(Msg::Interval(interval));
        }
    }

    /// Returns the newest result since the last call.
    pub fn latest(&self) -> Option<Arc<StatusUpdate>> {
        self.rx.try_iter().last()
    }
}

fn run(
    ctx: egui::Context,
    mut printer: Option<String>,
    msgs: Receiver<Msg>,
    results: Sender<Arc<StatusUpdate>>,
) {
    let mut interval = FOCUSED_INTERVAL;
    // Time of the last poll; none yet means the first poll is due now.
    let mut last: Option<Instant> = None;
    let mut next = Instant::now();
    loop {
        let wait = next.saturating_duration_since(Instant::now());
        match msgs.recv_timeout(wait) {
            Ok(Msg::Select(p)) => {
                printer = p;
                next = Instant::now();
            }
            Ok(Msg::Interval(d)) => {
                interval = d;
                if let Some(l) = last {
                    next = l + d;
                }
            }
            Ok(Msg::Refresh) => next = Instant::now(),
            Err(RecvTimeoutError::Timeout) => {
                let now = Instant::now();
                last = Some(now);
                next = now + interval;
                let Some(name) = printer.clone() else {
                    continue;
                };
                let result = stripsmith_app::status(Some(&name)).map_err(|e| e.to_string());
                let update = StatusUpdate {
                    printer: name,
                    result,
                    at: Instant::now(),
                };
                if results.send(Arc::new(update)).is_err() {
                    return;
                }
                ctx.request_repaint();
            }
            Err(RecvTimeoutError::Disconnected) => return,
        }
    }
}
