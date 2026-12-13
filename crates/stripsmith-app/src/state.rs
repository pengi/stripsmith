//! Per-printer state file, its lock and atomic file writes.

use std::fs::{self, File, TryLockError};
use std::path::{Path, PathBuf};
use std::time::{SystemTime, UNIX_EPOCH};

use serde::{Deserialize, Serialize};
use stripsmith_model::{Color, MaterialType};

use crate::error::AppError;

/// Resolves the directory named by `env_var`, else the platform directory.
fn dir(env_var: &str, pick: impl Fn(&directories::ProjectDirs) -> PathBuf) -> PathBuf {
    if let Some(d) = std::env::var_os(env_var).filter(|d| !d.is_empty()) {
        return PathBuf::from(d);
    }
    directories::ProjectDirs::from("", "", "stripsmith")
        .map(|p| pick(&p))
        .unwrap_or_else(|| PathBuf::from(".stripsmith"))
}

/// Returns the configuration directory (`STRIPSMITH_CONFIG_DIR` overrides).
pub fn config_dir() -> PathBuf {
    dir("STRIPSMITH_CONFIG_DIR", |p| p.config_dir().to_path_buf())
}

/// Returns the state directory (`STRIPSMITH_STATE_DIR` overrides). Platforms
/// without a state directory, such as macOS, use the local data directory.
pub fn state_dir() -> PathBuf {
    dir("STRIPSMITH_STATE_DIR", |p| {
        p.state_dir()
            .unwrap_or_else(|| p.data_local_dir())
            .to_path_buf()
    })
}

/// Writes `bytes` to a temporary file beside `path` and renames it over
/// `path`, so a crash never leaves a half-written file.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> Result<(), AppError> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| AppError::io(parent, e))?;
    }
    let mut tmp = path.as_os_str().to_owned();
    tmp.push(format!(".tmp{}", std::process::id()));
    let tmp = PathBuf::from(tmp);
    fs::write(&tmp, bytes).map_err(|e| AppError::io(&tmp, e))?;
    fs::rename(&tmp, path).map_err(|e| {
        let _ = fs::remove_file(&tmp);
        AppError::io(path, e)
    })
}

/// Returns the current UTC time as `YYYY-MM-DDTHH:MM:SSZ`.
pub fn now_utc() -> String {
    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs());
    let (days, rem) = ((secs / 86_400) as i64, secs % 86_400);
    // Civil-from-days (proleptic Gregorian), after H. Hinnant.
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = if mp < 10 { mp + 3 } else { mp - 9 };
    let year = yoe + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        rem / 3600,
        rem % 3600 / 60,
        rem % 60
    )
}

/// Active print session.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Session {
    pub started_at: String,
    #[serde(default)]
    pub labels_printed: u64,
    #[serde(default)]
    pub jobs: u64,
}

/// Tape the user confirmed as loaded. Used when the printer serves no status
/// block; IPP alone reports only the width.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ConfirmedTape {
    pub width_mm: f64,
    pub media: MaterialType,
    pub tape_color: Color,
    pub text_color: Color,
    pub confirmed_at: String,
}

/// Contents of `printer-<name>.json`.
#[derive(Debug, Clone, Default, Serialize, Deserialize)]
#[serde(default)]
pub struct PrinterStateFile {
    /// A chained label sits in the printer, uncut.
    pub chain_open: bool,
    pub chain_tape_width_mm: Option<f64>,
    /// Media of the chained label; selects tube or tape geometry of the
    /// finish page.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub chain_media: Option<MaterialType>,
    pub session: Option<Session>,
    pub tape: Option<ConfirmedTape>,
}

/// Exclusive lock on one printer plus its state file.
#[derive(Debug)]
pub struct PrinterStore {
    state_path: PathBuf,
    /// Held for the lifetime of the store; closing the file releases the lock.
    _lock: Option<File>,
}

impl PrinterStore {
    /// Locks the printer and returns its store.
    pub fn lock(name: &str) -> Result<Self, AppError> {
        let dir = state_dir();
        fs::create_dir_all(&dir).map_err(|e| AppError::io(&dir, e))?;
        let lock_path = dir.join(format!("printer-{name}.lock"));
        let file = File::options()
            .create(true)
            .truncate(false)
            .write(true)
            .open(&lock_path)
            .map_err(|e| AppError::io(&lock_path, e))?;
        match file.try_lock() {
            Ok(()) => {}
            Err(TryLockError::WouldBlock) => {
                return Err(AppError::Session(format!(
                    "Cannot lock printer `{name}`: in use by another stripsmith process"
                )));
            }
            Err(TryLockError::Error(e)) => return Err(AppError::io(&lock_path, e)),
        }
        Ok(Self {
            state_path: dir.join(format!("printer-{name}.json")),
            _lock: Some(file),
        })
    }

    /// Returns a store without a lock, for read-only commands.
    pub fn unlocked(name: &str) -> Self {
        Self {
            state_path: state_dir().join(format!("printer-{name}.json")),
            _lock: None,
        }
    }

    /// Reads the state file; a missing file yields the empty state.
    pub fn load(&self) -> Result<PrinterStateFile, AppError> {
        match fs::read(&self.state_path) {
            Ok(raw) => serde_json::from_slice(&raw).map_err(|e| {
                AppError::Session(format!(
                    "Invalid state file `{}`: {e}",
                    self.state_path.display()
                ))
            }),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(PrinterStateFile::default()),
            Err(e) => Err(AppError::io(&self.state_path, e)),
        }
    }

    pub fn save(&self, state: &PrinterStateFile) -> Result<(), AppError> {
        let mut raw = serde_json::to_vec_pretty(state)
            .map_err(|e| AppError::Data(format!("Cannot serialize state: {e}")))?;
        raw.push(b'\n');
        write_atomic(&self.state_path, &raw)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn timestamp_shape() {
        let t = now_utc();
        assert_eq!(t.len(), 20);
        assert!(t.starts_with("20") && t.ends_with('Z'));
    }
}
