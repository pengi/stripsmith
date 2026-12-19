use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use tempfile::TempDir;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..")
}

fn sample() -> PathBuf {
    root().join("stripsmith-bundle/tests/fixtures/sample.strip")
}

fn run(args: &[&str]) -> Output {
    let fonts = root().join("stripsmith-render/tests/fixtures/fonts");
    Command::new(env!("CARGO_BIN_EXE_stripsmith"))
        .args(["--no-system-fonts", "--font-dir"])
        .arg(fonts)
        .args(args)
        .output()
        .expect("run stripsmith")
}

fn code(o: &Output) -> i32 {
    o.status.code().expect("exit code")
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

fn is_png(path: &Path) -> bool {
    std::fs::read(path).is_ok_and(|d| d.starts_with(b"\x89PNG"))
}

fn s(p: &Path) -> &str {
    p.to_str().unwrap()
}

#[test]
fn preview_bundle_directory() {
    let dir = TempDir::new().unwrap();
    let out = dir.path().join("a.png");
    let o = run(&["preview", s(&sample()), "-o", s(&out)]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    assert!(is_png(&out));
}

#[test]
fn preview_csv_three_rows() {
    let dir = TempDir::new().unwrap();
    let csv = dir.path().join("names.csv");
    std::fs::write(&csv, "name\nAda\nGrace\nAlan\n").unwrap();
    let out = dir.path().join("out-{n}.png");
    let o = run(&["preview", s(&sample()), "--data", s(&csv), "-o", s(&out)]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    for n in 1..=3 {
        assert!(is_png(&dir.path().join(format!("out-{n}.png"))), "{n}");
    }
}

#[test]
fn preview_json_data_and_row() {
    let dir = TempDir::new().unwrap();
    let json = dir.path().join("d.json");
    std::fs::write(&json, r#"[{"name": "A"}, {"name": 42}, {"name": null}]"#).unwrap();
    let out = dir.path().join("o-{n}.png");
    let o = run(&[
        "preview",
        s(&sample()),
        "--data",
        s(&json),
        "--row",
        "2",
        "-o",
        s(&out),
    ]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    assert!(is_png(&dir.path().join("o-2.png")));
    assert!(!dir.path().join("o-1.png").exists());
}

#[test]
fn set_overrides_data() {
    let dir = TempDir::new().unwrap();
    let json = dir.path().join("d.json");
    std::fs::write(&json, r#"{"name": "Data"}"#).unwrap();
    let a = dir.path().join("a.png");
    let b = dir.path().join("b.png");
    assert_eq!(
        code(&run(&[
            "preview",
            s(&sample()),
            "--data",
            s(&json),
            "-o",
            s(&a)
        ])),
        0
    );
    let o = run(&[
        "preview",
        s(&sample()),
        "--data",
        s(&json),
        "-s",
        "name=Override",
        "-o",
        s(&b),
    ]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    assert_ne!(std::fs::read(&a).unwrap(), std::fs::read(&b).unwrap());
}

#[test]
fn missing_placeholder_in_output_path_is_usage_error() {
    let dir = TempDir::new().unwrap();
    let csv = dir.path().join("n.csv");
    std::fs::write(&csv, "name\na\nb\nc\n").unwrap();
    let out = dir.path().join("out.png");
    let o = run(&["preview", s(&sample()), "--data", s(&csv), "-o", s(&out)]);
    assert_eq!(code(&o), 2);
    assert_eq!(
        stderr(&o).trim(),
        "[usage error]: Missing `{n}` in output path for 3 rows"
    );
    assert!(!out.exists());
}

#[test]
fn validate_clean_and_mismatch() {
    let o = run(&["validate", s(&sample())]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    let o = run(&["validate", s(&sample()), "--tape-width", "24"]);
    assert_eq!(code(&o), 1);
    assert!(stderr(&o).contains("[validation error]"));
}

#[test]
fn unknown_device_is_usage_error() {
    let o = run(&["validate", s(&sample()), "--device", "nope"]);
    assert_eq!(code(&o), 2);
    assert_eq!(stderr(&o).trim(), "[usage error]: Unknown device `nope`");
}

#[test]
fn schema_is_json() {
    for kind in ["template", "command"] {
        let o = run(&["schema", kind]);
        assert_eq!(code(&o), 0);
        serde_json::from_slice::<serde_json::Value>(&o.stdout).expect("json");
    }
}

#[test]
fn fonts_lists_font_dir() {
    let o = run(&["fonts", "--search", "dejavu"]);
    assert_eq!(code(&o), 0);
    let out = String::from_utf8_lossy(&o.stdout).into_owned();
    assert!(out.contains("DejaVu Sans"), "{out}");
    assert!(out.contains("embedding="), "{out}");
}

#[test]
fn new_then_validate() {
    let dir = TempDir::new().unwrap();
    for name in ["lbl.strip", "lbl-dir"] {
        let path = dir.path().join(name);
        let o = run(&["new", s(&path), "--tape-width", "18", "--name", "Test"]);
        assert_eq!(code(&o), 0, "{}", stderr(&o));
        let o = run(&["validate", s(&path), "--tape-width", "18"]);
        assert_eq!(code(&o), 0, "{}", stderr(&o));
    }
}

/// Writes the sample with `name` required and returns its path.
fn required_sample(dir: &TempDir) -> PathBuf {
    let raw = std::fs::read_to_string(sample().join("template.json")).unwrap();
    let mut t: serde_json::Value = serde_json::from_str(&raw).unwrap();
    t["fields"][0]["when_missing"] = "required".into();
    let path = dir.path().join("required.json");
    std::fs::write(&path, t.to_string()).unwrap();
    path
}

#[test]
fn missing_required_value_previews_and_fails_validation() {
    const ERROR: &str = "[render error]: Missing value for required field `name`";
    let dir = TempDir::new().unwrap();
    let template = required_sample(&dir);
    let out = dir.path().join("a.png");
    let o = run(&["preview", s(&template), "-o", s(&out)]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    assert!(is_png(&out));
    assert!(stderr(&o).lines().any(|l| l == ERROR), "{}", stderr(&o));

    let o = run(&["validate", s(&template)]);
    assert_eq!(code(&o), 1);
    assert!(stderr(&o).lines().all(|l| l == ERROR), "{}", stderr(&o));
    let csv = dir.path().join("n.csv");
    std::fs::write(&csv, "name\nAda\n").unwrap();
    let o = run(&["validate", s(&template), "--data", s(&csv)]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
}
