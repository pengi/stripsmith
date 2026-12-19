//! Printer drivers: the [`Printer`] trait and the Brother P-touch driver.

use std::thread;
use std::time::{Duration, Instant};

use stripsmith_model::{DeviceProfile, widths_match};

use crate::brother::job::{EncodedJob, encode_finish, encode_job, job_family};
use crate::error::{Error, Result, Secs, describe_reasons};
use crate::job::{Completion, JobOptions, JobReport, Label};
use crate::probe::{NetworkProbe, PrinterState, Probe, ProbeResult};
use crate::transport::{Connector, connector_for};
use crate::uri::PrinterUri;

/// A label printer.
pub trait Printer {
    /// Returns the connection, e.g. `tcp://host:9100`.
    fn describe(&self) -> String;

    fn profile(&self) -> &DeviceProfile;

    /// Reads the printer status; `None` when the connection has no status
    /// channel (`file://`).
    fn probe(&mut self) -> Result<Option<ProbeResult>>;

    /// Prints `labels` as one job, one page per label.
    fn print(&mut self, labels: &[Label<'_>], opts: &JobOptions) -> Result<JobReport>;

    /// Feeds out and cuts the labels a chained job left in the printer.
    /// Only `tape_width_mm` and `media` of `opts` apply.
    fn finish(&mut self, opts: &JobOptions) -> Result<JobReport>;
}

/// How long the driver watches the printer after sending a job.
///
/// Whether IPP `printer-state` reflects jobs on the raw port is not
/// verified, so a job that never shows as processing ends as
/// [`Completion::Unconfirmed`] after `idle_grace`, not as an error.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct CompletionPolicy {
    pub poll_interval: Duration,
    /// Shortest time to wait for processing to end.
    pub min_timeout: Duration,
    /// Assumed slowest print speed; longer jobs get proportionally longer
    /// timeouts.
    pub mm_per_sec: f64,
    /// Time the printer may stay idle without ever showing the job before
    /// the driver stops polling.
    pub idle_grace: Duration,
}

impl Default for CompletionPolicy {
    fn default() -> Self {
        Self {
            poll_interval: Duration::from_millis(500),
            min_timeout: Duration::from_secs(20),
            mm_per_sec: 10.0,
            idle_grace: Duration::from_secs(5),
        }
    }
}

impl CompletionPolicy {
    /// Returns the polling timeout for a job of `tape_mm` millimetres.
    pub fn timeout(&self, tape_mm: f64) -> Duration {
        let secs = tape_mm / self.mm_per_sec;
        let scaled = if secs.is_finite() && secs > 0.0 {
            Duration::from_secs_f64(secs.min(3600.0))
        } else {
            Duration::ZERO
        };
        self.min_timeout.max(scaled)
    }
}

/// Driver of Brother P-touch printers that speak the P-touch raster
/// protocol; every model-specific value comes from the profile.
pub struct BrotherPt {
    connector: Box<dyn Connector + Send + Sync>,
    profile: DeviceProfile,
    probe: Option<Box<dyn Probe + Send>>,
    completion: CompletionPolicy,
}

impl std::fmt::Debug for BrotherPt {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BrotherPt")
            .field("connection", &self.connector.describe())
            .field("profile", &self.profile.id)
            .field("probe", &self.probe.is_some())
            .field("completion", &self.completion)
            .finish()
    }
}

impl BrotherPt {
    /// Returns a driver for `uri`: a TCP printer gets a [`NetworkProbe`] on
    /// the same host, which falls back to `profile` for status blocks of
    /// unknown models; a `file://` dump gets none. An `ipp://` page printer
    /// gets none either, and its connector refuses to open.
    pub fn new(uri: &PrinterUri, profile: DeviceProfile) -> Self {
        let probe: Option<Box<dyn Probe + Send>> = match uri {
            PrinterUri::Tcp { host, .. } => Some(Box::new(
                NetworkProbe::new(host).with_profile(profile.clone()),
            )),
            PrinterUri::Ipp { .. } | PrinterUri::File { .. } => None,
        };
        Self::with_parts(connector_for(uri), profile, probe)
    }

    /// Returns a driver with an explicit connector and probe (tests, other
    /// transports).
    pub fn with_parts(
        connector: Box<dyn Connector + Send + Sync>,
        profile: DeviceProfile,
        probe: Option<Box<dyn Probe + Send>>,
    ) -> Self {
        Self {
            connector,
            profile,
            probe,
            completion: CompletionPolicy::default(),
        }
    }

    /// Replaces the profile jobs are encoded with, e.g. by the profile of
    /// the model the printer reports. The probe keeps its fallback.
    pub fn set_profile(&mut self, profile: DeviceProfile) {
        self.profile = profile;
    }

    pub fn set_completion_policy(&mut self, policy: CompletionPolicy) {
        self.completion = policy;
    }

    /// Refuses the job when the printer is stopped or holds another tape
    /// width or media family (tube versus flat tape: other pin ranges).
    /// Runs before the connection opens, so nothing is sent.
    fn check_ready(&mut self, opts: &JobOptions, warnings: &mut Vec<String>) -> Result<()> {
        let tape_width_mm = opts.tape_width_mm;
        let Some(probe) = self.probe.as_mut() else {
            return Ok(());
        };
        let status = probe.probe()?;
        let blocking = status.blocking_reasons();
        if status.state == PrinterState::Stopped || !blocking.is_empty() {
            return Err(Error::Stopped {
                reasons: if blocking.is_empty() {
                    status.reasons
                } else {
                    blocking
                },
            });
        }
        let warn = status.warning_reasons();
        if !warn.is_empty() {
            warnings.push(format!("Printer reports {}", describe_reasons(&warn)));
        }
        if let Some(loaded) = &status.loaded_tape {
            let (expected, loaded) = (job_family(opts), loaded.family());
            if expected != loaded {
                return Err(Error::FamilyMismatch { expected, loaded });
            }
        }
        match status.loaded_width_mm {
            Some(loaded) if !widths_match(loaded, tape_width_mm) => Err(Error::TapeMismatch {
                expected: tape_width_mm,
                loaded,
            }),
            Some(_) => Ok(()),
            None => {
                warnings.push("Loaded tape width unknown, not checked".to_owned());
                Ok(())
            }
        }
    }

    /// Polls the probe until the job shows as done; see
    /// [`CompletionPolicy`].
    fn wait_completion(&mut self, tape_mm: f64, warnings: &mut Vec<String>) -> Result<Completion> {
        let policy = self.completion;
        let Some(probe) = self.probe.as_mut() else {
            return Ok(Completion::Unconfirmed);
        };
        let timeout = policy.timeout(tape_mm);
        let start = Instant::now();
        let mut seen_processing = false;
        let mut idle_since: Option<Instant> = None;
        let mut last_err: Option<Error>;
        loop {
            match probe.probe() {
                Ok(status) => {
                    last_err = None;
                    let blocking = status.blocking_reasons();
                    if status.state == PrinterState::Stopped || !blocking.is_empty() {
                        return Err(Error::JobFailed {
                            reasons: if blocking.is_empty() {
                                status.reasons
                            } else {
                                blocking
                            },
                        });
                    }
                    match status.state {
                        PrinterState::Processing => {
                            seen_processing = true;
                            idle_since = None;
                        }
                        PrinterState::Idle if seen_processing => return Ok(Completion::Confirmed),
                        PrinterState::Idle => {
                            let since = *idle_since.get_or_insert_with(Instant::now);
                            if since.elapsed() >= policy.idle_grace {
                                return Ok(Completion::Unconfirmed);
                            }
                        }
                        PrinterState::Stopped | PrinterState::Unknown => {}
                    }
                }
                Err(e) => last_err = Some(e),
            }
            if start.elapsed() >= timeout {
                break;
            }
            thread::sleep(policy.poll_interval);
        }
        if let Some(e) = last_err {
            warnings.push(format!("Cannot confirm completion: {e}"));
        } else if seen_processing {
            warnings.push(format!(
                "Printer still processing after {} s",
                Secs(timeout)
            ));
        }
        Ok(Completion::Unconfirmed)
    }

    fn run(&mut self, job: EncodedJob, opts: &JobOptions) -> Result<JobReport> {
        let mut warnings = job.warnings;
        self.check_ready(opts, &mut warnings)?;
        let mut transport = self.connector.open()?;
        transport.send(&job.bytes)?;
        drop(transport);
        let completion = self.wait_completion(job.tape_mm, &mut warnings)?;
        Ok(JobReport {
            pages: job.pages,
            bytes_sent: job.bytes.len(),
            completion,
            warnings,
        })
    }
}

impl Printer for BrotherPt {
    fn describe(&self) -> String {
        self.connector.describe()
    }

    fn profile(&self) -> &DeviceProfile {
        &self.profile
    }

    fn probe(&mut self) -> Result<Option<ProbeResult>> {
        self.probe.as_mut().map(|p| p.probe()).transpose()
    }

    fn print(&mut self, labels: &[Label<'_>], opts: &JobOptions) -> Result<JobReport> {
        // Encoding first: invalid labels fail before the printer is touched.
        let job = encode_job(&self.profile, labels, opts)?;
        self.run(job, opts)
    }

    fn finish(&mut self, opts: &JobOptions) -> Result<JobReport> {
        let job = encode_finish(&self.profile, opts)?;
        self.run(job, opts)
    }
}
