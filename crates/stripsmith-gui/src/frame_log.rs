//! Frame timing log for performance measurements, off by default.
//!
//! With [`FRAME_LOG_ENV`] set to `1`, every frame writes one line to
//! stderr: the time the app's update took and the time since the previous
//! frame started, in ms. A frame that waits for the workspace or for a
//! render shows as a long update.

use std::time::Instant;

/// Environment variable that turns the frame log on (`1`).
pub const FRAME_LOG_ENV: &str = "STRIPSMITH_FRAME_LOG";

/// Frame timing state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FrameLog {
    Off,
    /// Logging; holds the start of the previous frame, if any.
    On {
        last: Option<Instant>,
    },
}

impl FrameLog {
    /// Returns the log as [`FRAME_LOG_ENV`] asks.
    pub fn from_env() -> Self {
        match std::env::var(FRAME_LOG_ENV).as_deref() {
            Ok("1") => Self::On { last: None },
            _ => Self::Off,
        }
    }

    /// Returns the start time of a frame that logs, else `None`.
    pub fn start(&self) -> Option<Instant> {
        match self {
            Self::Off => None,
            Self::On { .. } => Some(Instant::now()),
        }
    }

    /// Logs the frame that started at `started`.
    pub fn finish(&mut self, started: Option<Instant>) {
        let (Self::On { last }, Some(started)) = (self, started) else {
            return;
        };
        let update = started.elapsed().as_secs_f64() * 1000.0;
        let interval = last.map_or(0.0, |l| (started - l).as_secs_f64() * 1000.0);
        eprintln!("frame update_ms={update:.2} interval_ms={interval:.2}");
        *last = Some(started);
    }
}
