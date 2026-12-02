//! Editor state: the workspace with the open document, selection, view and
//! error messages. Every template change goes through [`Editor::apply`],
//! so it lands in the document's undo history.

use std::path::PathBuf;

use stripsmith_app::{DocId, DocumentInfo, Workspace};
use stripsmith_model::{Command, DeviceProfile, Template};

use crate::canvas::{CanvasState, PreviewCache};
use crate::clipboard::Clipboard;
use crate::inspector::InspectorState;
use crate::live::LiveRender;
use crate::prefs::ZoomMode;
use crate::tools::{self, Tool};

/// Default tape width of new documents, mm.
pub const DEFAULT_TAPE_WIDTH_MM: f64 = 12.0;

/// Zoom steps of the toolbar buttons; 1 is physical size.
pub const ZOOM_STEPS: [f32; 14] = [
    0.25, 0.5, 0.75, 1.0, 1.5, 2.0, 3.0, 4.0, 6.0, 8.0, 12.0, 16.0, 24.0, 32.0,
];
pub const MIN_ZOOM: f32 = 0.25;
pub const MAX_ZOOM: f32 = 48.0;

/// Rounds a length to 0.01 mm, a tenth of a 180 dpi dot; keeps sums of
/// nudges and drags free of floating-point tails like `11.100000000000001`.
pub fn round_mm(v: f64) -> f64 {
    (v * 100.0).round() / 100.0
}

/// Zoom and pan of the canvas.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct View {
    /// 1 shows the label at physical size on a 96 dpi screen.
    pub zoom: f32,
    /// Offset of the label centre from the canvas centre, in points.
    pub pan: eframe::egui::Vec2,
    /// Fits the label to the canvas on the next frame.
    pub fit_pending: bool,
    /// The zoom came from "fit" and no zoom change followed.
    pub fitted: bool,
}

impl Default for View {
    fn default() -> Self {
        Self::for_mode(ZoomMode::Fit)
    }
}

impl View {
    /// Returns the initial view of a document under `mode`.
    pub fn for_mode(mode: ZoomMode) -> Self {
        let (zoom, fit) = match mode {
            ZoomMode::Fit => (4.0, true),
            ZoomMode::Fixed { zoom } => (zoom.clamp(MIN_ZOOM, MAX_ZOOM), false),
        };
        Self {
            zoom,
            pan: eframe::egui::Vec2::ZERO,
            fit_pending: fit,
            fitted: fit,
        }
    }

    /// Returns the zoom mode to remember for the next session.
    pub fn mode(&self) -> ZoomMode {
        if self.fitted || self.fit_pending {
            ZoomMode::Fit
        } else {
            ZoomMode::Fixed { zoom: self.zoom }
        }
    }

    /// Steps the zoom to the next larger (`up`) or smaller preset.
    pub fn step(&mut self, up: bool) {
        let z = self.zoom;
        let next = if up {
            ZOOM_STEPS.iter().copied().find(|s| *s > z * 1.001)
        } else {
            ZOOM_STEPS.iter().rev().copied().find(|s| *s < z / 1.001)
        };
        if let Some(n) = next {
            self.zoom = n;
            self.fitted = false;
        }
    }
}

/// Asks for an image file; tests replace the native dialog.
pub type ImagePicker = Box<dyn FnMut() -> Option<PathBuf>>;

/// State of the editor window apart from dialogs.
pub struct Editor {
    pub workspace: Workspace,
    /// The open document; the editor always has exactly one.
    pub doc: DocId,
    /// Selected element ids in selection order.
    pub selection: Vec<String>,
    pub view: View,
    /// Messages of failed operations, shown in a dismissible banner.
    pub errors: Vec<String>,
    pub preview: PreviewCache,
    pub canvas: CanvasState,
    pub inspector: InspectorState,
    /// Active palette tool.
    pub tool: Tool,
    pub image_picker: ImagePicker,
    pub clipboard: Clipboard,
    pub live: LiveRender,
    /// Zoom mode of newly opened documents.
    pub zoom_mode: ZoomMode,
    /// Font family names of the open document, listed once per document.
    font_families: Option<(DocId, Vec<String>)>,
}

impl Editor {
    /// Returns an editor on `workspace` showing `doc`.
    pub fn new(workspace: Workspace, doc: DocId) -> Self {
        Self {
            workspace,
            doc,
            selection: Vec::new(),
            view: View::default(),
            errors: Vec::new(),
            preview: PreviewCache::default(),
            canvas: CanvasState::default(),
            inspector: InspectorState::default(),
            tool: Tool::Select,
            image_picker: Box::new(tools::pick_image_dialog),
            clipboard: Clipboard::default(),
            live: LiveRender::default(),
            zoom_mode: ZoomMode::Fit,
            font_families: None,
        }
    }

    /// Returns the font families available to the document: generic
    /// families first, then installed, workspace and embedded families.
    pub fn font_families(&mut self) -> &[String] {
        let stale = self
            .font_families
            .as_ref()
            .is_none_or(|(doc, _)| *doc != self.doc);
        if stale {
            let mut names: Vec<String> = ["sans-serif", "serif", "monospace"]
                .map(str::to_owned)
                .into();
            if let Ok(families) = self.workspace.fonts(None, Some(&self.doc)) {
                names.extend(families.into_iter().map(|f| f.family));
            }
            self.font_families = Some((self.doc.clone(), names));
        }
        self.font_families
            .as_ref()
            .map(|(_, names)| names.as_slice())
            .unwrap_or(&[])
    }

    pub fn template(&self) -> &Template {
        self.workspace
            .template(&self.doc)
            .expect("editor document stays open")
    }

    /// Returns the profile of the document's device, `None` for an unknown
    /// device id.
    pub fn profile(&self) -> Option<DeviceProfile> {
        self.workspace.profile(&self.doc).ok()
    }

    pub fn info(&self) -> DocumentInfo {
        self.workspace
            .list()
            .into_iter()
            .find(|d| d.id == self.doc)
            .expect("editor document stays open")
    }

    /// Returns the display name: file name if saved, else template name.
    pub fn display_name(&self) -> String {
        let info = self.info();
        match &info.path {
            Some(p) => p
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or(info.name),
            None => info.name,
        }
    }

    pub fn is_dirty(&self) -> bool {
        self.workspace
            .document(&self.doc)
            .map(|d| d.is_dirty())
            .unwrap_or(false)
    }

    /// Applies commands as one undo step; failures go to the error banner.
    /// Returns whether the commands applied.
    pub fn apply(&mut self, commands: Vec<Command>) -> bool {
        self.apply_ids(commands).is_some()
    }

    /// Applies commands as one undo step like [`Editor::apply`]; returns
    /// the ids of elements the commands added, `None` on failure or
    /// without commands.
    pub fn apply_ids(&mut self, commands: Vec<Command>) -> Option<Vec<String>> {
        if commands.is_empty() {
            return None;
        }
        match self.workspace.apply(&self.doc, commands) {
            Ok(outcome) => {
                self.prune_selection();
                Some(outcome.new_element_ids)
            }
            Err(e) => {
                self.report(e);
                None
            }
        }
    }

    /// Applies inspector edits still in progress, so saving, undo and
    /// document switches see them.
    pub fn commit_pending(&mut self) {
        for cmd in self.inspector.take_all() {
            self.apply(vec![cmd]);
        }
    }

    pub fn undo(&mut self) {
        self.commit_pending();
        match self.workspace.undo(&self.doc) {
            Ok(_) => self.prune_selection(),
            Err(e) => self.report(e),
        }
    }

    pub fn redo(&mut self) {
        self.commit_pending();
        match self.workspace.redo(&self.doc) {
            Ok(_) => self.prune_selection(),
            Err(e) => self.report(e),
        }
    }

    /// Adds an error message to the banner, unchanged.
    pub fn report(&mut self, error: impl std::fmt::Display) {
        self.errors.push(error.to_string());
    }

    /// Replaces the open document with `doc` and resets selection and view.
    pub fn switch_to(&mut self, doc: DocId) {
        let old = std::mem::replace(&mut self.doc, doc);
        if old != self.doc {
            // Discarding is intended: callers asked about unsaved changes.
            let _ = self.workspace.close(&old);
        }
        self.selection.clear();
        self.view = View::for_mode(self.zoom_mode);
        self.canvas = CanvasState::default();
        self.inspector = InspectorState::default();
        self.tool = Tool::Select;
        self.live.discard(&mut self.workspace);
    }

    /// Drops selected ids whose elements no longer exist (after undo,
    /// redo or removal).
    fn prune_selection(&mut self) {
        let t = self
            .workspace
            .template(&self.doc)
            .expect("editor document stays open");
        let keep: Vec<String> = self
            .selection
            .iter()
            .filter(|id| t.element(id).is_some())
            .cloned()
            .collect();
        self.selection = keep;
    }

    /// Selects only `id`, or toggles it with `add`.
    pub fn select(&mut self, id: &str, add: bool) {
        if add {
            if let Some(i) = self.selection.iter().position(|s| s == id) {
                self.selection.remove(i);
            } else {
                self.selection.push(id.to_owned());
            }
        } else {
            self.selection = vec![id.to_owned()];
        }
    }

    pub fn is_selected(&self, id: &str) -> bool {
        self.selection.iter().any(|s| s == id)
    }

    /// Moves the selected elements by a delta, as one undo step.
    pub fn nudge(&mut self, dx_mm: f64, dy_mm: f64) {
        let t = self.template();
        let commands = self
            .selection
            .iter()
            .filter_map(|id| t.element(id))
            .map(|e| {
                let mut frame = e.frame;
                frame.x = round_mm(frame.x + dx_mm);
                frame.y = round_mm(frame.y + dy_mm);
                Command::SetFrame {
                    id: e.id.clone(),
                    frame,
                }
            })
            .collect();
        self.apply(commands);
    }

    /// Removes the selected elements, as one undo step.
    pub fn delete_selection(&mut self) {
        let commands = self
            .selection
            .iter()
            .map(|id| Command::RemoveElement { id: id.clone() })
            .collect();
        if self.apply(commands) {
            self.selection.clear();
        }
    }
}
