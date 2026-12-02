//! Edit actions on the selection, shared by toolbar, inspector, context
//! menu and keyboard: rotate, z-order, duplicate, clipboard, delete and
//! select all. Each action is one undo step.

use eframe::egui::{self, Ui};
use egui_phosphor::regular as icon;
use stripsmith_model::{Command, Frame, Rotation, Template, ZPosition};

use crate::clipboard;
use crate::state::{Editor, round_mm};
use crate::theme::IconButton;

/// Offset of duplicates and pasted copies, mm.
pub const COPY_OFFSET_MM: f64 = 1.0;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EditAction {
    RotateLeft,
    RotateRight,
    BringToFront,
    BringForward,
    SendBackward,
    SendToBack,
    Duplicate,
    Copy,
    Cut,
    /// Pastes the elements copied last within the app.
    Paste,
    Delete,
    SelectAll,
}

impl EditAction {
    /// Returns the label, icon and shortcut text of the action.
    pub fn describe(self) -> (&'static str, &'static str, &'static str) {
        match self {
            EditAction::RotateLeft => ("Rotate left", icon::ARROWS_COUNTER_CLOCKWISE, "Shift+R"),
            EditAction::RotateRight => ("Rotate right", icon::ARROWS_CLOCKWISE, "R"),
            EditAction::BringToFront => ("Bring to front", icon::ARROW_LINE_UP, "Ctrl+Shift+]"),
            EditAction::BringForward => ("Bring forward", icon::ARROW_UP, "Ctrl+]"),
            EditAction::SendBackward => ("Send backward", icon::ARROW_DOWN, "Ctrl+["),
            EditAction::SendToBack => ("Send to back", icon::ARROW_LINE_DOWN, "Ctrl+Shift+["),
            EditAction::Duplicate => ("Duplicate", icon::COPY_SIMPLE, "Ctrl+D"),
            EditAction::Copy => ("Copy", icon::COPY, "Ctrl+C"),
            EditAction::Cut => ("Cut", icon::SCISSORS, "Ctrl+X"),
            EditAction::Paste => ("Paste", icon::CLIPBOARD, "Ctrl+V"),
            EditAction::Delete => ("Delete", icon::TRASH, "Del"),
            EditAction::SelectAll => ("Select all", icon::SELECTION_ALL, "Ctrl+A"),
        }
    }

    /// Returns the tooltip of the action's icon button.
    pub fn tooltip(self) -> String {
        let (label, _, keys) = self.describe();
        format!("{label} ({keys})")
    }

    /// Returns whether the action can run in the current state.
    pub fn enabled(self, editor: &Editor) -> bool {
        match self {
            EditAction::Paste => editor.clipboard.text.is_some(),
            EditAction::SelectAll => !editor.template().elements.is_empty(),
            _ => !editor.selection.is_empty(),
        }
    }
}

/// Actions of the arrange group, in toolbar order.
pub const ARRANGE: [EditAction; 7] = [
    EditAction::RotateLeft,
    EditAction::RotateRight,
    EditAction::BringToFront,
    EditAction::BringForward,
    EditAction::SendBackward,
    EditAction::SendToBack,
    EditAction::Duplicate,
];

/// Runs `action` on the editor's selection.
pub fn perform(ctx: &egui::Context, editor: &mut Editor, action: EditAction) {
    editor.commit_pending();
    match action {
        EditAction::RotateLeft => rotate(editor, false),
        EditAction::RotateRight => rotate(editor, true),
        EditAction::BringToFront
        | EditAction::BringForward
        | EditAction::SendBackward
        | EditAction::SendToBack => {
            let commands = reorder_commands(editor.template(), &editor.selection, action);
            editor.apply(commands);
        }
        EditAction::Duplicate => duplicate(editor),
        EditAction::Copy => {
            if let Some(text) = clipboard::copy(editor) {
                ctx.copy_text(text);
            }
        }
        EditAction::Cut => {
            if let Some(text) = clipboard::copy(editor) {
                ctx.copy_text(text);
                editor.delete_selection();
            }
        }
        EditAction::Paste => {
            if let Some(text) = editor.clipboard.text.clone() {
                clipboard::paste(editor, &text);
            }
        }
        EditAction::Delete => editor.delete_selection(),
        EditAction::SelectAll => {
            editor.selection = editor
                .template()
                .elements
                .iter()
                .map(|e| e.id.clone())
                .collect();
        }
    }
}

/// Returns `f` turned by 90° about its centre: the content turns and the
/// box swaps width and height, so the content keeps its size.
pub fn rotated(f: &Frame, clockwise: bool) -> Frame {
    let order = [Rotation::R0, Rotation::R90, Rotation::R180, Rotation::R270];
    let i = order.iter().position(|r| *r == f.rotation).unwrap_or(0);
    let next = order[if clockwise { (i + 1) % 4 } else { (i + 3) % 4 }];
    let (cx, cy) = (f.x + f.w / 2.0, f.y + f.h / 2.0);
    Frame {
        x: round_mm(cx - f.h / 2.0),
        y: round_mm(cy - f.w / 2.0),
        w: f.h,
        h: f.w,
        rotation: next,
    }
}

fn rotate(editor: &mut Editor, clockwise: bool) {
    let t = editor.template();
    let commands = editor
        .selection
        .iter()
        .filter_map(|id| t.element(id))
        .map(|e| Command::SetFrame {
            id: e.id.clone(),
            frame: rotated(&e.frame, clockwise),
        })
        .collect();
    editor.apply(commands);
}

fn duplicate(editor: &mut Editor) {
    // Highest first: each copy lands directly above its original, which
    // shifts the indices of everything above it.
    let t = editor.template();
    let mut ids: Vec<&String> = editor
        .selection
        .iter()
        .filter(|id| t.element(id).is_some())
        .collect();
    ids.sort_by_key(|id| std::cmp::Reverse(t.element_index(id).unwrap_or(0)));
    let commands = ids
        .into_iter()
        .map(|id| Command::DuplicateElement {
            id: id.clone(),
            new_id: None,
            dx_mm: COPY_OFFSET_MM,
            dy_mm: COPY_OFFSET_MM,
        })
        .collect();
    if let Some(new_ids) = editor.apply_ids(commands) {
        editor.selection = new_ids;
    }
}

/// Returns the reorder commands that move the selected elements as a
/// group; empty when the order would not change.
pub fn reorder_commands(t: &Template, selection: &[String], action: EditAction) -> Vec<Command> {
    let mut order: Vec<&str> = t.elements.iter().map(|e| e.id.as_str()).collect();
    let selected = |id: &str| selection.iter().any(|s| s == id);
    let n = order.len();
    let mut commands = Vec::new();
    let mut emit = |id: &str, position: ZPosition| {
        commands.push(Command::ReorderElement {
            id: id.to_owned(),
            position,
        });
    };
    match action {
        EditAction::BringToFront => {
            let moving: Vec<&str> = order.iter().copied().filter(|id| selected(id)).collect();
            let rest: Vec<&str> = order.iter().copied().filter(|id| !selected(id)).collect();
            if rest
                .iter()
                .chain(&moving)
                .copied()
                .ne(order.iter().copied())
            {
                moving.iter().for_each(|id| emit(id, ZPosition::Front));
            }
        }
        EditAction::SendToBack => {
            let moving: Vec<&str> = order.iter().copied().filter(|id| selected(id)).collect();
            let rest: Vec<&str> = order.iter().copied().filter(|id| !selected(id)).collect();
            if moving
                .iter()
                .chain(&rest)
                .copied()
                .ne(order.iter().copied())
            {
                moving.iter().rev().for_each(|id| emit(id, ZPosition::Back));
            }
        }
        EditAction::BringForward => {
            for i in (0..n.saturating_sub(1)).rev() {
                if selected(order[i]) && !selected(order[i + 1]) {
                    order.swap(i, i + 1);
                    emit(order[i + 1], ZPosition::Index(i + 1));
                }
            }
        }
        EditAction::SendBackward => {
            for i in 1..n {
                if selected(order[i]) && !selected(order[i - 1]) {
                    order.swap(i, i - 1);
                    emit(order[i - 1], ZPosition::Index(i - 1));
                }
            }
        }
        _ => {}
    }
    commands
}

/// Shows the arrange actions as icon buttons; returns the clicked one.
pub fn arrange_buttons(ui: &mut Ui, enabled: bool) -> Option<EditAction> {
    let mut clicked = None;
    for action in ARRANGE {
        let (_, glyph, _) = action.describe();
        let tip = action.tooltip();
        if ui
            .add_enabled(enabled, IconButton::new(glyph, &tip))
            .clicked()
        {
            clicked = Some(action);
        }
    }
    clicked
}

/// Shows the canvas context menu entries; returns the chosen action.
pub fn context_menu(ui: &mut Ui, editor: &Editor) -> Option<EditAction> {
    let mut chosen = None;
    let groups: [&[EditAction]; 4] = [
        &[
            EditAction::Cut,
            EditAction::Copy,
            EditAction::Paste,
            EditAction::Duplicate,
            EditAction::Delete,
        ],
        &[EditAction::RotateLeft, EditAction::RotateRight],
        &[
            EditAction::BringToFront,
            EditAction::BringForward,
            EditAction::SendBackward,
            EditAction::SendToBack,
        ],
        &[EditAction::SelectAll],
    ];
    ui.set_min_width(200.0);
    for (i, group) in groups.iter().enumerate() {
        if i > 0 {
            ui.separator();
        }
        for &action in *group {
            let (label, glyph, keys) = action.describe();
            let button = egui::Button::new(format!("{glyph}  {label}")).shortcut_text(keys);
            if ui.add_enabled(action.enabled(editor), button).clicked() {
                chosen = Some(action);
                ui.close();
            }
        }
    }
    chosen
}

#[cfg(test)]
mod tests {
    use super::*;
    use stripsmith_model::{Element, ElementKind, RectProps, TapeSpec};

    fn template(ids: &[&str]) -> Template {
        let mut t = Template::new("t", TapeSpec::default());
        for id in ids {
            t.elements.push(Element {
                id: (*id).to_owned(),
                name: None,
                frame: Frame::new(0.0, 0.0, 1.0, 1.0),
                kind: ElementKind::Rect(RectProps::default()),
            });
        }
        t
    }

    fn run(t: &mut Template, sel: &[&str], action: EditAction) -> Vec<String> {
        let sel: Vec<String> = sel.iter().map(|s| (*s).to_owned()).collect();
        for c in reorder_commands(t, &sel, action) {
            c.apply(t).unwrap();
        }
        t.elements.iter().map(|e| e.id.clone()).collect()
    }

    #[test]
    fn reorder_groups() {
        let ids = ["a", "b", "c", "d"];
        assert_eq!(
            run(&mut template(&ids), &["a", "c"], EditAction::BringToFront),
            ["b", "d", "a", "c"]
        );
        assert_eq!(
            run(&mut template(&ids), &["b", "d"], EditAction::SendToBack),
            ["b", "d", "a", "c"]
        );
        assert_eq!(
            run(&mut template(&ids), &["a", "b"], EditAction::BringForward),
            ["c", "a", "b", "d"]
        );
        assert_eq!(
            run(&mut template(&ids), &["c", "d"], EditAction::SendBackward),
            ["a", "c", "d", "b"]
        );
        let t = template(&ids);
        assert!(reorder_commands(&t, &["d".to_owned()], EditAction::BringToFront).is_empty());
        assert!(reorder_commands(&t, &["d".to_owned()], EditAction::BringForward).is_empty());
    }

    #[test]
    fn rotation_swaps_about_centre() {
        let f = Frame::new(10.0, 2.0, 20.0, 6.0);
        let r = rotated(&f, true);
        assert_eq!(
            (r.x, r.y, r.w, r.h, r.rotation),
            (17.0, -5.0, 6.0, 20.0, Rotation::R90)
        );
        assert_eq!(rotated(&r, false), f);
        assert_eq!(rotated(&f, false).rotation, Rotation::R270);
    }
}
