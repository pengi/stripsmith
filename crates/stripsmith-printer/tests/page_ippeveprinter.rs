//! Page jobs against `ippeveprinter` (CUPS' IPP Everywhere test printer),
//! started on a free local port with a temporary spool directory and no
//! DNS-SD advertisement. Skipped when ippeveprinter is not installed.
//!
//! When `pdfinfo` (poppler) and the cups-filters `pwgtopdf` filter are
//! installed, the spooled documents are also checked with them. With
//! `STRIPSMITH_KEEP_PAGES=<dir>` the documents are copied there for viewing.

use std::net::TcpStream;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::{Duration, Instant};

use stripsmith_model::Bitmap;
use stripsmith_printer::PrinterUri;
use stripsmith_printer::page::{DocumentFormat, JobMedia, JobState, PagePrinter, RasterType};

#[path = "support/port.rs"]
mod port;
use port::PortLease;

/// Returns the path of `name` in `PATH` or the sbin directories.
fn find_tool(name: &str) -> Option<PathBuf> {
    let path = std::env::var_os("PATH").unwrap_or_default();
    std::env::split_paths(&path)
        .chain(["/usr/sbin", "/usr/local/sbin", "/sbin"].map(PathBuf::from))
        .map(|d| d.join(name))
        .find(|p| p.is_file())
}

/// Running ippeveprinter; killed on drop with its spool directory removed.
struct EvePrinter {
    child: Child,
    lease: PortLease,
    spool: PathBuf,
}

impl Drop for EvePrinter {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
        let _ = std::fs::remove_dir_all(&self.spool);
    }
}

impl EvePrinter {
    fn start(exe: &Path, tag: &str) -> Self {
        let lease = PortLease::take();
        let port = lease.port();
        let spool =
            std::env::temp_dir().join(format!("stripsmith-ippeve-{}-{tag}", std::process::id()));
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
            .args([
                "-k",
                "-r",
                "off",
                "-f",
                "image/pwg-raster,application/pdf",
                "-v",
                "stripsmith test",
            ])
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

    fn uri(&self) -> PrinterUri {
        format!("ipp://127.0.0.1:{}/ipp/print", self.lease.port())
            .parse()
            .unwrap()
    }

    /// Returns the spooled documents (`.pwg`, `.pdf`), waiting up to 10 s
    /// for one.
    fn documents(&self) -> Vec<PathBuf> {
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

    fn log(&self) -> String {
        std::fs::read_to_string(self.spool.join("ippeveprinter.log")).unwrap_or_default()
    }
}

/// Draws a frame inside the printable area and a diagonal.
fn sample_page(media: &JobMedia, dpi: u32) -> Bitmap {
    let (w, h) = media.size_dots(dpi);
    let (x0, y0, pw, ph) = media.printable_dots(dpi);
    let mut b = Bitmap::new(w, h);
    for x in x0..x0 + pw {
        for t in 0..4 {
            b.set(y0 + t, x, true);
            b.set(y0 + ph - 1 - t, x, true);
        }
    }
    for y in y0..y0 + ph {
        for t in 0..4 {
            b.set(y, x0 + t, true);
            b.set(y, x0 + pw - 1 - t, true);
        }
        b.set(y, x0 + (y - y0) * pw / ph, true);
    }
    b
}

/// Runs `pdfinfo` on `pdf` and returns its output, or `None` without it.
fn pdfinfo(pdf: &Path) -> Option<String> {
    let exe = find_tool("pdfinfo")?;
    let out = Command::new(exe).arg(pdf).output().unwrap();
    assert!(
        out.status.success(),
        "pdfinfo failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn a4(p: &PagePrinter) -> JobMedia {
    let caps = p.capabilities().unwrap();
    caps.media_options()
        .into_iter()
        .find(|m| m.name == "iso_a4_210x297mm")
        .expect("[test error]: Missing A4 in ippeveprinter media")
}

#[test]
fn prints_a4_pwg_raster_and_pdf() {
    let Some(exe) = find_tool("ippeveprinter") else {
        eprintln!("note: ippeveprinter not installed; skipping");
        return;
    };
    for (tag, dpi, format) in [
        ("pwg", 300, DocumentFormat::PwgRaster(RasterType::Black1)),
        // 200 dpi is not a PWG raster resolution of ippeveprinter, so the
        // job goes out as PDF.
        ("pdf", 200, DocumentFormat::Pdf),
    ] {
        let eve = EvePrinter::start(&exe, tag);
        let printer = PagePrinter::new(&eve.uri()).unwrap();
        let caps = printer.capabilities().unwrap();
        assert_eq!(caps.raster_dpis(), [300, 600], "{caps:?}");
        assert_eq!(caps.choose_format(dpi).unwrap(), format);
        let media = a4(&printer);
        let pages = [sample_page(&media, dpi), sample_page(&media, dpi)];
        let outcome = printer
            .print(&pages, dpi, &media, "stripsmith test")
            .unwrap_or_else(|e| panic!("{e}\n{}", eve.log()));
        assert_eq!(outcome.format, format);
        assert_eq!(
            outcome.state,
            JobState::Completed,
            "{outcome:?}\n{}",
            eve.log()
        );
        let docs = eve.documents();
        assert_eq!(docs.len(), 1, "{docs:?}\n{}", eve.log());
        let bytes = std::fs::read(&docs[0]).unwrap();
        match format {
            DocumentFormat::PwgRaster(_) => {
                assert!(bytes.starts_with(b"RaS2PwgRaster\0"));
                check_raster_with_pwgtopdf(&docs[0], &eve.spool);
            }
            DocumentFormat::Pdf => {
                assert!(bytes.starts_with(b"%PDF-"));
                if let Ok(dir) = std::env::var("STRIPSMITH_KEEP_PAGES") {
                    let _ = std::fs::copy(&docs[0], Path::new(&dir).join("job.pdf"));
                }
                if let Some(info) = pdfinfo(&docs[0]) {
                    assert!(info.contains("Pages:           2"), "{info}");
                    assert!(info.contains("595.276 x 841.89 pts"), "{info}");
                }
            }
        }
    }
}

/// Converts the spooled PWG raster with cups-filters' `pwgtopdf` and checks
/// the result with `pdfinfo`; skipped when either is missing.
fn check_raster_with_pwgtopdf(raster: &Path, dir: &Path) {
    let filter = [
        "/usr/lib/cups/filter/pwgtopdf",
        "/usr/libexec/cups/filter/pwgtopdf",
    ]
    .into_iter()
    .map(PathBuf::from)
    .find(|p| p.is_file());
    let (Some(filter), Some(_)) = (filter, find_tool("pdfinfo")) else {
        eprintln!("note: pwgtopdf or pdfinfo not installed; raster not cross-checked");
        return;
    };
    let out = Command::new(filter)
        .args(["1", "user", "title", "1", ""])
        .arg(raster)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "pwgtopdf failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let pdf = dir.join("converted.pdf");
    std::fs::write(&pdf, &out.stdout).unwrap();
    let info = pdfinfo(&pdf).unwrap();
    assert!(info.contains("Pages:           2"), "{info}");
    // pwgtopdf sizes pages from Width, Height and HWResolution: 2480 x
    // 3508 dots at 300 dpi.
    assert!(info.contains("595.2 x 841.92 pts (A4)"), "{info}");
    if let Ok(dir) = std::env::var("STRIPSMITH_KEEP_PAGES") {
        let _ = std::fs::copy(&pdf, Path::new(&dir).join("pwg-via-pwgtopdf.pdf"));
        let _ = std::fs::copy(raster, Path::new(&dir).join("job.pwg"));
    }
}

#[test]
fn sgray_8_raster_converts() {
    let media = JobMedia {
        name: "iso_a4_210x297mm".into(),
        width: 21000,
        height: 29700,
        margins: stripsmith_printer::Margins {
            top: 500,
            bottom: 500,
            left: 500,
            right: 500,
        },
    };
    let pages = [sample_page(&media, 300), sample_page(&media, 300)];
    let doc = stripsmith_printer::page::pwg::write(&pages, 300, RasterType::Sgray8, &media);
    let dir = std::env::temp_dir().join(format!("stripsmith-sgray-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join("sgray.pwg");
    std::fs::write(&path, doc).unwrap();
    check_raster_with_pwgtopdf(&path, &dir);
    let _ = std::fs::remove_dir_all(&dir);
}
