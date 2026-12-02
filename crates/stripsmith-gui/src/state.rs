//! Editor state: the workspace with the open document, selection, view and
//! error messages. Every template change goes through [`Editor::apply`],
//! so it lands in the document's undo history.

use stripsmith_app::{DocId, DocumentInfo, Workspace};
use stripsmith_model::{Command, DeviceProfile, Template};

use crate::canvas::{CanvasState, PreviewCache};
use crate::inspector::InspectorState;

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
}

impl Default for View {
    fn default() -> Self {
        Self {
            zoom: 4.0,
            pan: eframe::egui::Vec2::ZERO,
            fit_pending: true,
        }
    }
}

impl View {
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
        }
    }
}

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
        }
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
        if commands.is_empty() {
            return false;
        }
        match self.workspace.apply(&self.doc, commands) {
            Ok(_) => {
                self.prune_selection();
                true
            }
            Err(e) => {
                self.report(e);
                false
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
        self.view = View::default();
        self.canvas = CanvasState::default();
        self.inspector = InspectorState::default();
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
