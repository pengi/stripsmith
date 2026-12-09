//! The eframe application: panel layout, shortcuts, window title and close
//! handling.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use eframe::egui::{
    self, Frame, Key, KeyboardShortcut, Margin, Modifiers, Panel, RichText, ThemePreference,
    ViewportCommand,
};
use egui_phosphor::regular as icon;
use stripsmith_app::{Workspace, WorkspaceOptions, describe_spec};
use stripsmith_model::{DeviceProfile, TapeSpec, adapt_to_printer};
use stripsmith_printer::error::Mm;

use crate::files::{self, Action, FileState, UNTITLED};
use crate::from_printer::{self, Answer, LineLevel, PrinterView, TapeLine};
use crate::mcp_host::McpHost;
use crate::prefs::{self, McpPrefs, Prefs};
use crate::print_dialog::PrintDialog;
use crate::printer_dialogs::ConfirmTapeDialog;
use crate::printer_panel::{PanelAction, PrinterPanel};
use crate::settings::SettingsState;
use crate::state::{DEFAULT_TAPE_WIDTH_MM, Editor, View};
use crate::{
    canvas, data_panel, fields, inspector, print_dialog, printer_dialogs, products, settings,
    theme, toolbar,
};

/// Start-up options.
#[derive(Debug, Clone, Default)]
pub struct AppOptions {
    /// Template to open instead of an empty document.
    pub path: Option<PathBuf>,
    pub workspace: WorkspaceOptions,
    /// Overrides the theme of `prefs`.
    pub theme: Option<ThemePreference>,
    /// Preferences of the last session.
    pub prefs: Prefs,
    /// Enables printer integration: reads the printer configuration and
    /// polls the selected printer in the background. Off by default so
    /// tests never touch the user's configuration or printers.
    pub printers: bool,
}

/// The label editor application.
pub struct StripsmithApp {
    pub editor: Editor,
    pub files: FileState,
    pub theme: ThemePreference,
    title: String,
    /// Document path seen last frame; a change feeds the recent list.
    last_path: Option<PathBuf>,
    /// Configured printers, selection, status and session.
    pub printers: PrinterPanel,
    pub print: PrintDialog,
    /// MCP endpoint and its settings.
    pub mcp: McpHost,
    pub mcp_prefs: McpPrefs,
    pub settings: SettingsState,
}

impl StripsmithApp {
    /// Builds the app, installs the theme and opens `options.path`.
    pub fn new(ctx: &egui::Context, options: AppOptions) -> Self {
        let theme = options.theme.unwrap_or(options.prefs.theme.into());
        theme::install(ctx, theme);
        let mut errors = Vec::new();
        let mut workspace = match Workspace::new(options.workspace.clone()) {
            Ok(w) => w,
            Err(e) => {
                errors.push(e.to_string());
                Workspace::new(WorkspaceOptions {
                    font_dirs: Vec::new(),
                    ..options.workspace
                })
                .expect("workspace without font directories reads no files")
            }
        };
        let printers = PrinterPanel::new(options.printers, options.prefs.printer.clone());
        // The panel's configuration is empty with printer integration off,
        // so tests never read the user's default printer.
        let printer_dpi = printers.config.default_printer_dpi();
        let doc = workspace.new_document(
            DEFAULT_TAPE_WIDTH_MM,
            printer_dpi.unwrap_or(stripsmith_model::DEFAULT_DPI),
            UNTITLED,
        );
        let mut editor = Editor::new(Arc::new(Mutex::new(workspace)), doc);
        editor.errors = errors;
        editor.zoom_mode = options.prefs.zoom;
        editor.view = View::for_mode(editor.zoom_mode);
        if let Some(path) = &options.path {
            files::open_path(&mut editor, path);
        }
        Self {
            editor,
            files: FileState {
                recent: options.prefs.recent,
                printer_dpi,
                ..FileState::default()
            },
            theme,
            title: String::new(),
            last_path: None,
            printers,
            print: PrintDialog::default(),
            mcp: McpHost::default(),
            mcp_prefs: options.prefs.mcp,
            settings: SettingsState::default(),
        }
    }

    /// Opens the print dialog.
    pub fn open_print_dialog(&mut self) {
        self.editor.commit_pending();
        self.print
            .show_dialog(self.printers.session_open(), self.editor.data.rows.len());
        self.printers.refresh();
    }

    /// Returns whether a modal dialog has the keyboard.
    fn modal_open(&self) -> bool {
        self.files.modal_open()
            || self.editor.inspector.rename.is_some()
            || self.print.open
            || self.settings.open
            || self.printers.add.is_some()
            || self.printers.confirm.is_some()
    }

    fn perform(&mut self, action: PanelAction) {
        match action {
            PanelAction::AdaptTemplate(tape) => {
                let profile = self.printers.profile();
                self.use_printer_tape(&tape, profile.as_ref());
            }
            PanelAction::OpenPrintDialog => self.open_print_dialog(),
        }
    }

    /// Makes the selected printer's loaded `tape` the target tape and the
    /// resolution of its `profile` the template's, as one undo step, and
    /// reports the result under the product row. Without a profile only
    /// the tape changes.
    fn use_printer_tape(&mut self, tape: &TapeSpec, profile: Option<&DeviceProfile>) {
        let name = self.printers.selected.clone().unwrap_or_default();
        let scale = self.editor.inspector.scale_on_width_change;
        let t = self.editor.template();
        let Some(profile) = profile else {
            let cmd = products::spec_command(t, tape.clone(), scale);
            self.editor.apply(vec![cmd]);
            return;
        };
        let text = match adapt_to_printer(t, tape, profile, scale) {
            None => format!("Already matches the tape in {name}"),
            Some(cmd) => {
                // A failure lands in the error banner.
                if !self.editor.apply(vec![cmd]) {
                    return;
                }
                let what = self
                    .editor
                    .products
                    .first_match(tape)
                    .unwrap_or_else(|| describe_spec(tape));
                format!("Set to {what}, {} dpi (from {name})", profile.dpi())
            }
        };
        self.editor.inspector.tape_line = Some(TapeLine::new(
            LineLevel::Ok,
            text,
            None,
            self.editor.template(),
        ));
    }

    /// Starts or cancels the "Tape from printer" request the inspector
    /// recorded, and answers a waiting one from the first status of the
    /// selected printer polled after the click.
    fn tape_from_printer(&mut self) {
        if std::mem::take(&mut self.editor.inspector.tape_from_printer)
            && self.printers.tape_request.take().is_none()
        {
            self.printers.tape_request = Some(Instant::now());
            self.editor.inspector.tape_line = None;
            self.printers.refresh();
        }
        let (Some(since), Some(name), Some(update)) = (
            self.printers.tape_request,
            self.printers.selected.clone(),
            self.printers.status.clone(),
        ) else {
            return;
        };
        if !from_printer::answers(&update, &name, since) {
            return;
        }
        self.printers.tape_request = None;
        let line = |level, text, hover, t| Some(TapeLine::new(level, text, hover, t));
        match from_printer::answer(&update) {
            Answer::Apply { tape, profile } => self.use_printer_tape(&tape, Some(&profile)),
            Answer::Confirm(width) => {
                let t = self.editor.template();
                let mut dialog = ConfirmTapeDialog::new(name.clone(), width, &t.tape);
                dialog.adapt_template = true;
                self.printers.confirm = Some(dialog);
                let text = match width {
                    Some(w) => format!(
                        "{name} reports {} mm, colours unknown: confirm the tape",
                        Mm(w)
                    ),
                    None => format!("{name} reports no tape: confirm the tape"),
                };
                self.editor.inspector.tape_line = line(LineLevel::Warn, text, None, t);
            }
            Answer::Failed { text, hover } => {
                let t = self.editor.template();
                self.editor.inspector.tape_line = line(LineLevel::Error, text, hover, t);
            }
        }
    }

    /// Returns the preferences to keep for the next session.
    pub fn prefs(&self) -> Prefs {
        Prefs {
            theme: self.theme.into(),
            zoom: self.editor.view.mode(),
            recent: self.files.recent.clone(),
            printer: self.printers.selected.clone(),
            mcp: self.mcp_prefs.clone(),
        }
    }

    /// Adds the document's file to the recent list when it changed (open,
    /// save as).
    fn track_recent(&mut self) {
        let path = self.editor.info().path;
        if path != self.last_path {
            if let Some(p) = &path {
                prefs::push_recent(&mut self.files.recent, p);
            }
            self.last_path = path;
        }
    }

    fn shortcuts(&mut self, ctx: &egui::Context) {
        if self.modal_open() {
            return;
        }
        let sc = |m: Modifiers, k: Key| KeyboardShortcut::new(m, k);
        let cmd_shift = Modifiers::COMMAND | Modifiers::SHIFT;
        // Shift variants first: plain shortcuts also match with Shift held.
        let (save_as, save, open, new, print) = ctx.input_mut(|i| {
            (
                i.consume_shortcut(&sc(cmd_shift, Key::S)),
                i.consume_shortcut(&sc(Modifiers::COMMAND, Key::S)),
                i.consume_shortcut(&sc(Modifiers::COMMAND, Key::O)),
                i.consume_shortcut(&sc(Modifiers::COMMAND, Key::N)),
                i.consume_shortcut(&sc(Modifiers::COMMAND, Key::P)),
            )
        });
        if print && self.printers.enabled {
            self.open_print_dialog();
        }
        if save_as {
            files::save_as(&mut self.editor);
        } else if save {
            files::save(&mut self.editor);
        }
        if open {
            files::request(ctx, &mut self.editor, &mut self.files, Action::Open);
        }
        if new {
            files::request(ctx, &mut self.editor, &mut self.files, Action::New);
        }
        // Text fields keep their own undo.
        if ctx.egui_wants_keyboard_input() || self.editor.canvas.is_dragging() {
            return;
        }
        let (redo, undo) = ctx.input_mut(|i| {
            let redo = i.consume_shortcut(&sc(cmd_shift, Key::Z))
                || i.consume_shortcut(&sc(Modifiers::COMMAND, Key::Y));
            (redo, i.consume_shortcut(&sc(Modifiers::COMMAND, Key::Z)))
        });
        if redo {
            self.editor.redo();
        } else if undo {
            self.editor.undo();
        }
    }

    fn handle_close(&mut self, ctx: &egui::Context) {
        if self.files.allow_close || !ctx.input(|i| i.viewport().close_requested()) {
            return;
        }
        self.editor.commit_pending();
        if self.editor.is_dirty() {
            ctx.send_viewport_cmd(ViewportCommand::CancelClose);
            self.files.prompt = Some(Action::Quit);
        }
    }

    fn update_title(&mut self, ctx: &egui::Context) {
        let dirty = if self.editor.is_dirty() { " •" } else { "" };
        let title = format!("{}{dirty} — stripsmith", self.editor.display_name());
        if title != self.title {
            ctx.send_viewport_cmd(ViewportCommand::Title(title.clone()));
            self.title = title;
        }
    }

    /// Returns the window title of the current state.
    pub fn title(&self) -> &str {
        &self.title
    }

    fn error_banner(&mut self, ui: &mut egui::Ui) {
        if self.editor.errors.is_empty() {
            return;
        }
        let p = theme::current(ui);
        let mut dismiss = None;
        Frame::new()
            .fill(p.error_fill)
            .inner_margin(Margin::symmetric(12, 8))
            .show(ui, |ui| {
                ui.set_width(ui.available_width());
                for (i, msg) in self.editor.errors.iter().enumerate() {
                    ui.horizontal_top(|ui| {
                        ui.label(RichText::new(icon::WARNING_CIRCLE).color(p.error_text));
                        // Long messages (absolute paths) wrap instead of
                        // widening the central panel.
                        let text_width = (ui.available_width() - 28.0).max(40.0);
                        ui.allocate_ui(egui::vec2(text_width, 0.0), |ui| {
                            ui.add(egui::Label::new(RichText::new(msg).color(p.error_text)).wrap());
                        });
                        if ui
                            .add(egui::Button::new(icon::X).frame(false))
                            .on_hover_text("Dismiss")
                            .clicked()
                        {
                            dismiss = Some(i);
                        }
                    });
                }
            });
        if let Some(i) = dismiss {
            self.editor.errors.remove(i);
        }
    }
}

impl eframe::App for StripsmithApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        // Picks up changes of other workspace clients (MCP).
        self.editor.refresh();
        self.files.printer_dpi = self.printers.config.default_printer_dpi();
        // The status bar and the inspector, drawn before the canvas, show
        // the issues and facts of this revision.
        canvas::refresh_preview(&ctx, &mut self.editor);
        if let Some(action) = self.printers.update(&ctx, &mut self.editor.errors) {
            self.perform(action);
        }
        if self.print.poll(&mut self.editor.errors) {
            self.printers.refresh();
        }
        self.mcp.apply(
            &ctx,
            &self.editor.workspace,
            &self.mcp_prefs,
            self.printers.selected.clone(),
        );
        // One evaluation per frame serves the status pill and the
        // inspector's warnings.
        if self.printers.enabled {
            let catalogue = self
                .editor
                .products
                .products()
                .map(<[_]>::to_vec)
                .unwrap_or_default();
            self.printers
                .evaluate_status(self.editor.template(), &catalogue);
        }
        self.editor.inspector.printer = PrinterView::of(&self.printers, self.print.busy());
        self.handle_close(&ctx);
        self.shortcuts(&ctx);
        let p = theme::current(ui);
        let bar = Frame::new().fill(p.panel);

        Panel::top("toolbar")
            .exact_size(theme::TOOLBAR_HEIGHT)
            .resizable(false)
            .frame(bar.inner_margin(Margin::symmetric(10, 0)))
            .show(ui, |ui| {
                let out = toolbar::top(
                    ui,
                    &mut self.editor,
                    &mut self.files,
                    &mut self.theme,
                    &mut self.printers,
                );
                if out.print {
                    self.open_print_dialog();
                }
                if out.settings {
                    self.settings.open = true;
                }
                if let Some(action) = out.action {
                    self.perform(action);
                }
            });
        let mcp_status = self.mcp.status();
        Panel::bottom("status")
            .exact_size(theme::STATUS_HEIGHT)
            .resizable(false)
            .frame(bar.inner_margin(Margin::symmetric(12, 0)))
            .show(ui, |ui| {
                toolbar::status(
                    ui,
                    &mut self.editor,
                    &mut self.printers,
                    &mut self.settings,
                    &self.mcp_prefs,
                    &mcp_status,
                )
            });
        Panel::left("tools")
            .exact_size(theme::ICON_BUTTON + 18.0)
            .resizable(false)
            .frame(bar)
            .show(ui, |ui| toolbar::palette(ui, &mut self.editor));
        Panel::right("inspector")
            .default_size(inspector::WIDTH)
            .size_range(240.0..=440.0)
            .frame(bar.inner_margin(Margin::same(theme::PANEL_MARGIN)))
            .show(ui, |ui| inspector::show(ui, &mut self.editor));
        data_panel::show(ui, &mut self.editor);
        egui::CentralPanel::no_frame().show(ui, |ui| {
            self.error_banner(ui);
            canvas::show(ui, &mut self.editor);
        });

        files::show_dialogs(&ctx, &mut self.editor, &mut self.files);
        fields::show_rename_prompt(&ctx, &mut self.editor);
        printer_dialogs::show(&ctx, &mut self.printers, &mut self.editor.products);
        print_dialog::show(&ctx, &mut self.editor, &mut self.printers, &mut self.print);
        settings::show(&ctx, &mut self.settings, &mut self.mcp_prefs, &mcp_status);
        self.tape_from_printer();
        self.editor.publish_selection();
        self.track_recent();
        self.editor.zoom_mode = self.editor.view.mode();
        self.update_title(&ctx);
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, prefs::KEY, &self.prefs());
    }

    fn clear_color(&self, visuals: &egui::Visuals) -> [f32; 4] {
        visuals.panel_fill.to_normalized_gamma_f32()
    }
}
