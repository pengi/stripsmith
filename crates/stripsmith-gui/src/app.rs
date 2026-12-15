//! The eframe application: panel layout, shortcuts, window title and close
//! handling.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use eframe::egui::{
    self, Frame, Key, KeyboardShortcut, Margin, Modifiers, Panel, ThemePreference, ViewportCommand,
};
use stripsmith_app::{Workspace, WorkspaceOptions};
use stripsmith_model::{Cassette, DEFAULT_RESOLUTION, DeviceProfile, adapt_to_printer};

use crate::actions::{self, EditAction};
use crate::files::{self, Action, FileState, UNTITLED};
use crate::from_printer::{self, Answer, PrinterView};
use crate::mcp_host::McpHost;
use crate::outline::{self, OutlineState};
use crate::prefs::{self, McpPrefs, OutlinePrefs, Prefs};
use crate::print_dialog::PrintDialog;
use crate::printer_dialogs::ConfirmTapeDialog;
use crate::printer_panel::{PanelAction, PrinterPanel};
use crate::settings::SettingsState;
use crate::state::{DEFAULT_TAPE_WIDTH_MM, Editor, View, template_cassette};
use crate::toasts::{Level, Link};
use crate::{
    canvas, data_panel, field_drag, fields, inspector, print_dialog, printer_dialogs, products,
    settings, theme, toolbar,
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
    pub outline: OutlineState,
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
        // A printer resolution without a pin table entry for the default
        // tape falls back to the default resolution.
        let doc = workspace
            .new_document(
                DEFAULT_TAPE_WIDTH_MM,
                printer_dpi.unwrap_or(DEFAULT_RESOLUTION),
                UNTITLED,
            )
            .or_else(|_| {
                workspace.new_document(DEFAULT_TAPE_WIDTH_MM, DEFAULT_RESOLUTION, UNTITLED)
            })
            .expect("default tape exists at the default resolution");
        let mut editor = Editor::new(Arc::new(Mutex::new(workspace)), doc);
        for e in errors {
            editor.report(e);
        }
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
            outline: OutlineState::new(options.prefs.outline),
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
    /// resolution of its `profile` the template's, as one undo step. A
    /// template that matches already gets an info toast; a change shows in
    /// the inspector and the status pill, without a message. Without a
    /// profile only the tape changes.
    fn use_printer_tape(&mut self, tape: &Cassette, profile: Option<&DeviceProfile>) {
        let name = self.printers.selected.clone().unwrap_or_default();
        let scale = self.editor.inspector.scale_on_width_change;
        let t = self.editor.template();
        let Some(profile) = profile else {
            match products::spec_command(t, tape.clone(), scale) {
                Ok(cmd) => {
                    self.editor.apply(vec![cmd]);
                }
                Err(e) => self.editor.report(e),
            }
            return;
        };
        match adapt_to_printer(t, tape, profile, scale) {
            Ok(None) => self
                .editor
                .toasts
                .push(Level::Info, format!("Already matches the tape in {name}")),
            // A failure to apply shows as an error toast.
            Ok(Some(cmd)) => {
                self.editor.apply(vec![cmd]);
            }
            Err(e) => self.editor.report(e),
        }
    }

    /// Starts or cancels the "Tape from printer" request the inspector
    /// recorded, and answers a waiting one from the first status of the
    /// selected printer polled after the click.
    fn tape_from_printer(&mut self) {
        if std::mem::take(&mut self.editor.inspector.tape_from_printer)
            && self.printers.tape_request.take().is_none()
        {
            self.printers.tape_request = Some(Instant::now());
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
        match from_printer::answer(&update) {
            Answer::Apply { tape, profile } => self.use_printer_tape(&tape, Some(&profile)),
            // The dialog says what is missing; no toast repeats it.
            Answer::Confirm(width) => {
                let target = template_cassette(self.editor.template()).unwrap_or_default();
                let mut dialog = ConfirmTapeDialog::new(name, width, &target);
                dialog.adapt_template = true;
                self.printers.confirm = Some(dialog);
            }
            Answer::Failed { text, issue } => {
                self.editor
                    .toasts
                    .push_with_link(Level::Error, text, issue.map(Link::issue));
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
            outline: OutlinePrefs {
                visible: self.outline.visible,
                width: self.outline.width,
            },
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
        // Here rather than with the canvas keys, so they act on the
        // selection wherever the pointer or focus is (outline or canvas).
        let (ungroup, group) = ctx.input_mut(|i| {
            (
                i.consume_shortcut(&sc(cmd_shift, Key::G)),
                i.consume_shortcut(&sc(Modifiers::COMMAND, Key::G)),
            )
        });
        if ungroup {
            actions::perform(ctx, &mut self.editor, EditAction::Ungroup);
        } else if group {
            actions::perform(ctx, &mut self.editor, EditAction::Group);
        }
        if ctx.input_mut(|i| i.consume_shortcut(&sc(Modifiers::SHIFT, Key::A))) {
            actions::perform(ctx, &mut self.editor, EditAction::AutoLayout);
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
}

impl eframe::App for StripsmithApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let ctx = ui.ctx().clone();
        // Picks up changes of other workspace clients (MCP) without waiting
        // for a tool call that holds the workspace.
        self.editor.poll(&ctx);
        self.files.printer_dpi = self.printers.config.default_printer_dpi();
        // The status bar and the inspector, drawn before the canvas, show
        // the issues and facts of this revision.
        canvas::refresh_preview(&ctx, &mut self.editor);
        data_panel::refresh_lengths(&mut self.editor);
        if let Some(action) = self.printers.update(&ctx, &mut self.editor.toasts) {
            self.perform(action);
        }
        if self.print.poll(&mut self.editor.toasts) {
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
            .show(ui, |ui| {
                toolbar::palette(ui, &mut self.editor, &mut self.outline.visible)
            });
        if self.outline.visible {
            // The default applies until egui holds the panel's state, so the
            // stored width restores it on start.
            let panel = Panel::left("outline")
                .default_size(self.outline.width)
                .size_range(outline::WIDTH_RANGE)
                .frame(bar.inner_margin(Margin::symmetric(6, theme::PANEL_MARGIN)))
                .show(ui, |ui| {
                    outline::show(ui, &mut self.outline, &mut self.editor)
                });
            self.outline.width = panel.response.rect.width();
        }
        Panel::right("inspector")
            .default_size(inspector::WIDTH)
            .size_range(240.0..=440.0)
            .frame(bar.inner_margin(Margin::same(theme::PANEL_MARGIN)))
            .show(ui, |ui| inspector::show(ui, &mut self.editor));
        data_panel::show(ui, &mut self.editor);
        let canvas_rect = egui::CentralPanel::no_frame()
            .show(ui, |ui| {
                canvas::show(ui, &mut self.editor);
            })
            .response
            .rect;

        files::show_dialogs(&ctx, &mut self.editor, &mut self.files);
        fields::show_rename_prompt(&ctx, &mut self.editor);
        printer_dialogs::show(&ctx, &mut self.printers, &mut self.editor.products);
        print_dialog::show(&ctx, &mut self.editor, &mut self.printers, &mut self.print);
        settings::show(
            &ctx,
            &mut self.settings,
            &mut self.mcp_prefs,
            &mcp_status,
            &mut self.editor.toasts,
        );
        self.tape_from_printer();
        self.editor.publish_selection();
        self.track_recent();
        self.editor.zoom_mode = self.editor.view.mode();
        self.update_title(&ctx);
        field_drag::paint_ghost(&ctx);
        // Last, so toasts pushed anywhere in this frame show in it.
        self.editor.toasts.show(&ctx, canvas_rect);
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, prefs::KEY, &self.prefs());
    }

    fn clear_color(&self, visuals: &egui::Visuals) -> [f32; 4] {
        visuals.panel_fill.to_normalized_gamma_f32()
    }
}
