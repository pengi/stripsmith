//! Copy and paste of elements as JSON. The text goes to the system
//! clipboard through egui; a copy also stays in the editor for the context
//! menu's paste, since egui cannot read the system clipboard on demand.

use serde_json::{Value, json};
use stripsmith_model::{Command, Element};

use crate::actions::COPY_OFFSET_MM;
use crate::state::{Editor, round_mm};

/// Value of the `format` key that marks stripsmith clipboard JSON.
pub const FORMAT: &str = "stripsmith/elements";

/// Elements copied last within the app.
#[derive(Debug, Clone, Default)]
pub struct Clipboard {
    pub text: Option<String>,
    /// Pastes since the last copy; each paste lands one offset further.
    pastes: u32,
}

/// Serializes the selected elements in z-order and remembers the text.
/// Returns `None` without a selection.
pub fn copy(editor: &mut Editor) -> Option<String> {
    let elements: Vec<&Element> = editor
        .template()
        .elements
        .iter()
        .filter(|e| editor.is_selected(&e.id))
        .collect();
    if elements.is_empty() {
        return None;
    }
    let text =
        serde_json::to_string_pretty(&json!({ "format": FORMAT, "elements": elements })).ok()?;
    editor.clipboard = Clipboard {
        text: Some(text.clone()),
        pastes: 0,
    };
    Some(text)
}

/// Parses clipboard JSON; `None` for any other text.
pub fn parse(text: &str) -> Option<Vec<Element>> {
    let value: Value = serde_json::from_str(text).ok()?;
    if value.get("format")?.as_str()? != FORMAT {
        return None;
    }
    serde_json::from_value(value.get("elements")?.clone()).ok()
}

/// Adds the elements of clipboard JSON on top with fresh ids, offset from
/// the originals, as one undo step, and selects them. Returns whether the
/// text held elements.
pub fn paste(editor: &mut Editor, text: &str) -> bool {
    let Some(elements) = parse(text) else {
        return false;
    };
    if elements.is_empty() {
        return true;
    }
    editor.clipboard.pastes += 1;
    let offset = COPY_OFFSET_MM * f64::from(editor.clipboard.pastes);
    let commands = elements
        .into_iter()
        .map(|e| {
            let mut frame = e.frame;
            frame.x = round_mm(frame.x + offset);
            frame.y = round_mm(frame.y + offset);
            Command::AddElement {
                kind: e.kind,
                frame,
                name: e.name,
                id: None,
                index: None,
            }
        })
        .collect();
    if let Some(ids) = editor.apply_ids(commands) {
        editor.selection = ids;
    }
    true
}
