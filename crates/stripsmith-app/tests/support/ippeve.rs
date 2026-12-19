//! `ippeveprinter` (CUPS' IPP Everywhere test printer) as a fake page
//! printer: started on a free local port with a temporary spool directory
//! and no DNS-SD advertisement. Tests skip when it is not installed.

use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

#[path = "../../../stripsmith-printer/tests/support/port.rs"]
mod port;
use port::PortLease;

/// Returns the path of `name` in `PATH` or the sbin directories.
pub fn find_tool(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .chain(["/usr/sbin", "/usr/local/sbin", "/sbin"].map(PathBuf::from))
        .map(|d| d.join(name))
        .find(|p| p.is_file())
}

/// Running ippeveprinter; killed on drop with its spool directory removed.
pub struct EvePrinter {
    child: Child,
    lease: PortLease,
    pub spool: PathBuf,
}

impl Drop for EvePrinter {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.spool);
    }
}

impl EvePrinter {
    /// Starts ippeveprinter taking PWG raster and PDF, or returns `None`
    /// when it is not installed.
    pub fn start(tag: &str) -> Option<Self> {
        Self::start_with_formats(tag, "image/pwg-raster,application/pdf")
    }

    /// Starts ippeveprinter taking the comma-separated MIME types
    /// `formats`, or returns `None` when it is not installed.
    pub fn start_with_formats(tag: &str, formats: &str) -> Option<Self> {
        let Some(exe) = find_tool("ippeveprinter") else {
            eprintln!("note: ippeveprinter not installed; skipping");
            return None;
        };
        Some(Self::start_exe(&exe, tag, formats))
    }

    fn start_exe(exe: &Path, tag: &str, formats: &str) -> Self {
        let lease = PortLease::take();
        let port = lease.port();
        let spool = std::env::temp_dir().join(format!(
            "stripsmith-app-ippeve-{}-{tag}",
            std::process::id()
        ));
        let _ = std::fs::remove_dir_all(&spool);
        std::fs::create_dir_all(&spool).unwrap();
        let log = std::fs::File::create(spool.join("ippeveprinter.log")).unwrap();
        // A print command ends the job as soon as it exits; without one,
        // ippeveprinter simulates several seconds of printing per job.
        let mut cmd = Command::new(exe);
        if let Some(t) = find_tool("true") {
            cmd.arg("-c").arg(t);
        }
        let child = cmd
            .args(["-n", "localhost", "-p", &port.to_string(), "-d"])
            .arg(&spool)
            .args(["-k", "-r", "off", "-f", formats, "-v", "stripsmith test"])
            .stdin(Stdio::null())
            .stdout(log.try_clone().unwrap())
            .stderr(log)
            .spawn()
            .unwrap();
        let me = Self {
            child,
            lease,
            spool,
        };
        let deadline = Instant::now() + Duration::from_secs(10);
        while TcpStream::connect(("127.0.0.1", port)).is_err() {
            assert!(
                Instant::now() < deadline,
                "[test error]: Missing ippeveprinter listener"
            );
            std::thread::sleep(Duration::from_millis(50));
        }
        me
    }

    pub fn uri(&self) -> String {
        format!("ipp://127.0.0.1:{}/ipp/print", self.lease.port())
    }

    /// Returns the spooled documents (`.pwg`, `.pdf`), waiting up to 10 s
    /// for one.
    pub fn documents(&self) -> Vec<PathBuf> {
        let deadline = Instant::now() + Duration::from_secs(10);
        loop {
            let docs: Vec<PathBuf> = std::fs::read_dir(&self.spool)
                .unwrap()
                .filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.extension().is_some_and(|x| x == "pwg" || x == "pdf"))
                .collect();
            if !docs.is_empty() || Instant::now() > deadline {
                return docs;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }

    pub fn log(&self) -> String {
        std::fs::read_to_string(self.spool.join("ippeveprinter.log")).unwrap_or_default()
    }
}

/// Returns a page template (5 mm margins, 300 dpi, vector output) with
/// one text bound to field `name`, as JSON.
// Each test binary uses another part.
#[allow(dead_code)]
pub fn a4_template(width: f64, height: f64) -> String {
    page_template(width, height, "vector")
}

/// Returns a page template like [`a4_template`] with `output` (`vector`
/// or `raster`).
#[allow(dead_code)]
pub fn page_template(width: f64, height: f64, output: &str) -> String {
    serde_json::json!({
        "name": "Page test",
        "media": {
            "type": "page",
            "width": width,
            "height": height,
            "margins": {"left": 5, "right": 5, "top": 5, "bottom": 5},
            "resolution": 300,
            "output": output
        },
        "fields": [{"name": "name", "when_missing": {"default": "Ada"}}],
        "elements": [{
            "id": "text-1",
            "position": {"x": 10.0, "y": 10.0},
            "size": {"width": 100.0, "height": 20.0},
            "kind": {"type": "text", "content": "{{ name }}", "size": {"mode": "fit_box", "max": 24.0}}
        }]
    })
    .to_string()
}
