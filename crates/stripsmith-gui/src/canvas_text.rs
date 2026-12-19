//! On-canvas editing of a text element's content.
//!
//! A double-click on a selected (or top-level) text, or Enter with one
//! text selected, opens a multi-line field below the element's box. The
//! label re-renders live with the typed content (see [`crate::live`]);
//! the document changes once, when the session commits, as one undo step
//! labelled [`EDIT_TEXT_LABEL`]. Enter and a click outside commit,
//! Shift+Enter inserts a line break, Esc restores the original content.

use eframe::egui::{
    self, Area, Event, Frame, Id, Key, KeyboardShortcut, Modifiers, Order, Rect, TextEdit, Ui, pos2,
};
use stripsmith_model::{Command, ElementKind, Template};

use crate::canvas;
use crate::live;
use crate::mapping::Mapping;
use crate::properties;
use crate::state::Editor;

/// Undo label of a committed session.
pub const EDIT_TEXT_LABEL: &str = "Edit text";
/// Accessible label of the field.
pub const FIELD_LABEL: &str = "Text content";
/// Narrowest field, points; small boxes still get room to type.
const MIN_WIDTH: f32 = 160.0;
/// Space between the element's box and the field, and between the field
/// and the canvas edge, points.
const GAP: f32 = 4.0;

fn field_id() -> Id {
    Id::unique("canvas-text-field")
}

/// Text editing session on the canvas.
#[derive(Debug, Clone, PartialEq)]
pub struct TextSession {
    /// Edited text element.
    pub id: String,
    /// Content when the session opened; Esc restores it.
    pub original: String,
    /// Content as typed.
    pub text: String,
    /// Document revision when the session opened; another revision means
    /// a change from outside (MCP, undo) ended it.
    revision: u64,
    /// Pass the session opened in. egui reports a focus loss of the
    /// previous session's field for up to two passes; on the opening
    /// pass it would end the new session at once.
    opened: u64,
}

impl TextSession {
    /// Returns the command that sets the typed content.
    fn command(&self) -> Command {
        properties::update(&self.id, "content", &self.text)
    }
}

/// Returns the content of text element `id`.
fn content_of(t: &Template, id: &str) -> Option<String> {
    match &t.node(id)?.kind {
        ElementKind::Text(p) => Some(p.content.clone()),
        _ => None,
    }
}

/// Returns whether `id` is a text element.
pub fn is_text(t: &Template, id: &str) -> bool {
    content_of(t, id).is_some()
}

/// Opens a session on text element `id`; its field shows with all content
/// selected. Ends a session in progress first.
pub fn open(ctx: &egui::Context, editor: &mut Editor, id: &str) {
    commit(editor);
    let Some(content) = content_of(editor.template(), id) else {
        return;
    };
    // A fresh state drops the field's undo history of earlier sessions.
    egui::text_edit::TextEditState::default().store(ctx, field_id());
    editor.live.discard();
    editor.canvas.start_text(TextSession {
        id: id.to_owned(),
        original: content.clone(),
        text: content,
        revision: editor.info().revision,
        opened: ctx.cumulative_pass_nr(),
    });
}

/// Ends the session: applies the typed content as one undo step when it
/// differs from the original and the element still exists.
pub fn commit(editor: &mut Editor) {
    let Some(session) = editor.canvas.take_text() else {
        return;
    };
    if session.text != session.original && is_text(editor.template(), &session.id) {
        let before = editor.info().revision;
        editor.apply_labelled(EDIT_TEXT_LABEL, vec![session.command()]);
        editor.live.settle(before, editor.info().revision);
    } else {
        editor.live.discard();
    }
}

/// Ends the session without changing the document.
pub fn cancel(editor: &mut Editor) {
    if editor.canvas.take_text().is_some() {
        editor.live.discard();
    }
}

/// Ends the session when the document changed from outside since it
/// opened: commits the typed text while the element exists, else drops
/// it. Then handles Enter (commit) and Esc (cancel) and removes them
/// from the input, so the canvas keys do not act on them as well. Runs
/// before the canvas reads its input.
pub fn before_input(ui: &Ui, editor: &mut Editor) {
    let Some(session) = editor.canvas.text() else {
        return;
    };
    if session.revision != editor.info().revision {
        commit(editor);
        return;
    }
    let (enter, escape) = ui.input_mut(|i| {
        let mut enter = false;
        let mut escape = false;
        i.events.retain(|e| match e {
            Event::Key {
                key: Key::Enter,
                pressed,
                modifiers,
                ..
            } if !modifiers.shift => {
                enter |= *pressed;
                false
            }
            Event::Key {
                key: Key::Escape,
                pressed,
                ..
            } => {
                escape |= *pressed;
                false
            }
            _ => true,
        });
        (enter, escape)
    });
    if escape {
        cancel(editor);
    } else if enter {
        commit(editor);
    }
}

/// Shows the field of the session in progress below the element's box,
/// kept inside `canvas`, and re-renders the label live with its content.
pub fn show(ui: &Ui, mapping: &Mapping, editor: &mut Editor, canvas: Rect) {
    let Some((id, opened)) = editor.canvas.text().map(|s| (s.id.clone(), s.opened)) else {
        return;
    };
    // Without a box (failed render of a hug element) the field has no
    // place; what was typed so far is kept.
    let Some(bounds) = canvas::painted_bounds(editor, &id) else {
        commit(editor);
        return;
    };
    // Rotated content keeps an axis-aligned box: the field anchors to it
    // and stays unrotated.
    let r = mapping.bounds_rect(&bounds);
    let room = (canvas.width() - 2.0 * GAP).max(0.0);
    let width = r.width().max(MIN_WIDTH).min(room);
    let ctx = ui.ctx().clone();
    let field = field_id();
    let Some(session) = editor.canvas.text_mut() else {
        return;
    };
    let response = Area::new(Id::unique("canvas-text-area"))
        .order(Order::Foreground)
        .fixed_pos(pos2(r.left(), r.bottom() + GAP))
        .constrain_to(canvas.shrink(GAP))
        .show(&ctx, |ui| {
            Frame::popup(ui.style())
                .inner_margin(2)
                .show(ui, |ui| {
                    ui.add(
                        TextEdit::multiline(&mut session.text)
                            .id(field)
                            .desired_width(width)
                            .desired_rows(1)
                            .return_key(KeyboardShortcut::new(Modifiers::SHIFT, Key::Enter)),
                    )
                })
                .inner
        })
        .inner;
    ctx.accesskit_node_builder(response.id, |n| n.set_label(FIELD_LABEL));
    if response.lost_focus() && ctx.cumulative_pass_nr() != opened {
        commit(editor);
        return;
    }
    if !response.has_focus() {
        // Requested after the field's interaction: a request before it
        // would end with the opening click's release, which egui counts
        // as a click elsewhere. An unfocused field drops its selection, so
        // the select-all is stored with the request.
        let mut state = egui::text_edit::TextEditState::load(&ctx, field).unwrap_or_default();
        let all = editor.canvas.text().map_or("", |s| s.text.as_str());
        state
            .cursor
            .set_char_range(Some(egui::text::CCursorRange::select_all_str(all)));
        state.store(&ctx, field);
        ctx.memory_mut(|m| m.request_focus(field));
    }
    if response.changed()
        && let Some(command) = editor.canvas.text().map(TextSession::command)
    {
        live::update(&ctx, editor, &[command]);
    }
}
