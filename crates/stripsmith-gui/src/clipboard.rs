//! Copy and paste of elements as JSON. The text goes to the system
//! clipboard through egui; a copy also stays in the editor for the context
//! menu's paste, since egui cannot read the system clipboard on demand.

use serde_json::{Value, json};
use stripsmith_model::{Command, Element, FreeChild, FreeRule, Size, SizeRule};

use crate::actions::COPY_OFFSET_MM;
use crate::state::{Editor, outermost, round_mm};

/// Value of the `format` key that marks stripsmith clipboard JSON.
pub const FORMAT: &str = "stripsmith/elements";

/// Elements copied last within the app.
#[derive(Debug, Clone, Default)]
pub struct Clipboard {
    pub text: Option<String>,
    /// Pastes since the last copy; each paste lands one offset further.
    pastes: u32,
}

/// Serializes the selected elements with their children in draw order and
/// remembers the text. The copied elements get their position in label
/// coordinates as the preview shows it, since they paste at the top level,
/// outside any auto layout; a fill axis, which needs an auto-layout
/// parent, becomes fixed at its shown size. Returns `None` without a
/// selection.
pub fn copy(editor: &mut Editor) -> Option<String> {
    let t = editor.template();
    let elements: Vec<FreeChild> = outermost(t, &editor.selection)
        .iter()
        .filter_map(|id| {
            let e = t.element(id)?;
            let shown = editor.bounds(id)?;
            Some(FreeChild {
                position: shown.position(),
                size: free_size(e.size(), [shown.width, shown.height]),
                node: e.node().clone(),
            })
        })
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

/// Returns `size` for a free parent: fill axes fixed at `shown`
/// (width, height).
fn free_size(size: Size<SizeRule>, shown: [f64; 2]) -> Size<FreeRule> {
    let free = |rule: SizeRule, v: f64| rule.to_free().unwrap_or(FreeRule::Fixed(v));
    Size {
        width: free(size.width, shown[0]),
        height: free(size.height, shown[1]),
    }
}

/// Parses clipboard JSON; `None` for any other text.
pub fn parse(text: &str) -> Option<Vec<FreeChild>> {
    let value: Value = serde_json::from_str(text).ok()?;
    if value.get("format")?.as_str()? != FORMAT {
        return None;
    }
    serde_json::from_value(value.get("elements")?.clone()).ok()
}

/// Adds the elements of clipboard JSON with their children on top, with
/// fresh ids, offset from the originals, as one undo step, and selects
/// them. Returns whether the text held elements.
pub fn paste(editor: &mut Editor, text: &str) -> bool {
    let Some(mut elements) = parse(text) else {
        return false;
    };
    if elements.is_empty() {
        return true;
    }
    editor.clipboard.pastes += 1;
    let offset = COPY_OFFSET_MM * f64::from(editor.clipboard.pastes);
    editor
        .template()
        .assign_fresh_ids(elements.iter_mut().map(|e| &mut e.node));
    let commands = elements
        .into_iter()
        .map(|mut e| {
            e.position.x = round_mm(e.position.x + offset);
            e.position.y = round_mm(e.position.y + offset);
            Command::InsertElement {
                parent: None,
                index: None,
                element: Element::Free(e),
            }
        })
        .collect();
    if let Some(ids) = editor.apply_ids(commands) {
        editor.selection = ids;
    }
    true
}
