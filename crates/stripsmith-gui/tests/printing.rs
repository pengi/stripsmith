//! Printer integration: status pill, tape adaptation, print dialog and
//! session, against a `file://` printer with a fake probe.
//!
//! Configuration and printer state live in `STRIPSMITH_CONFIG_DIR` and
//! `STRIPSMITH_STATE_DIR`; `STRIPSMITH_FAKE_PROBE` fixes the probe answer.
//! Setting environment variables in-process needs `unsafe` in edition
//! 2024, so each test re-runs itself as a child process with them set.

mod common;

use std::path::{Path, PathBuf};
use std::process::Command as Process;
use std::sync::Arc;
use std::time::Instant;

use common::*;
use eframe::egui::accesskit::{Role, Toggled};
use eframe::egui::{self, Key, Modifiers, ThemePreference};
use egui_kittest::Harness;
use egui_kittest::kittest::{NodeT, Queryable};
use egui_phosphor::regular as icon;
use serde_json::json;
use stripsmith_app::{PrinterStore, Row};
use stripsmith_gui::StripsmithApp;
use stripsmith_gui::from_printer::Warnings;
use stripsmith_gui::print_dialog::{ChainPrinting, JobMode, JobResult, REFUSED, run_job};
use stripsmith_gui::printer_panel::{TapeMatch, evaluate};
use stripsmith_gui::products::Outlines;
use stripsmith_gui::status_worker::StatusUpdate;
use stripsmith_gui::theme::palette;
use stripsmith_gui::toasts::Level;
use stripsmith_model::{Cassette, Color, Command, ElementKind, Field, FontRef, TextProps};
use stripsmith_printer::{PrinterState, PrinterUri, ProbeResult, ProbeSource};

const CHILD: &str = "STRIPSMITH_GUI_TEST_CHILD";
const PRINTER: &str = "dump";

/// Re-runs test `name` in a child process with temporary directories and
/// `probe` as fake probe answer. Returns the temporary directory inside
/// the child, `None` in the parent after the child passed.
fn in_child(name: &str, probe: &str) -> Option<PathBuf> {
    if let Some(dir) = std::env::var_os(CHILD) {
        return Some(PathBuf::from(dir));
    }
    let dir = tempfile::TempDir::new().unwrap();
    let out = Process::new(std::env::current_exe().unwrap())
        .args(["--exact", name, "--nocapture", "--test-threads", "1"])
        .env(CHILD, dir.path())
        .env("STRIPSMITH_CONFIG_DIR", dir.path().join("config"))
        .env("STRIPSMITH_STATE_DIR", dir.path().join("state"))
        .env("STRIPSMITH_FAKE_PROBE", probe)
        .output()
        .unwrap();
    assert!(
        out.status.success(),
        "{}{}",
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    None
}

fn dump_path(dir: &Path) -> PathBuf {
    dir.join("dump.bin")
}

/// Configures the `file://` printer and returns the app with a 12 mm
/// template of one text field and `rows` data rows, after the first
/// status arrived.
fn setup(dir: &Path, rows: usize) -> Harness<'static, StripsmithApp> {
    setup_themed(dir, rows, ThemePreference::Light)
}

fn setup_themed(
    dir: &Path,
    rows: usize,
    theme: ThemePreference,
) -> Harness<'static, StripsmithApp> {
    let uri = PrinterUri::File {
        path: dump_path(dir),
    }
    .to_string();
    let detect = stripsmith_app::DeviceChoice::Detect { fallback: None };
    stripsmith_app::add_printer(PRINTER, &uri, &detect, true).unwrap();
    app_with_rows_themed(rows, theme)
}

/// Returns the app with the template and rows of [`setup`] for the
/// printer already configured.
fn app_with_rows(rows: usize) -> Harness<'static, StripsmithApp> {
    app_with_rows_themed(rows, ThemePreference::Light)
}

fn app_with_rows_themed(rows: usize, theme: ThemePreference) -> Harness<'static, StripsmithApp> {
    let mut h = harness_printers(None, theme);
    let editor = &mut h.state_mut().editor;
    assert!(editor.apply(vec![
        Command::AddField {
            field: Field::new("x"),
            index: None,
        },
        add_element(
            ElementKind::Text(TextProps {
                content: "{{ x }}".into(),
                font: FontRef {
                    family: "DejaVu Sans".into(),
                    ..FontRef::default()
                },
                ..TextProps::default()
            }),
            [0.0, 0.0, 20.0, 6.0],
        ),
    ]));
    let data: Vec<Row> = (1..=rows)
        .map(|i| serde_json::from_value(json!({ "x": format!("L{i}") })).unwrap())
        .collect();
    editor.set_rows(data);
    wait_for(&mut h, "first status", |a| a.printers.status.is_some());
    h
}

/// Counts job starts (100 NUL bytes, then `ESC @`).
fn count_jobs(dump: &[u8]) -> usize {
    let mut marker = vec![0u8; 100];
    marker.extend([0x1b, b'@']);
    dump.windows(marker.len()).filter(|w| *w == marker).count()
}

/// Returns the level and text of each toast, the oldest first.
fn toasts(h: &Harness<'_, StripsmithApp>) -> Vec<(Level, String)> {
    h.state()
        .editor
        .toasts
        .iter()
        .map(|t| (t.level, t.text.clone()))
        .collect()
}

fn summary(h: &Harness<'_, StripsmithApp>) -> stripsmith_gui::printer_panel::Summary {
    let app = h.state();
    let catalogue = stripsmith_app::tape_products().unwrap().products;
    evaluate(
        app.printers.status.as_deref(),
        stripsmith_app::PrinterKind::Ptouch,
        app.editor.template(),
        &catalogue,
    )
}

fn open_print_dialog(h: &mut Harness<'_, StripsmithApp>) {
    h.key_press_modifiers(Modifiers::COMMAND, Key::P);
    h.run_steps(4);
    assert!(h.state().print.open, "Ctrl+P opens the print dialog");
}

/// Returns whether the radio button `label` is selected.
fn radio_selected(h: &Harness<'_, StripsmithApp>, label: &str) -> bool {
    h.get_by_role_and_label(Role::RadioButton, label)
        .accesskit_node()
        .toggled()
        == Some(Toggled::True)
}

/// Returns the first `ESC i K` argument of each page of a job: bit 08h
/// set means no chain printing after that page.
fn advanced_modes(job: &[u8]) -> Vec<u8> {
    job.windows(4)
        .filter(|w| w[..3] == [0x1b, b'i', b'K'])
        .map(|w| w[3])
        .collect()
}

/// Returns the offset of the last job start in a dump.
fn last_job_start(dump: &[u8]) -> usize {
    let mut marker = vec![0u8; 100];
    marker.extend([0x1b, b'@']);
    dump.windows(marker.len())
        .rposition(|w| w == marker.as_slice())
        .unwrap()
}

fn print_and_wait(h: &mut Harness<'_, StripsmithApp>) {
    h.get_by_role_and_label(Role::Button, "Print").click();
    h.step();
    wait_for(h, "print job", |a| !a.print.busy());
}

#[test]
fn pill_shows_idle_and_match() {
    let Some(dir) = in_child(
        "pill_shows_idle_and_match",
        "state=idle,tape=12:laminated:white:black",
    ) else {
        return;
    };
    let h = setup(&dir, 1);
    h.get_by_label_contains("Printer: dump  ·  Idle");
    assert_eq!(summary(&h).tape_match().clone(), TapeMatch::Match);
}

#[test]
fn pill_shows_stopped_reason() {
    let Some(dir) = in_child(
        "pill_shows_stopped_reason",
        "state=stopped,reasons=cover-open",
    ) else {
        return;
    };
    let h = setup(&dir, 1);
    h.get_by_label_contains("Stopped: cover open");
}

#[test]
fn pill_shows_offline() {
    let Some(dir) = in_child("pill_shows_offline", "unreachable") else {
        return;
    };
    let h = setup(&dir, 1);
    h.get_by_label_contains("Offline or asleep");
}

#[test]
fn adapt_to_loaded_tape_is_one_undo_step() {
    let Some(dir) = in_child(
        "adapt_to_loaded_tape_is_one_undo_step",
        "state=idle,tape=9:laminated:yellow:black",
    ) else {
        return;
    };
    let mut h = setup(&dir, 1);
    let TapeMatch::Mismatch { switch_to, .. } = summary(&h).tape_match().clone() else {
        panic!("mismatch expected");
    };
    assert!(
        switch_to.starts_with("Switch tape to TZe-231")
            && switch_to.ends_with(" / 12 mm laminated, black on white"),
        "{switch_to}"
    );
    let before = undo_len(&h);
    h.get_by_label_contains("Printer: dump").click();
    h.run();
    h.get_by_label_contains("Switch tape to TZe-231");
    h.get_by_label_contains("Adapt template to loaded tape")
        .click();
    h.run();
    let tape = tape_of(&h).cassette();
    assert_eq!(tape, Cassette::laminated(9.0, Color::Yellow, Color::Black));
    assert_eq!(undo_len(&h), before + 1);
    assert_eq!(summary(&h).tape_match().clone(), TapeMatch::Match);
    h.state_mut().editor.undo();
    assert_eq!(tape_of(&h).size, 12.0);
}

#[test]
fn print_and_cut_sends_one_job() {
    let Some(dir) = in_child(
        "print_and_cut_sends_one_job",
        "state=idle,tape=12:laminated:white:black",
    ) else {
        return;
    };
    let mut h = setup(&dir, 3);
    open_print_dialog(&mut h);
    assert_eq!(h.state().print.chain, ChainPrinting::Disabled);
    h.get_by_label("Chain printing");
    assert!(
        radio_selected(&h, "Disabled"),
        "chain printing off by default"
    );
    assert!(!radio_selected(&h, "Enabled"));
    assert!(radio_selected(&h, "Half cut"));
    h.get_by_label_contains("Half cut keeps the labels on one backing");
    h.get_by_label_contains("Default: disabled.");
    h.get_by_label_contains("Ready: 12 mm laminated");
    for row in ["Width ok", "Type ok", "Colour ok", "Resolution ok"] {
        h.get_by_label_contains(row);
    }
    assert!(h.query_by_label("Print on loaded tape anyway").is_none());
    assert!(!dump_path(&dir).exists(), "nothing sent before Print");
    print_and_wait(&mut h);
    // A printed job closes the dialog; the result shows as a toast.
    assert_eq!(
        h.state().editor.toasts.texts(Level::Ok),
        ["Printed 3 labels on 12 mm tape, then fed and cut (completion unconfirmed)"]
    );
    assert!(!h.state().print.open);
    h.run();
    h.get_by_label_contains("Printed 3 labels");
    // The last page feeds and cuts: no finish job follows.
    assert_eq!(count_jobs(&std::fs::read(dump_path(&dir)).unwrap()), 1);
    let state = PrinterStore::unlocked(PRINTER).load().unwrap();
    assert!(state.session.is_none() && !state.chain_open);
}

#[test]
fn chain_printing_leaves_session_until_finish() {
    let Some(dir) = in_child(
        "chain_printing_leaves_session_until_finish",
        "state=idle,tape=12:laminated:white:black",
    ) else {
        return;
    };
    let mut h = setup(&dir, 3);
    open_print_dialog(&mut h);
    h.get_by_role_and_label(Role::RadioButton, "Enabled")
        .click();
    h.run();
    print_and_wait(&mut h);
    assert_eq!(
        h.state().editor.toasts.texts(Level::Ok),
        [
            "Printed 3 labels on 12 mm tape, last label stays in the printer \
          (completion unconfirmed); session started"
        ]
    );
    assert!(!h.state().print.open);
    assert_eq!(count_jobs(&std::fs::read(dump_path(&dir)).unwrap()), 1);
    let state = PrinterStore::unlocked(PRINTER).load().unwrap();
    assert_eq!(state.session.as_ref().unwrap().labels_printed, 3);
    assert!(state.chain_open);

    wait_for(&mut h, "session in status", |a| a.printers.session_open());
    h.get_by_label_contains("Session open, 3 labels, last label in printer");
    h.get_by_role_and_label(Role::Button, "Finish").click();
    h.step();
    wait_for(&mut h, "finish", |a| {
        a.printers.task.is_none() && !a.printers.session_open()
    });
    assert_eq!(count_jobs(&std::fs::read(dump_path(&dir)).unwrap()), 2);
    let state = PrinterStore::unlocked(PRINTER).load().unwrap();
    assert!(state.session.is_none() && !state.chain_open);
    let ok = h.state().editor.toasts.texts(Level::Ok);
    assert!(
        ok.iter()
            .any(|t| t.starts_with("Session finished: 3 labels in 1 job, last label cut")),
        "{ok:?}"
    );
    // One node: the toast. The popup keeps no result text beside its
    // buttons.
    h.get_by_label_contains("Session finished");
}

#[test]
fn finish_failure_shows_notes_and_error_toasts() {
    // A warning reason of the printer becomes a note before the finish
    // page fails to write.
    let Some(dir) = in_child(
        "finish_failure_shows_notes_and_error_toasts",
        "state=idle,tape=12:laminated:white:black,reasons=toner-low-warning",
    ) else {
        return;
    };
    let mut h = setup(&dir, 1);
    open_print_dialog(&mut h);
    h.get_by_role_and_label(Role::RadioButton, "Enabled")
        .click();
    h.run();
    print_and_wait(&mut h);
    wait_for(&mut h, "session in status", |a| a.printers.session_open());
    // The finish page cannot be written to a directory.
    std::fs::remove_file(dump_path(&dir)).unwrap();
    std::fs::create_dir(dump_path(&dir)).unwrap();
    h.state_mut().editor.toasts.clear();
    h.get_by_role_and_label(Role::Button, "Finish").click();
    h.step();
    wait_for(&mut h, "finish", |a| a.printers.task.is_none());
    let t = toasts(&h);
    assert_eq!(t.len(), 2, "{t:?}");
    assert_eq!(
        t[0],
        (
            Level::Warning,
            "[printer warning]: Printer reports toner low warning".to_owned()
        )
    );
    assert_eq!(t[1].0, Level::Error, "{t:?}");
    assert!(
        PrinterStore::unlocked(PRINTER)
            .load()
            .unwrap()
            .session
            .is_some()
    );
}

#[test]
fn chain_printing_disabled_in_session_ends_it_without_finish_page() {
    let Some(dir) = in_child(
        "chain_printing_disabled_in_session_ends_it_without_finish_page",
        "state=idle,tape=12:laminated:white:black",
    ) else {
        return;
    };
    let mut h = setup(&dir, 3);
    open_print_dialog(&mut h);
    h.get_by_role_and_label(Role::RadioButton, "Enabled")
        .click();
    h.run();
    print_and_wait(&mut h);
    wait_for(&mut h, "session in status", |a| a.printers.session_open());

    // An open session preselects chain printing; disabling it ends the
    // session with this job.
    open_print_dialog(&mut h);
    assert!(radio_selected(&h, "Enabled"));
    h.get_by_role_and_label(Role::RadioButton, "Disabled")
        .click();
    h.run();
    h.get_by_label_contains("The open session ends after this print.");
    h.state_mut().editor.toasts.clear();
    print_and_wait(&mut h);
    assert_eq!(
        h.state().editor.toasts.texts(Level::Ok),
        [
            "Printed 3 labels on 12 mm tape, then fed and cut (completion unconfirmed); \
             session finished, 6 labels in 2 jobs"
        ]
    );
    // Two print jobs, no finish page: the second job's last page ends
    // chain printing, its first pages chain.
    let dump = std::fs::read(dump_path(&dir)).unwrap();
    assert_eq!(count_jobs(&dump), 2);
    let modes = advanced_modes(&dump[last_job_start(&dump)..]);
    assert_eq!(modes.len(), 3, "{modes:x?}");
    assert!(modes[..2].iter().all(|m| m & 0x08 == 0), "{modes:x?}");
    assert_ne!(modes[2] & 0x08, 0, "{modes:x?}");
    let state = PrinterStore::unlocked(PRINTER).load().unwrap();
    assert!(state.session.is_none() && !state.chain_open);
}

#[test]
fn refused_print_shows_mismatch_and_sends_nothing() {
    let Some(dir) = in_child(
        "refused_print_shows_mismatch_and_sends_nothing",
        "state=idle,tape=9:laminated:yellow:black",
    ) else {
        return;
    };
    let mut h = setup(&dir, 3);
    open_print_dialog(&mut h);
    h.get_by_label_contains("Wrong width");
    h.get_by_label_contains("Wrong colour");
    assert!(
        h.query_by_label("Print on loaded tape anyway").is_none(),
        "no override for another print width"
    );
    assert!(
        h.get_by_role_and_label(Role::Button, "Print")
            .accesskit_node()
            .is_disabled(),
        "Print stays disabled on a refusal"
    );

    // The library refuses as well when the check runs on stale status.
    let editor = &h.state().editor;
    let rows = vec![(1, editor.rows().rows()[0].clone())];
    let snapshot = editor.ws().print_snapshot(&editor.doc, rows).unwrap();
    let mode = JobMode::Tape {
        half_cut: true,
        chain: ChainPrinting::Disabled,
    };
    let report = run_job(PRINTER, snapshot, mode, true);
    assert_eq!(report.result, JobResult::Refused);
    assert!(
        report
            .notes
            .iter()
            .any(|n| n.starts_with("[validation error]: Expected tape size 12 mm")),
        "{report:?}"
    );
    assert!(!dump_path(&dir).exists(), "no bytes written");
}

/// The dialog previews a row that lacks a required value and keeps Print
/// disabled; a job started anyway opens no session and sends nothing.
#[test]
fn missing_required_value_disables_print() {
    let Some(dir) = in_child(
        "missing_required_value_disables_print",
        "state=idle,tape=12:laminated:white:black",
    ) else {
        return;
    };
    let mut h = setup(&dir, 2);
    let row = serde_json::from_value(json!({"x": " "})).unwrap();
    h.state_mut().editor.edit_rows(|r| {
        r.append(vec![row]);
        Ok(())
    });
    h.run();
    let warnings = |h: &Harness<'_, StripsmithApp>| h.query_all_by_label(icon::WARNING).count();
    let before = warnings(&h);
    open_print_dialog(&mut h);
    let missing = "[data error]: Missing value `x` (row 3)";
    h.get_by_label_contains(missing);
    h.get_by_label_contains("Ready: 12 mm laminated");
    assert_eq!(warnings(&h), before, "no preview failed");
    assert!(
        h.get_by_role_and_label(Role::Button, "Print")
            .accesskit_node()
            .is_disabled()
    );

    let editor = &h.state().editor;
    let rows: Vec<_> = (1..).zip(editor.rows().rows().to_vec()).collect();
    for chain in [ChainPrinting::Disabled, ChainPrinting::Enabled] {
        let snapshot = editor
            .ws()
            .print_snapshot(&editor.doc, rows.clone())
            .unwrap();
        let mode = JobMode::Tape {
            half_cut: true,
            chain,
        };
        let report = run_job(PRINTER, snapshot, mode, true);
        assert_eq!(report.result, JobResult::Refused);
        assert_eq!(report.notes, [missing]);
    }
    let state = PrinterStore::unlocked(PRINTER).load().unwrap();
    assert!(state.session.is_none());
    assert!(!dump_path(&dir).exists(), "no bytes written");
}

#[test]
fn refused_print_keeps_dialog_open_with_error_toast() {
    let Some(dir) = in_child(
        "refused_print_keeps_dialog_open_with_error_toast",
        "state=idle,tape=9:laminated:white:black",
    ) else {
        return;
    };
    let mut h = setup(&dir, 1);
    // Taken before the dialog opens: the poll that opening starts finishes
    // within the frames of `open_print_dialog`, so a later timestamp leaves
    // only the next interval poll, 10 s on, to end the wait, which races
    // the 10 s limit of `wait_for`.
    let opened = Instant::now();
    open_print_dialog(&mut h);
    wait_for(&mut h, "status after opening", |a| {
        a.printers.status.as_ref().is_some_and(|s| s.at > opened)
    });
    // A stale status that shows the template's 12 mm tape: the dialog's
    // check passes, the library's check of the 9 mm tape refuses.
    let mut report = stripsmith_app::status(Some(PRINTER))
        .unwrap()
        .into_ptouch("status")
        .unwrap();
    let mut probe = ProbeResult::new(PrinterState::Idle, ProbeSource::Ipp);
    probe.loaded_tape = Some(Cassette::laminated(12.0, Color::White, Color::Black));
    probe.loaded_width_mm = Some(12.0);
    report.probe = Ok(Some(probe));
    h.state_mut().printers.status = Some(Arc::new(StatusUpdate {
        printer: PRINTER.to_owned(),
        result: Ok(stripsmith_app::StatusReport::Ptouch(report)),
        at: Instant::now(),
    }));
    h.run_steps(2);
    h.get_by_label_contains("Ready: 12 mm laminated");
    print_and_wait(&mut h);
    assert!(h.state().print.open, "the dialog stays open");
    let t = toasts(&h);
    assert_eq!(t.len(), 2, "{t:?}");
    assert_eq!(t[0].0, Level::Warning, "{t:?}");
    assert!(
        t[0].1
            .contains("[validation error]: Expected tape size 12 mm"),
        "{t:?}"
    );
    assert_eq!(t[1], (Level::Error, REFUSED.to_owned()));
    assert!(h.query_by_label("Result").is_none());
    assert!(!dump_path(&dir).exists(), "no bytes written");
}

#[test]
fn failed_print_keeps_dialog_open_with_one_error_toast() {
    let Some(dir) = in_child(
        "failed_print_keeps_dialog_open_with_one_error_toast",
        "state=idle,tape=12:laminated:white:black",
    ) else {
        return;
    };
    let mut h = setup(&dir, 1);
    // The job cannot be written to a directory.
    std::fs::create_dir(dump_path(&dir)).unwrap();
    open_print_dialog(&mut h);
    print_and_wait(&mut h);
    assert!(h.state().print.open, "the dialog stays open");
    let t = toasts(&h);
    assert_eq!(t.len(), 1, "{t:?}");
    assert_eq!(t[0].0, Level::Error, "{t:?}");
    assert!(t[0].1.starts_with("[io error]: Cannot open "), "{t:?}");
    h.run();
    h.get_by_label(&t[0].1);
}

#[test]
fn colour_mismatch_prints_after_override() {
    let Some(dir) = in_child(
        "colour_mismatch_prints_after_override",
        "state=idle,tape=12:laminated:yellow:black",
    ) else {
        return;
    };
    let mut h = setup(&dir, 2);
    open_print_dialog(&mut h);
    h.get_by_label_contains("Width ok");
    h.get_by_label_contains("Type ok");
    h.get_by_label_contains("Wrong colour");
    let print_disabled = |h: &Harness<'_, StripsmithApp>| {
        h.get_by_role_and_label(Role::Button, "Print")
            .accesskit_node()
            .is_disabled()
    };
    assert!(print_disabled(&h), "refused without override");
    h.get_by_label("Print on loaded tape anyway").click();
    h.run();
    assert!(h.state().print.allow_mismatch);
    assert!(!print_disabled(&h), "the override enables Print");
    print_and_wait(&mut h);
    assert!(!h.state().print.open);
    // The notes show as one warning toast after the result.
    let t = toasts(&h);
    assert_eq!(t.len(), 2, "{t:?}");
    assert_eq!(t[0].0, Level::Ok, "{t:?}");
    assert_eq!(t[1].0, Level::Warning, "{t:?}");
    assert!(
        t[1].1
            .lines()
            .any(|n| n.starts_with("[validation warning]: Expected white tape, loaded yellow")),
        "{t:?}"
    );
    assert_eq!(count_jobs(&std::fs::read(dump_path(&dir)).unwrap()), 1);

    // Reopening clears the override.
    open_print_dialog(&mut h);
    assert!(!h.state().print.allow_mismatch);
    assert!(print_disabled(&h));
}

#[test]
fn confirm_tape_dialog_sets_loaded_tape() {
    let Some(dir) = in_child(
        "confirm_tape_dialog_sets_loaded_tape",
        "state=idle,width=12",
    ) else {
        return;
    };
    let mut h = setup(&dir, 1);
    assert!(matches!(
        summary(&h).tape_match().clone(),
        TapeMatch::Unconfirmed(_)
    ));
    h.get_by_label_contains("Printer: dump").click();
    h.run();
    h.get_by_label_contains("Confirm loaded tape").click();
    h.run();
    assert!(h.state().printers.confirm.is_some());
    // The printer reports 12 mm: the width is locked, and types without
    // 12 mm products cannot be picked. The inspector shows a selector
    // too; the dialog's comes last.
    fn dropdown<'a>(h: &'a Harness<'_, StripsmithApp>, label: &'a str) -> egui_kittest::Node<'a> {
        h.get_all_by_role_and_label(Role::ComboBox, label)
            .last()
            .unwrap()
    }
    assert!(dropdown(&h, "Tape width").accesskit_node().is_disabled());
    assert!(!dropdown(&h, "Tape type").accesskit_node().is_disabled());
    dropdown(&h, "Tape type").click();
    h.run();
    let row_disabled = |h: &Harness<'_, StripsmithApp>, label: &str| {
        h.get_by_label(label).accesskit_node().is_disabled()
    };
    assert!(row_disabled(&h, "Heat-shrink 2:1"));
    assert!(!row_disabled(&h, "Flexible ID"));
    h.get_by_label("Flexible ID").click();
    h.run();
    let d = h.state().printers.confirm.as_ref().unwrap();
    assert_eq!(d.spec.size, 12.0);
    assert_eq!(d.product.as_deref(), Some("TZe-FX231"));
    // Back to the template's laminated tape.
    dropdown(&h, "Tape type").click();
    h.run();
    h.get_by_label("Laminated").click();
    h.run();
    let d = h.state().printers.confirm.as_ref().unwrap();
    assert_eq!(d.product.as_deref(), Some("TZe-231"));
    h.get_by_role_and_label(Role::Button, "Confirm").click();
    h.step();
    wait_for(&mut h, "confirmation", |a| {
        a.printers.confirm.is_none() && a.printers.task.is_none()
    });
    wait_for(&mut h, "status after confirmation", |a| {
        a.printers.state_file().is_some_and(|s| s.tape.is_some())
    });
    assert_eq!(summary(&h).tape_match().clone(), TapeMatch::Match);
    let tape = PrinterStore::unlocked(PRINTER)
        .load()
        .unwrap()
        .tape
        .unwrap();
    assert_eq!((tape.width_mm, tape.tape_color), (12.0, Color::White));
}

#[test]
fn confirm_tape_failure_keeps_error_in_dialog_and_notes_as_toast() {
    let Some(dir) = in_child(
        "confirm_tape_failure_keeps_error_in_dialog_and_notes_as_toast",
        "state=idle,width=12,reasons=toner-low-warning",
    ) else {
        return;
    };
    let mut h = setup(&dir, 1);
    h.get_by_label_contains("Printer: dump").click();
    h.run();
    h.get_by_label_contains("Confirm loaded tape").click();
    h.run();
    // The dialog locks the width; another one fails in the library.
    h.state_mut().printers.confirm.as_mut().unwrap().spec.size = 9.0;
    h.get_by_role_and_label(Role::Button, "Confirm").click();
    h.step();
    wait_for(&mut h, "confirmation", |a| {
        a.printers
            .confirm
            .as_ref()
            .is_some_and(|d| d.error.is_some())
    });
    let error = "[tape mismatch]: Expected 9 mm tape, loaded 12 mm";
    let d = h.state().printers.confirm.as_ref().unwrap();
    assert_eq!(d.error.as_deref(), Some(error));
    assert_eq!(
        toasts(&h),
        [(
            Level::Warning,
            "[printer warning]: Printer reports toner low warning".to_owned()
        )]
    );
    h.get_by_label(error);
}

#[test]
fn detected_model_disables_half_cut() {
    let Some(dir) = in_child(
        "detected_model_disables_half_cut",
        "state=idle,model=76,tape=12:laminated:white:black",
    ) else {
        return;
    };
    let mut h = setup(&dir, 2);
    let s = summary(&h);
    assert_eq!(
        s.model.as_deref(),
        Some("Brother PT-P710BT (status code 76h)")
    );
    // Added while the printer reported its model: no mismatch.
    assert!(s.warnings.is_empty(), "{:?}", s.warnings);
    assert_eq!(
        h.state().printers.profile().unwrap().id,
        "brother-pt-p710bt"
    );
    open_print_dialog(&mut h);
    assert!(radio_selected(&h, "Full cut"), "half cut forced off");
    assert!(
        h.get_by_role_and_label(Role::RadioButton, "Half cut")
            .accesskit_node()
            .is_disabled()
    );
    print_and_wait(&mut h);
    assert_eq!(h.state().editor.toasts.texts(Level::Ok).len(), 1);
    let dump = std::fs::read(dump_path(&dir)).unwrap();
    assert!(advanced_modes(&dump).iter().all(|b| b & 0x04 == 0));
}

#[test]
fn unsupported_model_blocks_printing_with_link() {
    let Some(dir) = in_child(
        "unsupported_model_blocks_printing_with_link",
        "state=idle,model=7A,make=Brother PT-D800W",
    ) else {
        return;
    };
    let uri = PrinterUri::File {
        path: dump_path(&dir),
    }
    .to_string();
    let detect = stripsmith_app::DeviceChoice::Detect { fallback: None };
    let err = stripsmith_app::add_printer(PRINTER, &uri, &detect, true).unwrap_err();
    assert!(err.issue_url().is_some());
    // Configured before the printer reported its model.
    let mut config = stripsmith_app::Config::default();
    config.printers.insert(
        PRINTER.to_owned(),
        stripsmith_app::PrinterEntry::Ptouch { uri, device: None },
    );
    config.default_printer = Some(PRINTER.to_owned());
    config.save().unwrap();
    let mut h = app_with_rows(1);
    let s = summary(&h);
    assert_eq!(s.state, "Unsupported model");
    assert!(s.issue_url.is_some());
    open_print_dialog(&mut h);
    h.get_by_label_contains("Unsupported printer model `Brother PT-D800W`");
    h.get_by_label_contains("Request support for this model");
    assert!(
        h.get_by_role_and_label(Role::Button, "Print")
            .accesskit_node()
            .is_disabled()
    );
}

#[test]
fn unsupported_model_finish_shows_link() {
    let Some(dir) = in_child(
        "unsupported_model_finish_shows_link",
        "state=idle,model=7A,make=Brother PT-D800W",
    ) else {
        return;
    };
    let uri = PrinterUri::File {
        path: dump_path(&dir),
    }
    .to_string();
    let mut config = stripsmith_app::Config::default();
    config.printers.insert(
        PRINTER.to_owned(),
        stripsmith_app::PrinterEntry::Ptouch { uri, device: None },
    );
    config.default_printer = Some(PRINTER.to_owned());
    config.save().unwrap();
    // A chained label from before the printer reported its model.
    let state = stripsmith_app::PrinterStateFile {
        chain_open: true,
        chain_tape_width_mm: Some(12.0),
        session: Some(stripsmith_app::Session {
            started_at: "2026-01-01T00:00:00Z".to_owned(),
            labels_printed: 1,
            jobs: 1,
        }),
        ..Default::default()
    };
    PrinterStore::unlocked(PRINTER).save(&state).unwrap();
    let mut h = app_with_rows(1);
    wait_for(&mut h, "session in status", |a| a.printers.session_open());
    h.state_mut().editor.toasts.clear();
    h.get_by_role_and_label(Role::Button, "Finish").click();
    h.step();
    wait_for(&mut h, "finish", |a| a.printers.task.is_none());
    h.run();
    let errors: Vec<_> = h
        .state()
        .editor
        .toasts
        .iter()
        .filter(|t| t.level == Level::Error)
        .collect();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(
        errors[0].text.contains("Unsupported printer model"),
        "{errors:?}"
    );
    assert!(errors[0].link.is_some(), "{errors:?}");
    h.get_by_label_contains("Request support for this model");
}

/// Returns the "Tape from printer" button of the inspector.
fn from_printer_button<'a>(h: &'a Harness<'_, StripsmithApp>) -> egui_kittest::Node<'a> {
    h.get_by_role_and_label(Role::Button, "Tape from printer")
}

/// Returns the accessible description (the hover text) of the button.
fn from_printer_hover(h: &Harness<'_, StripsmithApp>) -> String {
    from_printer_button(h)
        .accesskit_node()
        .description()
        .unwrap_or_default()
}

/// Clicks "Tape from printer" and waits for the request to finish. The
/// fake probe answers at once, often within the frame of the click.
fn tape_from_printer(h: &mut Harness<'_, StripsmithApp>) {
    from_printer_button(h).click();
    h.step();
    wait_for(h, "printer answer", |a| a.printers.tape_request.is_none());
}

/// Returns the template's tape and resolution.
fn tape_and_dpi(h: &Harness<'_, StripsmithApp>) -> (Cassette, u32) {
    let tape = tape_of(h);
    (tape.cassette(), tape.common.resolution)
}

#[test]
fn tape_from_printer_disabled_without_printer() {
    let Some(_dir) = in_child("tape_from_printer_disabled_without_printer", "state=idle") else {
        return;
    };
    let mut h = harness_printers(None, ThemePreference::Light);
    h.run();
    assert!(from_printer_button(&h).accesskit_node().is_disabled());
    assert_eq!(from_printer_hover(&h), "No printer selected");
    assert!(h.query_by_label("Tape warning").is_none());
    assert_eq!(warnings(&h), Warnings::default());
}

/// Returns the inspector's warnings in the light palette.
fn warnings(h: &Harness<'_, StripsmithApp>) -> Warnings {
    h.state()
        .editor
        .inspector
        .printer
        .warnings(&palette(egui::Theme::Light))
}

/// Returns the hover text of the warning icon `label`.
fn warning_hover(h: &Harness<'_, StripsmithApp>, label: &str) -> String {
    h.get_by_label(label)
        .accesskit_node()
        .description()
        .unwrap_or_default()
}

#[test]
fn colour_warning_follows_enforcement() {
    let Some(dir) = in_child(
        "colour_warning_follows_enforcement",
        "state=idle,tape=12:laminated:yellow:black",
    ) else {
        return;
    };
    let mut h = setup(&dir, 1);
    let p = palette(egui::Theme::Light);
    let w = warnings(&h);
    let tape = w.tape.expect("tape warning");
    assert_eq!((tape.glyph, tape.color), (icon::WARNING, p.warn));
    assert_eq!(
        w.outlines,
        Outlines {
            colour: Some(p.warn),
            ..Outlines::default()
        }
    );
    assert_eq!(w.resolution, None);
    let hover = warning_hover(&h, "Tape warning");
    assert!(
        hover.starts_with("dump has 12 mm laminated, black on yellow\nWidth ok: "),
        "{hover}"
    );
    assert!(hover.contains("\nWrong colour: "), "{hover}");
    assert!(h.query_by_label("Resolution warning").is_none());

    // A check switched off never warns.
    h.get_by_role_and_label(Role::CheckBox, "Tape colour")
        .scroll_to_me();
    h.run();
    h.get_by_role_and_label(Role::CheckBox, "Tape colour")
        .click();
    h.run();
    assert!(h.query_by_label("Tape warning").is_none());
    assert_eq!(warnings(&h), Warnings::default());
}

#[test]
fn width_warning_is_red() {
    let Some(dir) = in_child(
        "width_warning_is_red",
        "state=idle,tape=9:laminated:white:black",
    ) else {
        return;
    };
    let h = setup(&dir, 1);
    let p = palette(egui::Theme::Light);
    let w = warnings(&h);
    let tape = w.tape.expect("tape warning");
    assert_eq!((tape.glyph, tape.color), (icon::X_CIRCLE, p.error_text));
    assert_eq!(
        w.outlines,
        Outlines {
            width: Some(p.error_text),
            ..Outlines::default()
        }
    );
    assert!(warning_hover(&h, "Tape warning").contains("\nWrong width: "));
}

#[test]
fn resolution_warning_until_tape_from_printer() {
    // A PT-P900W prints at 360 dpi; the template is for 180 dpi.
    let Some(dir) = in_child(
        "resolution_warning_until_tape_from_printer",
        "state=idle,model=6F,tape=12:laminated:white:black",
    ) else {
        return;
    };
    let mut h = setup(&dir, 1);
    // New documents take the default printer's resolution.
    assert!(h.state_mut().editor.apply(vec![set_resolution(180)]));
    h.run();
    let p = palette(egui::Theme::Light);
    let w = warnings(&h);
    assert_eq!(w.tape, None);
    assert_eq!(w.outlines, Outlines::default());
    assert_eq!(w.resolution_outline, Some(p.warn));
    assert_eq!(
        warning_hover(&h, "Resolution warning"),
        "dump has 12 mm laminated, black on white\n\
         Other resolution: Template designed for 180 dpi, printer prints at 360 dpi"
    );
    assert!(h.query_by_label("Tape warning").is_none());

    tape_from_printer(&mut h);
    assert_eq!(h.state().editor.template().media.resolution(), 360);
    h.run();
    assert!(h.query_by_label("Resolution warning").is_none());
    assert_eq!(warnings(&h), Warnings::default());
}

#[test]
fn snapshot_tape_warnings_light() {
    // Another colour and another resolution: amber icons and outlines.
    let Some(dir) = in_child(
        "snapshot_tape_warnings_light",
        "state=idle,model=6F,tape=12:laminated:yellow:black",
    ) else {
        return;
    };
    let mut h = setup(&dir, 1);
    assert!(h.state_mut().editor.apply(vec![set_resolution(180)]));
    h.run();
    let w = warnings(&h);
    assert!(w.tape.is_some() && w.resolution.is_some());
    h.get_by_label("Tape warning").hover();
    h.run();
    snapshot(&mut h, "tape_warnings_light");
}

/// Snapshots the print dialog's tape check row: width and type ok, colour
/// differs, resolution not matching the template.
fn snapshot_tape_check_icons(name: &str, theme: ThemePreference) {
    let Some(dir) = in_child(name, "state=idle,model=6F,tape=12:laminated:yellow:black") else {
        return;
    };
    let mut h = setup_themed(&dir, 1, theme);
    assert!(h.state_mut().editor.apply(vec![set_resolution(180)]));
    open_print_dialog(&mut h);
    for label in ["Width ok", "Type ok", "Wrong colour", "Other resolution"] {
        h.get_by_label(label);
    }
    snapshot(&mut h, name);
}

#[test]
fn snapshot_tape_check_icons_light() {
    snapshot_tape_check_icons("snapshot_tape_check_icons_light", ThemePreference::Light);
}

#[test]
fn snapshot_tape_check_icons_dark() {
    snapshot_tape_check_icons("snapshot_tape_check_icons_dark", ThemePreference::Dark);
}

#[test]
fn tape_from_printer_sets_tape_and_dpi_in_one_step() {
    // A PT-P900W (360 dpi) with 24 mm yellow tape.
    let Some(dir) = in_child(
        "tape_from_printer_sets_tape_and_dpi_in_one_step",
        "state=idle,model=6F,tape=24:laminated:yellow:black",
    ) else {
        return;
    };
    let mut h = setup(&dir, 1);
    assert!(h.state_mut().editor.apply(vec![set_resolution(180)]));
    h.run();
    let before = tape_and_dpi(&h);
    assert_eq!(before.0.size, 12.0);
    assert_eq!(
        from_printer_hover(&h),
        "Use the tape loaded in dump\nAsks the printer, sets tape and 360 dpi"
    );
    let undo = undo_len(&h);

    // A status polled before the request does not answer it. The worker
    // polls again only on refresh or after 10 s.
    let since = Instant::now();
    h.state_mut().printers.tape_request = Some(since);
    // The spinner repaints forever: step instead of run.
    h.run_steps(4);
    assert!(h.state().printers.status.as_ref().unwrap().at < since);
    assert_eq!(h.state().printers.tape_request, Some(since));
    assert_eq!(tape_and_dpi(&h), before);
    // A click while waiting cancels; a newer status then changes nothing.
    from_printer_button(&h).click();
    h.run_steps(2);
    assert!(h.state().printers.tape_request.is_none(), "cancelled");
    h.state().printers.refresh();
    wait_for(&mut h, "status after the cancel", |a| {
        a.printers.status.as_ref().is_some_and(|s| s.at > since)
    });
    assert_eq!(tape_and_dpi(&h), before);
    assert_eq!(undo_len(&h), undo);

    tape_from_printer(&mut h);
    let (tape, dpi) = tape_and_dpi(&h);
    assert_eq!(
        (tape, dpi),
        (Cassette::laminated(24.0, Color::Yellow, Color::Black), 360)
    );
    assert_eq!(undo_len(&h), undo + 1);
    // The change shows in the template; no message repeats it.
    assert!(h.state().editor.toasts.is_empty(), "{:?}", toasts(&h));
    assert!(h.query_by_label_contains("Set to").is_none());
}

#[test]
fn tape_from_printer_already_matching_shows_info_toast() {
    let Some(dir) = in_child(
        "tape_from_printer_already_matching_shows_info_toast",
        "state=idle,tape=12:laminated:white:black",
    ) else {
        return;
    };
    let mut h = setup(&dir, 1);
    let (before, undo) = (tape_and_dpi(&h), undo_len(&h));
    tape_from_printer(&mut h);
    h.run_steps(2);
    assert_eq!((tape_and_dpi(&h), undo_len(&h)), (before, undo));
    assert_eq!(
        toasts(&h),
        [(Level::Info, "Already matches the tape in dump".to_owned())]
    );
    // The toast alone carries the text: no line under the product row.
    assert_eq!(
        h.get_all_by_label_contains("Already matches the tape in dump")
            .count(),
        1
    );
}

#[test]
fn tape_from_printer_shows_error_and_changes_nothing() {
    let Some(dir) = in_child(
        "tape_from_printer_shows_error_and_changes_nothing",
        "unreachable",
    ) else {
        return;
    };
    let mut h = setup(&dir, 1);
    let (before, undo) = (tape_and_dpi(&h), undo_len(&h));
    tape_from_printer(&mut h);
    h.run_steps(2);
    let errors = h.state().editor.toasts.errors();
    assert_eq!(errors.len(), 1, "{errors:?}");
    assert!(
        errors[0].starts_with("[printer error]: Cannot reach `dump`: "),
        "{errors:?}"
    );
    h.get_by_label_contains("[printer error]: Cannot reach `dump`");
    assert_eq!(tape_and_dpi(&h), before);
    assert_eq!(undo_len(&h), undo);
}

#[test]
fn tape_from_printer_confirms_width_only_tape() {
    let Some(dir) = in_child(
        "tape_from_printer_confirms_width_only_tape",
        "state=idle,width=9",
    ) else {
        return;
    };
    let mut h = setup(&dir, 1);
    let undo = undo_len(&h);
    tape_from_printer(&mut h);
    let d = h.state().printers.confirm.as_ref().expect("confirm dialog");
    assert!(d.adapt_template);
    assert_eq!(d.detected_width, Some(9.0));
    // The dialog says what to do; no toast or line repeats it.
    assert!(h.state().editor.toasts.is_empty(), "{:?}", toasts(&h));
    assert!(h.query_by_label_contains("confirm the tape").is_none());
    // The dialog is the source of the tape: no button of its own.
    assert_eq!(
        h.get_all_by_role_and_label(Role::Button, "Tape from printer")
            .count(),
        1
    );
    h.get_by_role_and_label(Role::Button, "Confirm").click();
    h.step();
    wait_for(&mut h, "confirmation", |a| {
        a.printers.confirm.is_none() && a.printers.task.is_none()
    });
    assert_eq!(
        tape_and_dpi(&h),
        (Cassette::laminated(9.0, Color::White, Color::Black), 180)
    );
    assert_eq!(undo_len(&h), undo + 1);
    assert!(h.query_by_label_contains("Set to").is_none());
    let confirmed = PrinterStore::unlocked(PRINTER)
        .load()
        .unwrap()
        .tape
        .unwrap();
    assert_eq!(confirmed.width_mm, 9.0);
}
