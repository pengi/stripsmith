//! The eframe application: panel layout, shortcuts, window title and close
//! handling.

use std::path::PathBuf;

use eframe::egui::{
    self, Frame, Key, KeyboardShortcut, Margin, Modifiers, Panel, RichText, ThemePreference,
    ViewportCommand,
};
use egui_phosphor::regular as icon;
use stripsmith_app::{Workspace, WorkspaceOptions};

use crate::files::{self, Action, FileState, UNTITLED};
use crate::prefs::{self, Prefs};
use crate::state::{DEFAULT_TAPE_WIDTH_MM, Editor, View};
use crate::{canvas, data_panel, fields, inspector, theme, toolbar};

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
}

/// The label editor application.
pub struct StripsmithApp {
    pub editor: Editor,
    pub files: FileState,
    pub theme: ThemePreference,
    title: String,
    /// Document path seen last frame; a change feeds the recent list.
    last_path: Option<PathBuf>,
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
        let doc = workspace.new_document(DEFAULT_TAPE_WIDTH_MM, UNTITLED);
        let mut editor = Editor::new(workspace, doc);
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
                ..FileState::default()
            },
            theme,
            title: String::new(),
            last_path: None,
        }
    }

    /// Returns the preferences to keep for the next session.
    pub fn prefs(&self) -> Prefs {
        Prefs {
            theme: self.theme.into(),
            zoom: self.editor.view.mode(),
            recent: self.files.recent.clone(),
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
        if self.files.modal_open() || self.editor.inspector.rename.is_some() {
            return;
        }
        let sc = |m: Modifiers, k: Key| KeyboardShortcut::new(m, k);
        let cmd_shift = Modifiers::COMMAND | Modifiers::SHIFT;
        // Shift variants first: plain shortcuts also match with Shift held.
        let (save_as, save, open, new) = ctx.input_mut(|i| {
            (
                i.consume_shortcut(&sc(cmd_shift, Key::S)),
                i.consume_shortcut(&sc(Modifiers::COMMAND, Key::S)),
                i.consume_shortcut(&sc(Modifiers::COMMAND, Key::O)),
                i.consume_shortcut(&sc(Modifiers::COMMAND, Key::N)),
            )
        });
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
        self.handle_close(&ctx);
        self.shortcuts(&ctx);
        let p = theme::current(ui);
        let bar = Frame::new().fill(p.panel);

        Panel::top("toolbar")
            .exact_size(theme::TOOLBAR_HEIGHT)
            .resizable(false)
            .frame(bar.inner_margin(Margin::symmetric(10, 0)))
            .show(ui, |ui| {
                toolbar::top(ui, &mut self.editor, &mut self.files, &mut self.theme);
            });
        Panel::bottom("status")
            .exact_size(theme::STATUS_HEIGHT)
            .resizable(false)
            .frame(bar.inner_margin(Margin::symmetric(12, 0)))
            .show(ui, |ui| toolbar::status(ui, &self.editor));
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
