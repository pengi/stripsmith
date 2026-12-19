//! Page printer commands against `ippeveprinter`; skipped when it is not
//! installed. No job reaches a real printer or CUPS queue.

#[path = "../../stripsmith-app/tests/support/ippeve.rs"]
mod ippeve;

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use ippeve::{EvePrinter, a4_template};
use tempfile::TempDir;

struct Env {
    dir: TempDir,
}

impl Env {
    fn new() -> Self {
        Self {
            dir: TempDir::new().unwrap(),
        }
    }

    fn path(&self, name: &str) -> PathBuf {
        self.dir.path().join(name)
    }

    fn run(&self, args: &[&str]) -> Output {
        let fonts =
            Path::new(env!("CARGO_MANIFEST_DIR")).join("../stripsmith-render/tests/fixtures/fonts");
        Command::new(env!("CARGO_BIN_EXE_stripsmith"))
            .env("STRIPSMITH_CONFIG_DIR", self.path("config"))
            .env("STRIPSMITH_STATE_DIR", self.path("state"))
            .env_remove("STRIPSMITH_FAKE_PROBE")
            .args(["--no-system-fonts", "--font-dir"])
            .arg(fonts)
            .args(args)
            .output()
            .expect("run stripsmith")
    }

    fn template(&self, width: f64, height: f64) -> String {
        let path = self.path(&format!("page-{width}x{height}.json"));
        std::fs::write(&path, a4_template(width, height)).unwrap();
        path.to_string_lossy().into_owned()
    }
}

fn code(o: &Output) -> i32 {
    o.status.code().unwrap_or(-1)
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

/// Returns width and height of a PNG from its IHDR chunk.
fn png_size(path: &Path) -> (u32, u32) {
    let b = std::fs::read(path).unwrap();
    let be = |i: usize| u32::from_be_bytes([b[i], b[i + 1], b[i + 2], b[i + 3]]);
    (be(16), be(20))
}

#[test]
fn add_status_and_print_on_page_printer() {
    let Some(eve) = EvePrinter::start("cli") else {
        return;
    };
    let e = Env::new();
    let uri = eve.uri();
    let o = e.run(&["printers", "add", "office", &uri]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    assert_eq!(stdout(&o), "added page printer `office`: Example Printer\n");
    let cfg = std::fs::read_to_string(e.path("config/config.toml")).unwrap();
    assert!(cfg.contains("kind = \"page\""), "{cfg}");
    assert!(!cfg.contains("device"), "{cfg}");
    let o = e.run(&["printers", "list"]);
    assert_eq!(stdout(&o), format!("* office\tpage\t{uri}\t-\n"));

    let o = e.run(&["status"]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    let out = stdout(&o);
    assert!(out.contains("state: idle"), "{out}");
    assert!(out.contains("model: Example Printer"), "{out}");
    assert!(out.contains("loaded media: Letter"), "{out}");

    let a4 = e.template(210.0, 297.0);
    let csv = e.path("names.csv");
    std::fs::write(&csv, "name\nAda\nGrace\n").unwrap();
    // Letter is loaded: A4 refuses until the mismatch is allowed.
    let o = e.run(&["auto", &a4, "--data", csv.to_str().unwrap()]);
    assert_eq!(code(&o), 1, "{}", stdout(&o));
    assert!(
        stderr(&o).starts_with("[media mismatch]: Unloaded A4 paper in printer `office`"),
        "{}",
        stderr(&o)
    );
    let o = e.run(&[
        "auto",
        &a4,
        "--data",
        csv.to_str().unwrap(),
        "--allow-media-mismatch",
    ]);
    assert_eq!(code(&o), 0, "{}\n{}", stderr(&o), eve.log());
    assert!(!stderr(&o).contains("[tape"), "{}", stderr(&o));
    let out = stdout(&o);
    assert!(
        out.starts_with("printed 2 pages on A4 as vector application/pdf (job "),
        "{out}"
    );
    assert!(out.ends_with(", completed)\n"), "{out}");
    assert_eq!(eve.documents().len(), 1);

    // `print` needs no session on a page printer; sessions refuse.
    let o = e.run(&["print", &a4, "--allow-tape-mismatch"]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    assert!(
        stdout(&o).starts_with("printed 1 page on A4"),
        "{}",
        stdout(&o)
    );
    for args in [
        &["start"][..],
        &["finish"][..],
        &["print", &a4, "--finish"][..],
        &["tape", "show"][..],
    ] {
        let o = e.run(args);
        assert_ne!(code(&o), 0, "{args:?}");
        assert!(
            stderr(&o).starts_with("[print error]: Unsupported ")
                && stderr(&o).contains(" on page printer `office`"),
            "{args:?}: {}",
            stderr(&o)
        );
    }

    let odd = e.template(123.0, 77.0);
    let o = e.run(&["auto", &odd]);
    assert_eq!(code(&o), 2);
    assert!(
        stderr(&o).starts_with("[print error]: Unsupported page size 123 × 77 mm on printer `office`, printer supports: "),
        "{}",
        stderr(&o)
    );
}

#[test]
fn prints_reference_sheet() {
    let Some(eve) = EvePrinter::start("cli-reference") else {
        return;
    };
    let e = Env::new();
    let uri = eve.uri();
    let sheet = e.path("sheet.json");
    let template = serde_json::json!({
        "name": "Stickers",
        "media": {"type": "label_sheet", "width": 210, "height": 297, "columns": 3, "rows": 8},
        "fields": [{"name": "name", "when_missing": "required"}],
        "elements": []
    });
    std::fs::write(&sheet, template.to_string()).unwrap();
    let sheet = sheet.to_str().unwrap();

    // Letter is loaded: A4 refuses until the mismatch is allowed.
    let o = e.run(&["--printer", &uri, "reference-sheet", sheet]);
    assert_eq!(code(&o), 1, "{}", stdout(&o));
    assert!(stderr(&o).starts_with("[media mismatch]"), "{}", stderr(&o));
    let allow = "--allow-media-mismatch";
    let o = e.run(&["--printer", &uri, "reference-sheet", sheet, allow]);
    assert_eq!(code(&o), 0, "{}\n{}", stderr(&o), eve.log());
    assert!(
        stderr(&o).starts_with("[media warning]: Unloaded A4 paper"),
        "{}",
        stderr(&o)
    );
    let out = stdout(&o);
    assert!(
        out.starts_with("printed reference sheet, 1 page on A4 as vector application/pdf (job ")
            && out.ends_with(", completed)\n"),
        "{out}"
    );
    assert_eq!(eve.documents().len(), 1);

    let page = e.template(210.0, 297.0);
    let o = e.run(&["--printer", &uri, "reference-sheet", &page]);
    assert_eq!(code(&o), 2);
    assert_eq!(
        stderr(&o),
        "[print error]: Unsupported page media for reference sheet, expected label_sheet media\n"
    );
}

#[test]
fn unreachable_page_printer_adds_with_warning() {
    let e = Env::new();
    let o = e.run(&["printers", "add", "gone", "ipp://127.0.0.1:1/ipp/print"]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    assert!(
        stderr(&o).starts_with("[printer warning]: Cannot read page printer capabilities: "),
        "{}",
        stderr(&o)
    );
    assert_eq!(stdout(&o), "added page printer `gone`: model unknown\n");
    let o = e.run(&[
        "printers",
        "add",
        "x",
        "ipp://127.0.0.1:1/ipp/print",
        "--device",
        "brother-pt-p750w",
    ]);
    assert_ne!(code(&o), 0);
    assert_eq!(
        stderr(&o),
        "[config error]: Unsupported device `brother-pt-p750w` for page printer `x`\n"
    );
}

#[test]
fn page_preview_modes_and_pixels_per_mm() {
    let e = Env::new();
    let a4 = e.template(210.0, 297.0);
    let png = e.path("a4.png");
    let out = png.to_str().unwrap();
    let o = e.run(&["preview", &a4, "-o", out, "--pixels-per-mm", "4"]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    assert_eq!(png_size(&png), (840, 1188));
    let smooth = {
        let o = e.run(&[
            "preview", &a4, "-o", out, "--scale", "0.5", "--mode", "smooth",
        ]);
        assert_eq!(code(&o), 0, "{}", stderr(&o));
        std::fs::read(&png).unwrap()
    };
    let dots = {
        let o = e.run(&[
            "preview", &a4, "-o", out, "--scale", "0.5", "--mode", "dots",
        ]);
        assert_eq!(code(&o), 0, "{}", stderr(&o));
        std::fs::read(&png).unwrap()
    };
    assert_ne!(smooth, dots);
    // A vector page is smooth by default.
    let o = e.run(&["preview", &a4, "-o", out, "--scale", "0.5"]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    assert_eq!(std::fs::read(&png).unwrap(), smooth);

    let o = e.run(&[
        "preview",
        &a4,
        "-o",
        out,
        "--scale",
        "1",
        "--pixels-per-mm",
        "4",
    ]);
    assert_ne!(code(&o), 0);
    assert!(stderr(&o).contains("cannot be used with"), "{}", stderr(&o));
    let o = e.run(&["preview", &a4, "-o", out, "--mode", "pixels"]);
    assert_ne!(code(&o), 0);
    let o = e.run(&["preview", &a4, "-o", out, "--pixels-per-mm", "1000"]);
    assert_ne!(code(&o), 0);
    assert!(
        stderr(&o).contains("Invalid pixels per mm"),
        "{}",
        stderr(&o)
    );
}

#[test]
fn page_preview_and_validate_need_no_tape_profile() {
    let e = Env::new();
    let a4 = e.template(210.0, 297.0);
    let png = e.path("a4.png");
    let o = e.run(&["preview", &a4, "-o", png.to_str().unwrap()]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    // 3508 dots at 300 dpi, scaled to a 2000 px long side.
    let (w, h) = png_size(&png);
    assert!((1999..=2001).contains(&h) && w < h, "{w}x{h}");
    let o = e.run(&[
        "preview",
        &a4,
        "-o",
        png.to_str().unwrap(),
        "--scale",
        "0.1",
    ]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    assert_eq!(png_size(&png), (248, 351));

    let o = e.run(&["validate", &a4]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    assert_eq!(stderr(&o), "");
    let o = e.run(&["validate", &a4, "--device", "brother-pt-p750w"]);
    assert_eq!(
        stderr(&o),
        "[usage error]: Unsupported device `brother-pt-p750w` for page media\n"
    );
}

/// A label sheet template writes one image per sheet, with `--labels` one
/// per label.
#[test]
fn label_sheet_previews() {
    let e = Env::new();
    let mut t: serde_json::Value = serde_json::from_str(&a4_template(210.0, 297.0)).unwrap();
    t["media"] = serde_json::json!({"type": "label_sheet", "width": 210, "height": 297,
        "columns": 2, "rows": 2, "gap": {"x": 4}, "resolution": 150});
    t["elements"][0]["size"]["width"] = 80.into();
    let path = e.path("sheet.json");
    std::fs::write(&path, t.to_string()).unwrap();
    let csv = e.path("rows.csv");
    std::fs::write(&csv, "name\na\nb\nc\nd\ne\n").unwrap();
    let (path, csv) = (path.to_str().unwrap(), csv.to_str().unwrap());
    let run = |out: &str, extra: &[&str]| {
        let out = e.path(out);
        let mut args = vec!["preview", path, "--scale", "0.5"];
        args.extend(["-o", out.to_str().unwrap()]);
        args.extend(extra);
        e.run(&args)
    };
    let ok = |o: Output| assert_eq!((code(&o), stderr(&o)), (0, String::new()));
    let written = |prefix: &str| {
        let mut names: Vec<String> = std::fs::read_dir(e.dir.path())
            .unwrap()
            .map(|f| f.unwrap().file_name().into_string().unwrap())
            .filter(|n| n.starts_with(prefix))
            .collect();
        names.sort();
        names
    };

    ok(run("s-{n}.png", &["--data", csv]));
    assert_eq!(written("s-"), ["s-1.png", "s-2.png"]);
    // 1240 × 1754 dots.
    assert_eq!(png_size(&e.path("s-1.png")), (620, 877));
    assert_eq!(png_size(&e.path("s-2.png")), (620, 877));
    // One row fills one sheet, which needs no number in the path.
    ok(run("row.png", &["--data", csv, "--row", "5"]));
    let read = |name: &str| std::fs::read(e.path(name)).unwrap();
    assert_eq!(read("row.png"), read("s-2.png"));
    assert_ne!(read("s-1.png"), read("s-2.png"));

    ok(run("l-{n}.png", &["--data", csv, "--labels"]));
    assert_eq!(
        written("l-"),
        ["l-1.png", "l-2.png", "l-3.png", "l-4.png", "l-5.png"]
    );
    // 103 × 148.5 mm: 608 × 876 dots.
    assert_eq!(png_size(&e.path("l-1.png")), (304, 438));

    for (extra, message) in [
        (&["--data", csv][..], "2 sheets"),
        (&["--data", csv, "--labels"], "5 rows"),
    ] {
        let o = run("one.png", extra);
        assert_eq!(code(&o), 2);
        assert_eq!(
            stderr(&o),
            format!("[usage error]: Missing `{{n}}` in output path for {message}\n")
        );
    }
}
