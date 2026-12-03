//! One-shot background operations (printer commands, discovery) whose
//! result the UI collects on a later frame.

use std::sync::mpsc::{self, Receiver, TryRecvError};

use eframe::egui;

/// Operation running on its own thread.
pub struct Task<T> {
    rx: Receiver<T>,
    /// What the operation does, for progress text.
    pub label: String,
}

impl<T: Send + 'static> Task<T> {
    /// Runs `f` on a new thread; its result wakes the UI.
    pub fn spawn(
        ctx: &egui::Context,
        label: impl Into<String>,
        f: impl FnOnce() -> T + Send + 'static,
    ) -> Self {
        let (tx, rx) = mpsc::channel();
        let ctx = ctx.clone();
        std::thread::Builder::new()
            .name("stripsmith-task".to_owned())
            .spawn(move || {
                let _ = tx.send(f());
                ctx.request_repaint();
            })
            .expect("spawning a thread succeeds");
        Self {
            rx,
            label: label.into(),
        }
    }
}

impl<T> Task<T> {
    /// Returns the result once the operation ended; `Err` when its thread
    /// died without one.
    pub fn poll(&self) -> Option<Result<T, String>> {
        match self.rx.try_recv() {
            Ok(v) => Some(Ok(v)),
            Err(TryRecvError::Empty) => None,
            Err(TryRecvError::Disconnected) => Some(Err(format!(
                "[gui error]: Background task stopped without result: {}",
                self.label
            ))),
        }
    }
}
