//! Edit actions on the selection, shared by toolbar, inspector, outline,
//! context menus and keyboard: rotate, z-order, duplicate, clipboard,
//! delete, select all, group, ungroup and auto layout. Each action is one
//! undo step.

use eframe::egui::{self, Ui};
use egui_phosphor::regular as icon;
use serde_json::json;
use stripsmith_model::{
    Bounds, Command, ElementKind, ElementRef, Point, Rotation, Size, Template, ZPosition,
};

use crate::auto_layout;
use crate::clipboard;
use crate::properties::update;
use crate::state::{Editor, outermost, round_mm};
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
    /// Wraps the selected siblings in a frame without outline or auto
    /// layout.
    Group,
    /// Replaces the selected frames that hold children with their children.
    Ungroup,
    /// Wraps the selected siblings in auto-layout frames inferred from
    /// their positions.
    AutoLayout,
}

/// Reason [`EditAction::Group`] refuses a selection of elements in
/// different frames.
pub const GROUP_SIBLINGS_ONLY: &str = "Cannot group elements of different parents";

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
            EditAction::Group => ("Group selection", icon::BOUNDING_BOX, "Ctrl+G"),
            EditAction::Ungroup => ("Ungroup", icon::SELECTION_SLASH, "Ctrl+Shift+G"),
            EditAction::AutoLayout => ("Auto layout", icon::LAYOUT, "Shift+A"),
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
            EditAction::Group => siblings_of_selection(editor).is_ok(),
            EditAction::Ungroup => !selected_groups(editor).is_empty(),
            EditAction::AutoLayout => auto_layout::plan(editor).is_ok(),
            _ => !editor.selection.is_empty(),
        }
    }

    /// Returns why the action cannot run, for the hover text of its
    /// greyed-out menu entry; `None` when no reason beyond an empty
    /// selection applies.
    pub fn refusal(self, editor: &Editor) -> Option<String> {
        match self {
            EditAction::Group => siblings_of_selection(editor)
                .err()
                .flatten()
                .map(Into::into),
            EditAction::Ungroup if !editor.selection.is_empty() => {
                Some("No frame with children selected".into())
            }
            EditAction::AutoLayout => auto_layout::plan(editor).err(),
            _ => None,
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
        EditAction::Group => group(editor),
        EditAction::Ungroup => ungroup(editor),
        EditAction::AutoLayout => auto_layout::perform(editor),
        EditAction::SelectAll => {
            editor.selection = editor
                .template()
                .elements
                .iter()
                .map(|e| e.node.id.clone())
                .collect();
        }
    }
}

/// Returns the outermost selected elements when they share one parent.
/// Fails with `None` for an empty selection and with the reason for
/// elements of different parents.
pub fn siblings_of_selection(editor: &Editor) -> Result<Vec<String>, Option<&'static str>> {
    let t = editor.template();
    let ids = outermost(t, &editor.selection);
    let mut parents = ids.iter().map(|id| t.location(id).ok().map(|l| l.parent));
    let Some(first) = parents.next() else {
        return Err(None);
    };
    if parents.any(|p| p != first) {
        return Err(Some(GROUP_SIBLINGS_ONLY));
    }
    Ok(ids)
}

/// Returns the outermost selected frames with children in draw order.
/// Ungrouping an empty frame would delete it, so empty frames do not
/// count.
fn selected_groups(editor: &Editor) -> Vec<String> {
    let t = editor.template();
    outermost(t, &editor.selection)
        .into_iter()
        .filter(|id| {
            t.node(id)
                .is_some_and(|n| n.is_frame() && !n.children().is_empty())
        })
        .collect()
}

/// Wraps the selected siblings in a new frame and selects it.
fn group(editor: &mut Editor) {
    let ids = match siblings_of_selection(editor) {
        Ok(ids) => ids,
        Err(None) => return,
        Err(Some(reason)) => {
            editor.report(format!("[outline error]: {reason}"));
            return;
        }
    };
    // In an auto-layout parent the workspace places the grouped elements
    // where the shown row lays them out.
    let command = Command::GroupElements {
        ids,
        id: None,
        name: None,
        layout: None,
        placements: Vec::new(),
    };
    if let Some(new_ids) = editor.apply_ids(vec![command]) {
        editor.selection = new_ids;
    }
}

/// Ungroups the selected frames with children and selects their former
/// children along with the other selected elements.
fn ungroup(editor: &mut Editor) {
    let groups = selected_groups(editor);
    if groups.is_empty() {
        return;
    }
    let t = editor.template();
    let mut selection: Vec<String> = Vec::new();
    for id in outermost(t, &editor.selection) {
        match t.element(&id) {
            Some(e) if groups.contains(&id) => {
                selection.extend(e.children().iter().map(|c| c.id().to_owned()));
            }
            Some(_) => selection.push(id),
            None => {}
        }
    }
    let commands = groups
        .into_iter()
        // Children of an auto-layout frame get their shown place from the
        // workspace.
        .map(|id| Command::Ungroup {
            id,
            placements: Vec::new(),
        })
        .collect();
    if editor.apply(commands) {
        editor.selection = selection;
    }
}

/// Returns whether content of `kind` rotates: frames and lines do not.
pub fn rotates(kind: &ElementKind) -> bool {
    matches!(
        kind,
        ElementKind::Text(_) | ElementKind::Barcode(_) | ElementKind::Qr(_) | ElementKind::Image(_)
    )
}

/// Returns `r` turned on by 90°.
pub fn turned(r: Rotation, clockwise: bool) -> Rotation {
    let order = [Rotation::R0, Rotation::R90, Rotation::R180, Rotation::R270];
    let i = order.iter().position(|o| *o == r).unwrap_or(0);
    order[if clockwise { (i + 1) % 4 } else { (i + 3) % 4 }]
}

/// Returns the commands that turn `e` by 90° about the centre of its box
/// `shown`: the content turns and the size rules swap axes, so the content
/// keeps its size. A free element moves so the centre stays.
pub fn rotate_commands(e: ElementRef<'_>, shown: Option<Bounds>, clockwise: bool) -> Vec<Command> {
    let id = e.id();
    let next = turned(e.node().rotation(), clockwise);
    let mut out = vec![update(id, "rotation", json!(next.degrees()))];
    let size = e.size();
    let swapped = Size {
        width: size.height,
        height: size.width,
    };
    if swapped != size {
        out.push(Command::SetSize {
            id: id.to_owned(),
            size: swapped,
        });
    }
    if let (Some(p), Some(b)) = (e.position(), shown) {
        let d = (b.width - b.height) / 2.0;
        let moved = Point::new(round_mm(p.x + d), round_mm(p.y - d));
        if moved != p {
            out.push(Command::SetPosition {
                id: id.to_owned(),
                position: moved,
            });
        }
    }
    out
}

fn rotate(editor: &mut Editor, clockwise: bool) {
    let t = editor.template();
    let commands = editor
        .selection
        .iter()
        .filter_map(|id| t.element(id))
        // Frames and lines have no rotation; a frame's children do not
        // turn with it.
        .filter(|e| rotates(e.kind()))
        .flat_map(|e| rotate_commands(e, editor.bounds(e.id()), clockwise))
        .collect();
    editor.apply(commands);
}

fn duplicate(editor: &mut Editor) {
    // Highest first: each copy lands directly above its original, which
    // shifts the indices of everything above it.
    let t = editor.template();
    let mut ids = outermost(t, &editor.selection);
    ids.sort_by_key(|id| std::cmp::Reverse(t.element_index(id).unwrap_or(0)));
    let commands = ids
        .into_iter()
        .map(|id| Command::DuplicateElement {
            id,
            new_id: None,
            dx: COPY_OFFSET_MM,
            dy: COPY_OFFSET_MM,
        })
        .collect();
    if let Some(new_ids) = editor.apply_ids(commands) {
        editor.selection = new_ids;
    }
}

/// Returns the reorder commands that move the selected elements as a
/// group among their siblings, per parent; empty when the order would not
/// change.
pub fn reorder_commands(t: &Template, selection: &[String], action: EditAction) -> Vec<Command> {
    let mut parents: Vec<Option<String>> = Vec::new();
    for id in selection {
        if let Ok(loc) = t.location(id)
            && !parents.contains(&loc.parent)
        {
            parents.push(loc.parent);
        }
    }
    let mut commands = Vec::new();
    for parent in parents {
        if let Ok(siblings) = t.children(parent.as_deref()) {
            let order = siblings.iter().map(|e| e.id()).collect();
            reorder_siblings(order, selection, action, &mut commands);
        }
    }
    commands
}

/// Appends the reorder commands of `action` within one sibling list in
/// z-order.
fn reorder_siblings(
    mut order: Vec<&str>,
    selection: &[String],
    action: EditAction,
    commands: &mut Vec<Command>,
) {
    let selected = |id: &str| selection.iter().any(|s| s == id);
    let n = order.len();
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
    let groups: [&[EditAction]; 5] = [
        &[
            EditAction::Cut,
            EditAction::Copy,
            EditAction::Paste,
            EditAction::Duplicate,
            EditAction::Delete,
        ],
        &[EditAction::RotateLeft, EditAction::RotateRight],
        &[
            EditAction::Group,
            EditAction::Ungroup,
            EditAction::AutoLayout,
        ],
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
            if menu_entry(ui, editor, action) {
                chosen = Some(action);
            }
        }
    }
    chosen
}

/// Shows `action` as a context menu entry with its shortcut, greyed out
/// with the reason on hover when it cannot run; returns whether it was
/// chosen and closes the menu then. Hovering the auto layout entry
/// previews its groups on the canvas.
pub fn menu_entry(ui: &mut Ui, editor: &Editor, action: EditAction) -> bool {
    let (label, glyph, keys) = action.describe();
    let button = egui::Button::new(format!("{glyph}  {label}")).shortcut_text(keys);
    let enabled = action.enabled(editor);
    let mut response = ui.add_enabled(enabled, button);
    if enabled && action == EditAction::AutoLayout && response.hovered() {
        auto_layout::mark_hovered(ui.ctx());
    }
    if let Some(reason) = action.refusal(editor) {
        response = response.on_disabled_hover_text(reason);
    }
    let clicked = response.clicked();
    if clicked {
        ui.close();
    }
    clicked
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::test_tree::{free, group, rect};
    use stripsmith_model::{FontSize, FreeRule, Point, SizeRule, TextProps};

    fn template(ids: &[&str]) -> Template {
        let mut t = crate::test_tree::template(12.0);
        for id in ids {
            t.elements.push(rect(id, [0.0, 0.0, 1.0, 1.0]));
        }
        t
    }

    fn run(t: &mut Template, sel: &[&str], action: EditAction) -> Vec<String> {
        let sel: Vec<String> = sel.iter().map(|s| (*s).to_owned()).collect();
        for c in reorder_commands(t, &sel, action) {
            c.apply(t).unwrap();
        }
        t.elements.iter().map(|e| e.node.id.clone()).collect()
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

    /// Children reorder among their siblings, each list on its own.
    #[test]
    fn reorder_within_parents() {
        let mut t = template(&["a", "b"]);
        let g = group(
            "g",
            [0.0, 0.0, 5.0, 5.0],
            template(&["c", "d", "e"]).elements,
        );
        t.elements.push(g);
        let sel = ["a".to_owned(), "c".to_owned()];
        for c in reorder_commands(&t, &sel, EditAction::BringToFront) {
            c.apply(&mut t).unwrap();
        }
        let top: Vec<&str> = t.elements.iter().map(|e| e.node.id.as_str()).collect();
        assert_eq!(top, ["b", "g", "a"]);
        let inner: Vec<&str> = t.elements[1]
            .node
            .children()
            .iter()
            .map(|e| e.id())
            .collect();
        assert_eq!(inner, ["d", "e", "c"]);
    }

    #[test]
    fn rotation_swaps_about_centre() {
        let mut t = crate::test_tree::template(12.0);
        let mut text = free(
            "text-1",
            [10.0, 2.0, 20.0, 6.0],
            ElementKind::Text(TextProps {
                size: FontSize::Fixed(10.0),
                ..TextProps::default()
            }),
        );
        text.size.height = FreeRule::hug();
        t.elements.push(text);
        let shown = Bounds::new(10.0, 2.0, 20.0, 6.0);
        let e = t.element("text-1").unwrap();
        for c in rotate_commands(e, Some(shown), true) {
            c.apply(&mut t).unwrap();
        }
        let e = t.element("text-1").unwrap();
        assert_eq!(e.node().rotation(), Rotation::R90);
        assert_eq!(e.position(), Some(Point::new(17.0, -5.0)));
        assert_eq!(e.size_rule(stripsmith_model::Axis::X), SizeRule::hug());
        assert_eq!(
            e.size_rule(stripsmith_model::Axis::Y),
            SizeRule::Fixed(20.0)
        );
        assert_eq!(turned(Rotation::R0, false), Rotation::R270);
    }
}
