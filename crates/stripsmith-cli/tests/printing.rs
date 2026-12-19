//! Printer configuration, sessions and print commands against `file://`
//! printers; tape checks use the `STRIPSMITH_FAKE_PROBE` test hook.

use std::fs::File;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use stripsmith_model::pt_p750w;
use stripsmith_printer::brother::job::encode_finish;
use stripsmith_printer::{JobOptions, PrinterUri};
use tempfile::TempDir;

fn root() -> PathBuf {
    Path::new(env!("CARGO_MANIFEST_DIR")).join("..")
}

fn sample() -> PathBuf {
    root().join("stripsmith-bundle/tests/fixtures/sample.strip")
}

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

    fn state_dir(&self) -> PathBuf {
        self.path("state")
    }

    fn dump(&self) -> PathBuf {
        self.path("dump.bin")
    }

    fn uri(&self) -> String {
        PrinterUri::File { path: self.dump() }.to_string()
    }

    fn run_with(&self, probe: Option<&str>, args: &[&str]) -> Output {
        let fonts = root().join("stripsmith-render/tests/fixtures/fonts");
        let mut cmd = Command::new(env!("CARGO_BIN_EXE_stripsmith"));
        cmd.env("STRIPSMITH_CONFIG_DIR", self.path("config"))
            .env("STRIPSMITH_STATE_DIR", self.state_dir())
            .env_remove("STRIPSMITH_FAKE_PROBE")
            .args(["--no-system-fonts", "--font-dir"])
            .arg(fonts)
            .args(args);
        if let Some(p) = probe {
            cmd.env("STRIPSMITH_FAKE_PROBE", p);
        }
        cmd.output().expect("run stripsmith")
    }

    fn run(&self, args: &[&str]) -> Output {
        self.run_with(None, args)
    }

    /// Adds printer `p750w` as the default, pointing at the dump file.
    fn add_printer(&self) {
        let uri = self.uri();
        let o = self.run(&["printers", "add", "p750w", &uri]);
        assert_eq!(code(&o), 0, "{}", stderr(&o));
    }

    fn data(&self, rows: &[&str]) -> PathBuf {
        let csv = self.path("names.csv");
        std::fs::write(&csv, format!("name\n{}\n", rows.join("\n"))).unwrap();
        csv
    }

    fn state_json(&self) -> serde_json::Value {
        match std::fs::read(self.state_dir().join("printer-p750w.json")) {
            Ok(raw) => serde_json::from_slice(&raw).unwrap(),
            Err(_) => serde_json::Value::Null,
        }
    }

    fn dump_bytes(&self) -> Vec<u8> {
        std::fs::read(self.dump()).unwrap_or_default()
    }
}

fn code(o: &Output) -> i32 {
    o.status.code().expect("exit code")
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).into_owned()
}

fn s(p: &Path) -> &str {
    p.to_str().unwrap()
}

/// Splits a dump at each job start (100 NUL bytes, then `ESC @`).
fn jobs(dump: &[u8]) -> Vec<&[u8]> {
    let mut marker = vec![0u8; 100];
    marker.extend([0x1b, b'@']);
    let starts: Vec<usize> = (0..dump.len().saturating_sub(marker.len() - 1))
        .filter(|&i| dump[i..].starts_with(&marker))
        .collect();
    starts
        .iter()
        .enumerate()
        .map(|(n, &a)| &dump[a..starts.get(n + 1).copied().unwrap_or(dump.len())])
        .collect()
}

/// Returns the first `ESC i K` argument of a job.
fn advanced_mode(job: &[u8]) -> u8 {
    let at = job
        .windows(3)
        .position(|w| w == [0x1b, b'i', b'K'])
        .expect("ESC i K");
    job[at + 3]
}

const CHAIN_OFF: u8 = 0x08;
const HALF_CUT: u8 = 0x04;

fn pages(job: &[u8]) -> usize {
    // Each page ends with FF (0x0c) or Control-Z (0x1a) after its raster; count
    // `ESC i z` print information commands instead, one per page.
    job.windows(3).filter(|w| *w == [0x1b, b'i', b'z']).count()
}

#[test]
fn printers_add_list_remove_default() {
    let e = Env::new();
    // Adding probes the printer; the fake keeps the test off the network.
    let unreachable = Some("unreachable");
    let o = e.run_with(unreachable, &["printers", "add", "a", "tcp://a.local"]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    assert!(
        stderr(&o).starts_with("[printer warning]: Cannot detect printer model: "),
        "{}",
        stderr(&o)
    );
    assert_eq!(
        stdout(&o),
        "added printer `a`: Brother PT-P750W (not detected)\n"
    );
    let o = e.run_with(
        unreachable,
        &[
            "printers",
            "add",
            "b",
            "tcp://b.local",
            "--device",
            "brother-pt-p750w",
        ],
    );
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    let o = e.run(&["printers", "list"]);
    let out = stdout(&o);
    assert!(
        out.contains("* a\tptouch\ttcp://a.local\tbrother-pt-p750w"),
        "{out}"
    );
    assert!(out.contains("  b\tptouch\ttcp://b.local"), "{out}");

    let o = e.run_with(
        unreachable,
        &["printers", "add", "c", "tcp://c.local", "--default"],
    );
    assert_eq!(code(&o), 0);
    assert!(stdout(&e.run(&["printers", "list"])).contains("* c\t"));

    let cfg = std::fs::read_to_string(e.path("config/config.toml")).unwrap();
    assert!(cfg.contains("default_printer = \"c\""), "{cfg}");
    assert!(cfg.contains("[printers.a]"), "{cfg}");

    let o = e.run(&["printers", "remove", "c"]);
    assert_eq!(code(&o), 0);
    let cfg = std::fs::read_to_string(e.path("config/config.toml")).unwrap();
    assert!(!cfg.contains("default_printer"), "{cfg}");
}

#[test]
fn config_errors() {
    let e = Env::new();
    let o = e.run(&["status"]);
    assert_eq!(code(&o), 2);
    assert_eq!(
        stderr(&o).trim(),
        "[config error]: Missing printer: add one with `stripsmith printers add` or pass `--printer`"
    );
    let o = e.run(&["--printer", "nope", "status"]);
    assert_eq!(code(&o), 2);
    assert_eq!(stderr(&o).trim(), "[config error]: Unknown printer `nope`");
    e.add_printer();
    let o = e.run(&["printers", "add", "p750w", "tcp://x"]);
    assert_eq!(code(&o), 2);
    assert!(stderr(&o).starts_with("[config error]: Duplicate printer"));
    let o = e.run(&["printers", "add", "bad/name", "tcp://x"]);
    assert_eq!(code(&o), 2);
    assert!(stderr(&o).starts_with("[config error]: Invalid printer name"));
    let o = e.run(&["printers", "add", "x", "ftp://x"]);
    assert_eq!(code(&o), 2);
    assert!(stderr(&o).starts_with("[uri error]"), "{}", stderr(&o));
    let o = e.run(&["printers", "add", "x", "tcp://x", "--device", "nope"]);
    assert_eq!(code(&o), 2);
    assert!(stderr(&o).starts_with("[config error]: Unknown device"));
    let o = e.run(&["printers", "remove", "zzz"]);
    assert_eq!(code(&o), 2);
    std::fs::write(e.path("config/config.toml"), "default_printer = [").unwrap();
    let o = e.run(&["printers", "list"]);
    assert_eq!(code(&o), 2);
    assert!(
        stderr(&o).starts_with("[config error]: Invalid"),
        "{}",
        stderr(&o)
    );
}

#[test]
fn session_start_print_print_finish() {
    let e = Env::new();
    e.add_printer();
    let tpl = sample();
    let data = e.data(&["Ada", "Grace"]);

    let o = e.run(&["start"]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    assert!(stderr(&o).contains("[tape warning]"), "no probe warning");

    let o = e.run(&["print", s(&tpl), "--data", s(&data)]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    assert!(stdout(&o).contains("printed 2 labels on 12 mm tape (completion unconfirmed)"));
    let o = e.run(&["print", s(&tpl), "--data", s(&data), "--row", "2"]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    assert!(stdout(&o).contains("printed 1 label on 12 mm tape"));

    let st = e.state_json();
    assert_eq!(st["chain_open"], true);
    assert_eq!(st["chain_tape_width_mm"], 12.0);
    assert_eq!(st["session"]["labels_printed"], 3);
    assert_eq!(st["session"]["jobs"], 2);

    let o = e.run(&["finish"]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    let st = e.state_json();
    assert_eq!(st["chain_open"], false);
    assert!(st["session"].is_null());

    let dump = e.dump_bytes();
    let js = jobs(&dump);
    assert_eq!(js.len(), 3);
    assert_eq!(pages(js[0]), 2);
    assert_eq!(pages(js[1]), 1);
    // Chain printing on = bit 3 clear; half cut on the laminated sample.
    assert_eq!(advanced_mode(js[0]) & CHAIN_OFF, 0);
    assert_ne!(advanced_mode(js[0]) & HALF_CUT, 0);
    assert_eq!(advanced_mode(js[1]) & CHAIN_OFF, 0);
    let finish = encode_finish(&pt_p750w(), &JobOptions::new(12.0)).unwrap();
    assert_eq!(js[2], finish.bytes.as_slice());
}

#[test]
fn no_half_cut_flag() {
    let e = Env::new();
    e.add_printer();
    e.run(&["start"]);
    let o = e.run(&["print", s(&sample()), "--no-half-cut"]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    let dump = e.dump_bytes();
    assert_eq!(advanced_mode(jobs(&dump)[0]) & HALF_CUT, 0);
}

#[test]
fn finish_defer_then_start_reports_chain_and_auto_clears_it() {
    let e = Env::new();
    e.add_printer();
    let tpl = sample();
    e.run(&["start"]);
    assert_eq!(code(&e.run(&["print", s(&tpl)])), 0);
    let o = e.run(&["finish", "--defer"]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    assert_eq!(jobs(&e.dump_bytes()).len(), 1, "defer sends nothing");
    let st = e.state_json();
    assert_eq!(st["chain_open"], true);
    assert!(st["session"].is_null());

    let o = e.run(&["start"]);
    assert!(
        stdout(&o).contains("first label pushes the previous label out and cuts it"),
        "{}",
        stdout(&o)
    );
    e.run(&["finish", "--defer"]);

    let o = e.run(&["auto", s(&tpl)]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    let st = e.state_json();
    assert_eq!(st["chain_open"], false);
    let dump = e.dump_bytes();
    let js = jobs(&dump);
    // The first print, then auto's single job: no finish job.
    assert_eq!(js.len(), 2);
    assert_eq!(pages(js[1]), 1);
    // Its only page is the last: no chain printing, and the strip's cut
    // mode (half cut, auto cut off, no cut every).
    assert_eq!(advanced_mode(js[1]), CHAIN_OFF | HALF_CUT);
    assert!(js[1].windows(4).any(|w| w == [0x1b, b'i', b'M', 0x00]));
    assert!(!js[1].windows(3).any(|w| w == [0x1b, b'i', b'A']));
    assert!(stdout(&o).contains("then fed and cut"), "{}", stdout(&o));
}

#[test]
fn print_finish_ends_session_without_finish_page() {
    let e = Env::new();
    e.add_printer();
    let tpl = sample();
    let data = e.data(&["Ada", "Grace"]);

    // Without a session there is nothing to finish.
    let o = e.run(&["print", s(&tpl), "--finish"]);
    assert_eq!(code(&o), 2);
    assert_eq!(
        stderr(&o).trim(),
        "[session error]: Missing session for printer `p750w`: nothing to finish, use `stripsmith auto`"
    );
    assert!(e.dump_bytes().is_empty());

    e.run(&["start"]);
    assert_eq!(code(&e.run(&["print", s(&tpl)])), 0);
    let o = e.run(&["print", s(&tpl), "--data", s(&data), "--finish"]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    let out = stdout(&o);
    assert!(
        out.contains("printed 2 labels on 12 mm tape, then fed and cut"),
        "{out}"
    );
    assert!(
        out.contains("session finished: 3 labels in 2 jobs"),
        "{out}"
    );

    let st = e.state_json();
    assert_eq!(st["chain_open"], false);
    assert!(st["session"].is_null());
    let dump = e.dump_bytes();
    let js = jobs(&dump);
    assert_eq!(js.len(), 2, "no finish job");
    assert_eq!(pages(js[1]), 2);
    // Chain printing on after the first page, off after the last.
    let modes: Vec<u8> = js[1]
        .windows(4)
        .filter(|w| w[..3] == [0x1b, b'i', b'K'])
        .map(|w| w[3])
        .collect();
    assert_eq!(modes, [HALF_CUT, CHAIN_OFF | HALF_CUT]);

    // `auto` takes no `--finish`.
    let o = e.run(&["auto", s(&tpl), "--finish"]);
    assert_eq!(code(&o), 2);
}

#[test]
fn finish_without_chain_sends_nothing() {
    let e = Env::new();
    e.add_printer();
    e.run(&["start"]);
    let o = e.run(&["finish"]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    assert!(e.dump_bytes().is_empty());
}

#[test]
fn start_twice_keeps_session() {
    let e = Env::new();
    e.add_printer();
    e.run(&["start"]);
    let first = e.state_json()["session"]["started_at"].clone();
    let o = e.run(&["start"]);
    assert_eq!(code(&o), 0);
    assert!(stdout(&o).contains("session already active"));
    assert_eq!(e.state_json()["session"]["started_at"], first);
}

#[test]
fn session_errors() {
    let e = Env::new();
    e.add_printer();
    let tpl = sample();
    let o = e.run(&["print", s(&tpl)]);
    assert_eq!(code(&o), 2);
    assert_eq!(
        stderr(&o).trim(),
        "[session error]: Missing session for printer `p750w`: run `stripsmith start` or use `stripsmith auto`"
    );
    let o = e.run(&["finish"]);
    assert_eq!(code(&o), 2);
    assert!(stderr(&o).starts_with("[session error]: Missing session"));
    e.run(&["start"]);
    let o = e.run(&["auto", s(&tpl)]);
    assert_eq!(code(&o), 2);
    assert_eq!(
        stderr(&o).trim(),
        "[session error]: Session active for printer `p750w`: use `stripsmith print`"
    );
    assert!(e.dump_bytes().is_empty());
}

#[test]
fn lock_contention() {
    let e = Env::new();
    e.add_printer();
    std::fs::create_dir_all(e.state_dir()).unwrap();
    let lock = File::options()
        .create(true)
        .truncate(false)
        .write(true)
        .open(e.state_dir().join("printer-p750w.lock"))
        .unwrap();
    lock.lock().unwrap();
    let o = e.run(&["start"]);
    assert_eq!(code(&o), 2);
    assert_eq!(
        stderr(&o).trim(),
        "[session error]: Cannot lock printer `p750w`: in use by another stripsmith process"
    );
    drop(lock);
    assert_eq!(code(&e.run(&["start"])), 0);
}

#[test]
fn width_mismatch_refuses_without_sending() {
    let e = Env::new();
    e.add_printer();
    let probe = Some("state=idle,width=9");
    assert_eq!(code(&e.run_with(probe, &["start"])), 0);
    let o = e.run_with(probe, &["print", s(&sample())]);
    assert_eq!(code(&o), 1, "{}", stderr(&o));
    assert!(
        stderr(&o).contains("Expected tape size 12 mm, loaded 9 mm"),
        "{}",
        stderr(&o)
    );
    assert!(e.dump_bytes().is_empty());
    // Another print width refuses even with the override.
    let o = e.run_with(probe, &["print", s(&sample()), "--allow-tape-mismatch"]);
    assert_eq!(code(&o), 1, "{}", stderr(&o));
    assert!(
        !stderr(&o).contains("--allow-tape-mismatch"),
        "{}",
        stderr(&o)
    );
    assert!(e.dump_bytes().is_empty());
    let o = e.run_with(probe, &["tape", "set", "--width", "12"]);
    assert_eq!(code(&o), 1);
    assert!(stderr(&o).starts_with("[tape mismatch]: Expected 12 mm tape, loaded 9 mm"));
}

#[test]
fn unconfirmed_colours_refuse_until_tape_set() {
    let e = Env::new();
    e.add_printer();
    let tpl = sample();
    let probe = Some("state=idle,width=12");
    assert_eq!(code(&e.run_with(probe, &["start"])), 0);
    let o = e.run_with(probe, &["print", s(&tpl)]);
    assert_eq!(code(&o), 1);
    assert_eq!(
        stderr(&o).trim(),
        "[tape mismatch]: Unconfirmed tape colours for 12 mm tape: \
         run `stripsmith tape set` or allow mismatch"
    );
    assert!(e.dump_bytes().is_empty());
    // Unknown colours are not wrong colours: the override prints.
    let o = e.run_with(probe, &["print", s(&tpl), "--allow-tape-mismatch"]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    assert!(
        stderr(&o).contains(
            "[tape warning]: Unconfirmed tape colours for 12 mm tape: colours not checked"
        ),
        "{}",
        stderr(&o)
    );
    assert_eq!(jobs(&e.dump_bytes()).len(), 1);

    // Wrong colours are a warning from model validation that refuses
    // without override.
    let o = e.run_with(
        probe,
        &[
            "tape",
            "set",
            "--tape-color",
            "yellow",
            "--text-color",
            "black",
        ],
    );
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    let o = e.run_with(probe, &["print", s(&tpl)]);
    assert_eq!(code(&o), 1);
    assert!(
        stderr(&o).contains("[validation warning]: Expected white tape, loaded yellow"),
        "{}",
        stderr(&o)
    );
    assert!(
        stderr(&o).contains(
            "[print error]: Refused tape mismatch: pass --allow-tape-mismatch to print on loaded tape"
        ),
        "{}",
        stderr(&o)
    );
    assert_eq!(jobs(&e.dump_bytes()).len(), 1);
    let o = e.run_with(probe, &["print", s(&tpl), "--allow-tape-mismatch"]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    assert!(
        stderr(&o).contains("[validation warning]: Expected white tape, loaded yellow"),
        "{}",
        stderr(&o)
    );
    assert_eq!(jobs(&e.dump_bytes()).len(), 2);

    let o = e.run_with(probe, &["tape", "set", "--from-template", s(&tpl)]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    let o = e.run(&["tape", "show"]);
    assert!(
        stdout(&o).starts_with("12 mm laminated, black on white"),
        "{}",
        stdout(&o)
    );
    let o = e.run_with(probe, &["print", s(&tpl)]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    assert_eq!(jobs(&e.dump_bytes()).len(), 3);
}

#[test]
fn tape_change_with_open_chain_warns() {
    let e = Env::new();
    e.add_printer();
    let tpl = sample();
    let p12 = Some("state=idle,width=12");
    e.run_with(p12, &["tape", "set", "--from-template", s(&tpl)]);
    e.run_with(p12, &["start"]);
    assert_eq!(code(&e.run_with(p12, &["print", s(&tpl)])), 0);
    assert_eq!(code(&e.run_with(p12, &["finish", "--defer"])), 0);

    let o = e.run_with(Some("state=idle,width=9"), &["start"]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    assert!(
        stderr(&o).contains(
            "[tape warning]: Tape changed with label in printer: last label on 12 mm tape uncut"
        ),
        "{}",
        stderr(&o)
    );
    assert_eq!(e.state_json()["chain_open"], false);
}

#[test]
fn finish_after_tape_swap_sends_nothing() {
    let e = Env::new();
    e.add_printer();
    let tpl = sample();
    let p12 = Some("state=idle,width=12");
    e.run_with(p12, &["tape", "set", "--from-template", s(&tpl)]);
    e.run_with(p12, &["start"]);
    e.run_with(p12, &["print", s(&tpl)]);
    let o = e.run_with(Some("state=idle,width=9"), &["finish"]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    assert!(stderr(&o).contains("last label on 12 mm tape uncut"));
    assert_eq!(jobs(&e.dump_bytes()).len(), 1);
    assert!(e.state_json()["session"].is_null());
}

#[test]
fn stopped_printer_refuses_start() {
    let e = Env::new();
    e.add_printer();
    let o = e.run_with(
        Some("state=stopped,width=12,reasons=cover-open"),
        &["start"],
    );
    assert_eq!(code(&o), 2);
    assert!(stderr(&o).starts_with("[printer error]: Printer stopped: cover open"));
    assert!(e.state_json().is_null() || e.state_json()["session"].is_null());
}

#[test]
fn tape_set_without_width_refuses_on_stopped_printer() {
    let e = Env::new();
    e.add_printer();
    // A cover-open P750W reports a bogus 24 mm `media-ready`; nothing may be stored.
    let o = e.run_with(
        Some("state=stopped,width=24,reasons=cover-open"),
        &["tape", "set"],
    );
    assert_eq!(code(&o), 2);
    assert!(
        stderr(&o).contains("[tape error]: Cannot read tape width: printer stopped"),
        "{}",
        stderr(&o)
    );
    assert!(e.state_json().is_null() || e.state_json()["tape"].is_null());
}

#[test]
fn status_shows_local_state_when_unreachable() {
    let e = Env::new();
    e.add_printer();
    e.run(&["start"]);
    let o = e.run_with(Some("unreachable"), &["status"]);
    assert_eq!(code(&o), 2);
    assert!(stderr(&o).starts_with("[probe error]"), "{}", stderr(&o));
    assert!(
        stdout(&o).contains("session: active since"),
        "{}",
        stdout(&o)
    );
    let o = e.run_with(Some("state=idle,width=12"), &["status"]);
    assert_eq!(code(&o), 0);
    let out = stdout(&o);
    assert!(
        out.contains("state: idle") && out.contains("loaded width: 12 mm"),
        "{out}"
    );
}

#[test]
fn printer_uri_option_uses_sanitized_state_name() {
    let e = Env::new();
    let uri = e.uri();
    let o = e.run(&["--printer", &uri, "start"]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    let names: Vec<String> = std::fs::read_dir(e.state_dir())
        .unwrap()
        .map(|f| f.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    assert!(
        names
            .iter()
            .any(|n| n.starts_with("printer-file___") && n.ends_with(".json")),
        "{names:?}"
    );
}

#[test]
fn tapes_list_and_user_entries() {
    let e = Env::new();
    let o = e.run(&["tapes", "list", "--search", "tze-621"]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    assert_eq!(
        stdout(&o),
        "TZe-621\t9 mm laminated, black on yellow\t8 m\n"
    );
    let o = e.run(&["tapes", "list"]);
    assert_eq!(stdout(&o).lines().count(), 139);
    let o = e.run(&["tapes", "list", "--search", "TZe-SE4"]);
    assert!(stdout(&o).contains("security"), "{}", stdout(&o));

    std::fs::create_dir_all(e.path("config")).unwrap();
    std::fs::write(
        e.path("config/tapes.toml"),
        "[[tape]]\ncode = \"tze-621\"\nwidth_mm = 9\nmedia = \"laminated\"\n\
         tape_color = \"red\"\ntext_color = \"black\"\n",
    )
    .unwrap();
    let o = e.run(&["tapes", "list", "--search", "TZe-621"]);
    assert_eq!(stdout(&o), "tze-621\t9 mm laminated, black on red\n");
    std::fs::write(e.path("config/tapes.toml"), "[[tape]]\ncode = 1\n").unwrap();
    let o = e.run(&["tapes", "list"]);
    assert_eq!(code(&o), 2);
    assert!(
        stderr(&o).starts_with("[config error]: Invalid `"),
        "{}",
        stderr(&o)
    );
}

#[test]
fn tape_set_from_product() {
    let e = Env::new();
    e.add_printer();
    let p9 = Some("state=idle,width=9");
    let o = e.run_with(p9, &["tape", "set", "--product", "tze-621"]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    assert!(
        stdout(&o).starts_with("confirmed tape: 9 mm laminated, black on yellow"),
        "{}",
        stdout(&o)
    );
    let o = e.run_with(p9, &["tape", "set", "--product", "TZe-999"]);
    assert_eq!(code(&o), 2);
    assert_eq!(
        stderr(&o).trim(),
        "[usage error]: Unknown tape product `TZe-999`: see `stripsmith tapes list`"
    );
    let o = e.run_with(
        Some("state=idle,width=12"),
        &["tape", "set", "--product", "TZe-621"],
    );
    assert_eq!(code(&o), 1);
    assert!(stderr(&o).starts_with("[tape mismatch]: Expected 9 mm tape, loaded 12 mm"));
}

#[test]
fn detected_tape_wins_over_confirmed() {
    let e = Env::new();
    e.add_printer();
    let tpl = sample();
    let white = Some("state=idle,tape=12:laminated:white:black");
    // No `tape set` needed: the status block names the colours.
    assert_eq!(code(&e.run_with(white, &["start"])), 0);
    let o = e.run_with(white, &["print", s(&tpl)]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));

    // A stale confirmation loses against the detected tape, with a warning.
    let p12 = Some("state=idle,width=12");
    let o = e.run_with(p12, &["tape", "set", "--tape-color", "yellow"]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    let o = e.run_with(white, &["print", s(&tpl)]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    assert!(
        stderr(&o).contains(
            "[tape warning]: Detected 12 mm laminated, black on white differs from \
             confirmed 12 mm laminated, black on yellow: using detected tape"
        ),
        "{}",
        stderr(&o)
    );

    // A detected mismatch refuses even with a matching confirmation.
    e.run_with(p12, &["tape", "set", "--from-template", s(&tpl)]);
    let o = e.run_with(
        Some("state=idle,tape=12:laminated:yellow:black"),
        &["print", s(&tpl)],
    );
    assert_eq!(code(&o), 1);
    assert!(
        stderr(&o).contains("Expected white tape, loaded yellow"),
        "{}",
        stderr(&o)
    );
    assert_eq!(jobs(&e.dump_bytes()).len(), 2);
}

#[test]
fn status_shows_detected_tape() {
    let e = Env::new();
    e.add_printer();
    let o = e.run_with(
        Some("state=idle,tape=9:laminated:yellow:black"),
        &["status"],
    );
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    let out = stdout(&o);
    assert!(out.contains("loaded width: 9 mm"), "{out}");
    assert!(
        out.contains("detected tape: 9 mm laminated, black on yellow (") && out.contains("TZe-621"),
        "{out}"
    );
    let o = e.run_with(Some("state=idle,width=12"), &["status"]);
    assert!(stdout(&o).contains("detected tape: unknown (no status block)"));
}

#[test]
fn heat_shrink_auto_prints_full_cut() {
    let e = Env::new();
    e.add_printer();
    let tpl = e.path("tube.json");
    std::fs::write(
        &tpl,
        r#"{"name":"tube",
            "media":{"type":"tape","size":17.7,"printable":{"size":14.95},"length":30,
                     "material":{"type":"heat_shrink"},
                     "system":{"type":"brother_ptouch","half_cut":true}},
            "elements":[{"id":"r","kind":{"type":"frame","stroke":{"width":0.3}},
                         "position":{"x":0,"y":0},"size":{"width":10,"height":5}}]}"#,
    )
    .unwrap();
    let probe = Some("state=idle,tape=17.7:heat_shrink:white:black");
    let o = e.run_with(probe, &["auto", s(&tpl)]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    assert!(
        stderr(&o).contains("Cannot half cut heat-shrink 2:1 tube: full cut only"),
        "{}",
        stderr(&o)
    );
    let dump = e.dump_bytes();
    let jobs = jobs(&dump);
    assert_eq!(jobs.len(), 1, "no finish job");
    for job in jobs {
        // ESC i z: valid KIND|WIDTH|RECOVER, media 11h, width 18 (p. 32).
        let at = job
            .windows(3)
            .position(|w| w == [0x1b, b'i', b'z'])
            .unwrap();
        assert_eq!(&job[at + 3..at + 6], &[0x86, 0x11, 18]);
        // ESC i K: half cut off (bit 2).
        let k = job
            .windows(3)
            .position(|w| w == [0x1b, b'i', b'K'])
            .unwrap();
        assert_eq!(job[k + 3] & 0x04, 0);
    }
}

#[test]
fn printers_add_stores_detected_model() {
    let e = Env::new();
    let uri = e.uri();
    let o = e.run_with(Some("model=76"), &["printers", "add", "p", &uri]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    assert_eq!(
        stdout(&o),
        "added printer `p`: Brother PT-P710BT (detected, status code 76h)\n"
    );
    assert!(stderr(&o).is_empty(), "{}", stderr(&o));
    let list = stdout(&e.run(&["printers", "list"]));
    assert!(list.contains("brother-pt-p710bt"), "{list}");

    // An explicit device stays, with a warning naming both models.
    let o = e.run_with(
        Some("make=Brother PT-P710BT"),
        &["printers", "add", "q", &uri, "--device", "brother-pt-p750w"],
    );
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    assert_eq!(
        stderr(&o).trim(),
        "[printer warning]: Detected Brother PT-P710BT, configured Brother PT-P750W: printing uses detected model"
    );
    assert_eq!(stdout(&o), "added printer `q`: Brother PT-P750W (given)\n");
}

#[test]
fn unsupported_model_links_to_issue() {
    let e = Env::new();
    let uri = e.uri();
    let probe = Some("model=7A,make=Brother PT-D800W");
    let o = e.run_with(probe, &["printers", "add", "p", &uri]);
    assert_eq!(code(&o), 2);
    let err = stderr(&o);
    let mut lines = err.lines();
    assert_eq!(
        lines.next().unwrap(),
        "[printer error]: Unsupported printer model `Brother PT-D800W` (status code 7Ah)"
    );
    let link = lines.next().unwrap();
    let prefix = concat!(
        "Request support for this model: ",
        env!("CARGO_PKG_REPOSITORY"),
        "/issues/new?title=Support%20printer%20model%20Brother%20PT-D800W&body="
    );
    assert!(link.starts_with(prefix), "{link}");
    assert!(link.contains("7Ah"), "{link}");
    assert!(!e.path("config/config.toml").exists());

    // A printer added before shows the error on status and refuses jobs.
    e.add_printer();
    let o = e.run_with(probe, &["status"]);
    assert_eq!(code(&o), 2);
    assert!(
        stdout(&o).contains("model: unsupported\n"),
        "{}",
        stdout(&o)
    );
    assert!(stderr(&o).contains(prefix), "{}", stderr(&o));
    let data = e.data(&["Ada"]);
    let o = e.run_with(probe, &["auto", s(&sample()), "--data", s(&data)]);
    assert_eq!(code(&o), 2);
    assert!(
        stderr(&o).starts_with("[printer error]: Unsupported printer model"),
        "{}",
        stderr(&o)
    );
    assert!(!e.dump().exists());
}

#[test]
fn detected_model_overrides_configured_one() {
    let e = Env::new();
    e.add_printer();
    let o = e.run_with(Some("model=76,width=12"), &["status"]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    assert!(
        stdout(&o)
            .contains("model: Brother PT-P710BT (status code 76h); high resolution unconfirmed\n"),
        "{}",
        stdout(&o)
    );
    let mismatch = "[printer warning]: Detected Brother PT-P710BT, configured Brother PT-P750W: printing uses detected model";
    assert!(stderr(&o).contains(mismatch), "{}", stderr(&o));

    // The PT-P710BT has no half cutter: `auto` prints with full cuts.
    let data = e.data(&["Ada", "Grace"]);
    let o = e.run_with(
        Some("model=76,tape=12:laminated:white:black"),
        &["auto", s(&sample()), "--data", s(&data)],
    );
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    let err = stderr(&o);
    assert!(err.contains(mismatch), "{err}");
    assert!(
        err.contains(
            "[printer warning]: Unsupported half cut on Brother PT-P710BT: full cuts between labels"
        ),
        "{err}"
    );
    assert!(stdout(&o).contains("printed 2 labels on 12 mm tape"));
    // Half cut is bit 2 of `ESC i K`; full cut sets auto cut (`ESC i M` 40h).
    let dump = e.dump_bytes();
    let k: Vec<u8> = dump
        .windows(4)
        .filter(|w| w[..3] == [0x1b, b'i', b'K'])
        .map(|w| w[3])
        .collect();
    assert_eq!(k.len(), 2);
    assert!(k.iter().all(|b| b & 0x04 == 0), "{k:?}");
}

#[test]
fn status_shows_battery_and_extended_error() {
    let e = Env::new();
    e.add_printer();
    // PT-E560BT (7Fh) reports battery and extended error; the fake status
    // block has both bytes 0: battery "Full" level, no extended error.
    let o = e.run_with(Some("model=7F"), &["status"]);
    assert_eq!(code(&o), 0, "{}", stderr(&o));
    assert!(stdout(&o).contains("model: Brother PT-E560BT (status code 7Fh)\n"));
    assert!(stdout(&o).contains("battery: "), "{}", stdout(&o));
    assert!(!stdout(&o).contains("extended error"), "{}", stdout(&o));
}

/// A 360 dpi template prints on a 180 dpi printer with a warning, rendered
/// at the printer's resolution: the job equals that of a 180 dpi template.
#[test]
fn other_resolution_warns_and_prints() {
    let e = Env::new();
    e.add_printer();
    let mut dumps = Vec::new();
    for dpi in ["360", "180"] {
        let tpl = e.path(&format!("t{dpi}.strip"));
        let o = e.run(&["new", s(&tpl), "--dpi", dpi, "--name", "t"]);
        assert_eq!(code(&o), 0, "{}", stderr(&o));
        let o = e.run(&["auto", s(&tpl)]);
        assert_eq!(code(&o), 0, "{}", stderr(&o));
        let warned = stderr(&o).contains(
            "[validation warning]: Template designed for 360 dpi, printer prints at 180 dpi",
        );
        assert_eq!(warned, dpi == "360", "{}", stderr(&o));
        dumps.push(e.dump_bytes());
        std::fs::remove_file(e.dump()).unwrap();
    }
    assert_eq!(dumps[0], dumps[1]);
    let o = e.run(&["new", s(&e.path("bad.strip")), "--dpi", "300"]);
    assert_eq!(code(&o), 2, "{}", stderr(&o));
    assert!(
        stderr(&o).contains("Unsupported --dpi 300, expected 180 or 360"),
        "{}",
        stderr(&o)
    );
}

#[test]
fn warnings_before_a_failure_reach_stderr() {
    let e = Env::new();
    e.add_printer();
    let tpl = sample();
    // The model warning arises before the unconfirmed colours refuse the job.
    let probe = Some("model=76,width=12");
    assert_eq!(code(&e.run_with(probe, &["start"])), 0);
    let o = e.run_with(probe, &["print", s(&tpl)]);
    assert_eq!(code(&o), 1);
    assert_eq!(
        stderr(&o).trim(),
        "[printer warning]: Detected Brother PT-P710BT, configured Brother PT-P750W: printing uses detected model\n\
         [tape mismatch]: Unconfirmed tape colours for 12 mm tape: \
         run `stripsmith tape set` or allow mismatch"
    );
    assert!(e.dump_bytes().is_empty());
}

#[test]
fn missing_required_value_refuses_print_and_auto() {
    let env = Env::new();
    env.add_printer();
    let raw = std::fs::read_to_string(sample().join("template.json")).unwrap();
    let mut t: serde_json::Value = serde_json::from_str(&raw).unwrap();
    t["fields"][0]["when_missing"] = "required".into();
    let template = env.path("required.json");
    std::fs::write(&template, t.to_string()).unwrap();
    let data = env.path("rows.json");
    std::fs::write(&data, r#"[{"name": "Ada"}, {"name": "  "}]"#).unwrap();
    let error = "[render error]: Missing value for required field `name` (row 2)";

    let o = env.run(&["auto", s(&template), "--data", s(&data)]);
    assert_eq!(code(&o), 1, "{}", stderr(&o));
    assert!(stderr(&o).lines().any(|l| l == error), "{}", stderr(&o));
    assert!(!env.dump().exists(), "nothing sent");

    assert_eq!(code(&env.run(&["start"])), 0);
    let before = env.state_json();
    let o = env.run(&["print", s(&template), "--data", s(&data)]);
    assert_eq!(code(&o), 1, "{}", stderr(&o));
    assert!(stderr(&o).lines().any(|l| l == error), "{}", stderr(&o));
    assert!(!env.dump().exists(), "nothing sent");
    assert_eq!(env.state_json(), before);
}

/// Media on paper are refused before the printer is opened.
#[test]
fn paper_media_refuse_on_ptouch_printer() {
    let e = Env::new();
    e.add_printer();
    for (name, keys) in [
        ("page", serde_json::json!({})),
        ("label_sheet", serde_json::json!({"columns": 3, "rows": 8})),
    ] {
        let mut media = serde_json::json!({"type": name, "width": 210, "height": 297});
        media
            .as_object_mut()
            .unwrap()
            .extend(keys.as_object().unwrap().clone());
        let template = serde_json::json!({
            "name": "t", "media": media, "fields": [], "elements": []
        });
        let path = e.path("paper.json");
        std::fs::write(&path, template.to_string()).unwrap();
        let o = e.run(&["auto", s(&path)]);
        assert_ne!(code(&o), 0);
        assert!(
            stderr(&o).contains(&format!(
                "[print error]: Unsupported {name} media on P-touch printer `p750w`: choose a page printer"
            )),
            "{}",
            stderr(&o)
        );
        assert!(e.dump_bytes().is_empty());
    }
}
