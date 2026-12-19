//! The eframe application: fixed bars, the panel dock and the content of
//! each panel, shortcuts, window title and close handling.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};
use std::time::Instant;

use eframe::egui::{
    self, Frame, Id, Key, KeyboardShortcut, Margin, Modifiers, Panel, Rect, ThemePreference, Ui,
    ViewportCommand, WidgetText,
};
use egui_dock::{TabStyle, TabViewer};
use stripsmith_app::{Workspace, WorkspaceOptions};
use stripsmith_model::{Cassette, DEFAULT_RESOLUTION, DeviceProfile, adapt_to_printer};

use crate::actions::{self, EditAction};
use crate::files::{self, Action, FileState, UNTITLED};
use crate::frame_log::FrameLog;
use crate::from_printer::{self, Answer, PrinterView};
use crate::mcp_host::McpHost;
use crate::outline::{self, OutlineState};
use crate::panels::{PanelKind, PanelLayout};
use crate::prefs::{self, McpPrefs, Prefs};
use crate::preview_worker::PreviewWait;
use crate::print_dialog::PrintDialog;
use crate::printer_dialogs::ConfirmTapeDialog;
use crate::printer_panel::{PanelAction, PrinterPanel};
use crate::settings::SettingsState;
use crate::sheet_presets::PresetsState;
use crate::state::{DEFAULT_TAPE_WIDTH_MM, Editor, View, template_cassette};
use crate::toasts::{Level, Link};
use crate::{
    auto_layout, canvas, canvas_text, data_panel, field_drag, fields, fonts, inspector,
    print_dialog, printer_dialogs, products, settings, sheet_presets, template_panels, theme,
    toolbar,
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
    /// File of the label sheet presets; `None` leaves the Preset section
    /// out, so tests never read the user's configuration.
    pub sheet_presets: Option<PathBuf>,
    /// Whether frames wait for the preview worker: never in the app;
    /// tests that check rendered output wait.
    pub previews: PreviewWait,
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
    /// Arrangement of the panels; persisted in the preferences.
    pub panels: PanelLayout,
    /// Frame timing log; see [`crate::frame_log`].
    frame_log: FrameLog,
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
        let mut editor = Editor::new(ctx, Arc::new(Mutex::new(workspace)), doc, options.previews);
        for e in errors {
            editor.report(e);
        }
        editor.inspector.sheet_presets = PresetsState::new(options.sheet_presets.clone());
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
            outline: OutlineState::default(),
            panels: options.prefs.panels,
            frame_log: FrameLog::from_env(),
        }
    }

    /// Opens the print dialog.
    pub fn open_print_dialog(&mut self) {
        self.editor.commit_pending();
        self.print
            .show_dialog(self.printers.session_open(), self.editor.rows().count());
        self.printers.refresh();
    }

    /// Returns whether a modal dialog has the keyboard.
    fn modal_open(&self) -> bool {
        self.files.modal_open()
            || self.editor.inspector.rename.is_some()
            || self.editor.inspector.sheet_presets.dialog_open()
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
    /// the Media panel and the status pill, without a message. Without a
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

    /// Starts or cancels the "Tape from printer" request the Media panel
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
            panels: self.panels.clone(),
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
        if ctx.egui_wants_keyboard_input()
            || self.editor.canvas.is_dragging()
            || self.editor.canvas.is_editing_text()
        {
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

/// Draws each panel's content into its dock tab.
struct PanelViewer<'a> {
    editor: &'a mut Editor,
    outline: &'a mut OutlineState,
    palette: theme::Palette,
    /// Screen rectangle of the canvas, when its tab was drawn this pass.
    canvas: Option<Rect>,
}

impl TabViewer for PanelViewer<'_> {
    type Tab = PanelKind;

    fn id(&mut self, tab: &mut PanelKind) -> Id {
        Id::unique(("panel", *tab))
    }

    /// Returns the kind's icon and title; the canvas tab names the
    /// template instead. egui_dock 0.23 hides a tab bar only with
    /// `hidable_tab_bars`, which puts "Hide tab bar" in every tab's menu and
    /// an unhide handle on the hidden leaf, so the canvas keeps its bar.
    fn title(&mut self, tab: &mut PanelKind) -> WidgetText {
        let kind = *tab;
        let title = match kind {
            PanelKind::Canvas => self.editor.display_name(),
            _ => kind.title().to_owned(),
        };
        format!("{}  {title}", kind.icon()).into()
    }

    fn ui(&mut self, ui: &mut Ui, tab: &mut PanelKind) {
        match tab {
            PanelKind::Canvas => {
                self.canvas = Some(ui.max_rect());
                canvas::show(ui, self.editor);
            }
            PanelKind::Layers => outline::show(ui, self.outline, self.editor),
            PanelKind::Properties => inspector::show_properties(ui, self.editor),
            PanelKind::Media => template_panels::show_media(ui, self.editor),
            PanelKind::Label => template_panels::show_label(ui, self.editor),
            PanelKind::Fields => fields::show_panel(ui, self.editor),
            PanelKind::Fonts => fonts::show_panel(ui, self.editor),
            PanelKind::Data => data_panel::show(ui, self.editor),
        }
    }

    fn is_closeable(&self, tab: &PanelKind) -> bool {
        tab.is_closable()
    }

    fn allowed_in_windows(&self, tab: &mut PanelKind) -> bool {
        tab.floats()
    }

    /// Keeps the margins of the former fixed panels; the canvas paints
    /// its own background edge to edge.
    fn tab_style_override(&self, tab: &PanelKind, global: &TabStyle) -> Option<TabStyle> {
        let margin = match tab {
            PanelKind::Canvas => Margin::ZERO,
            // Row highlights of lists reach closer to the edges than forms.
            PanelKind::Layers | PanelKind::Fields => Margin::symmetric(6, theme::PANEL_MARGIN),
            PanelKind::Properties | PanelKind::Media | PanelKind::Label | PanelKind::Fonts => {
                Margin::same(theme::PANEL_MARGIN)
            }
            PanelKind::Data => Margin::symmetric(10, 0),
        };
        let mut style = global.clone();
        style.tab_body.inner_margin = margin;
        if *tab == PanelKind::Canvas {
            style.tab_body.bg_fill = self.palette.canvas;
        }
        Some(style)
    }

    fn clear_background(&self, tab: &PanelKind) -> bool {
        *tab != PanelKind::Canvas
    }

    /// Panels scroll inside themselves (outline, forms, data table)
    /// or not at all (canvas, which pans).
    fn scroll_bars(&self, _tab: &PanelKind) -> [bool; 2] {
        [false, false]
    }
}

impl eframe::App for StripsmithApp {
    fn ui(&mut self, ui: &mut egui::Ui, _frame: &mut eframe::Frame) {
        let frame_started = self.frame_log.start();
        let ctx = ui.ctx().clone();
        // Picks up changes of other workspace clients (MCP) without waiting
        // for a tool call that holds the workspace.
        self.editor.poll(&ctx);
        self.files.printer_dpi = self.printers.config.default_printer_dpi();
        // The status bar and the panels, drawn in any order relative to
        // the canvas, show the issues and facts of this revision.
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
        // One evaluation per frame serves the status pill and the Media
        // panel's warnings.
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
        self.editor.inspector.printer =
            PrinterView::of(&self.printers, self.print.busy(), self.editor.template());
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
                    &mut self.panels,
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
        let style = theme::dock_style(ui.style(), &p);
        let mut viewer = PanelViewer {
            editor: &mut self.editor,
            outline: &mut self.outline,
            palette: p,
            canvas: None,
        };
        let dock_rect = egui::CentralPanel::no_frame()
            .show(ui, |ui| self.panels.show(ui, style, &mut viewer))
            .response
            .rect;
        // Toasts float over the canvas; while another tab covers it, over
        // the whole dock.
        let canvas_rect = viewer.canvas.unwrap_or(dock_rect);
        // A text field on a canvas that was not drawn this pass cannot
        // keep focus; its session ends like a click elsewhere.
        if viewer.canvas.is_none() {
            canvas_text::commit(&mut self.editor);
        }
        // After every panel: an edit buffered in a panel that was not
        // drawn this pass ends here.
        inspector::finish_pass(&mut self.editor);
        // Panels mark the auto layout hover in any order relative to the
        // canvas, so the preview is decided once all of them ran and shows
        // on the next pass.
        let shown = self.editor.canvas.layout_preview.clone();
        auto_layout::update_preview(&ctx, &mut self.editor);
        if self.editor.canvas.layout_preview != shown {
            ctx.request_repaint();
        }

        files::show_dialogs(&ctx, &mut self.editor, &mut self.files);
        fields::show_rename_prompt(&ctx, &mut self.editor);
        sheet_presets::show_dialogs(&ctx, &mut self.editor);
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
        // After `finish_pass`: the edit a click on the button ended counts.
        if std::mem::take(&mut self.editor.inspector.print_reference_sheet) {
            self.print
                .print_reference_sheet(&ctx, &self.editor, &self.printers);
        }
        self.editor.publish_selection(&ctx);
        self.track_recent();
        self.editor.zoom_mode = self.editor.view.mode();
        self.update_title(&ctx);
        field_drag::paint_ghost(&ctx);
        // Last, so toasts pushed anywhere in this frame show in it.
        self.editor.toasts.show(&ctx, canvas_rect);
        self.frame_log.finish(frame_started);
    }

    fn save(&mut self, storage: &mut dyn eframe::Storage) {
        eframe::set_value(storage, prefs::KEY, &self.prefs());
    }

    fn clear_color(&self, visuals: &egui::Visuals) -> [f32; 4] {
        visuals.panel_fill.to_normalized_gamma_f32()
    }
}
