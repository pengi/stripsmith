//! Fields panel of the template: a table with a row per field, the detail
//! strip of the selected row, and renaming a field together with the
//! placeholders that use it. A row dragged onto the label adds a text
//! bound to its field ([`crate::field_drag`]).

use eframe::egui::{
    self, Checkbox, Id, Label, Modal, Rect, RichText, ScrollArea, Sense, TextEdit, Ui, Vec2,
    WidgetInfo, pos2, vec2,
};
use egui_phosphor::regular as icon;
use serde_json::{Map, Value};
use stripsmith_app::field_renames;
use stripsmith_model::{Command, Field, Template, WhenMissing, element_placeholders};

use crate::field_drag::FieldDrag;
use crate::files;
use crate::inspector::{self, Form, grid, row_label};
use crate::outline;
use crate::state::Editor;
use crate::theme;

/// Field rename waiting for the answer whether placeholders follow.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RenamePrompt {
    pub old: String,
    pub new: String,
    /// Ids of elements whose placeholders use the old name.
    pub elements: Vec<String>,
}

/// Returns ids of elements whose template strings reference `name`.
/// Elements with invalid placeholder syntax count as not using it.
pub fn elements_using(t: &Template, name: &str) -> Vec<String> {
    t.walk()
        .filter(|n| element_placeholders(n.element.node()).is_ok_and(|names| names.contains(name)))
        .map(|n| n.element.id().to_owned())
        .collect()
}

/// Returns the prompt for a field rename command whose old name is in
/// use; `None` for other commands, which apply directly.
pub(crate) fn rename_prompt(cmd: &Command, t: &Template) -> Option<RenamePrompt> {
    let Command::UpdateField { name, properties } = cmd else {
        return None;
    };
    let Some(Value::String(new)) = properties.get("name") else {
        return None;
    };
    if properties.len() != 1 || new == name {
        return None;
    }
    let elements = elements_using(t, name);
    (!elements.is_empty()).then(|| RenamePrompt {
        old: name.clone(),
        new: new.clone(),
        elements,
    })
}

/// Points `cmd` at the new name of a field in `renames`, pairs of old and
/// new name. A click that ends a name edit also records a command, which
/// applies after the rename but carries the old name.
pub(crate) fn follow_renames(cmd: &mut Command, renames: &[(String, String)]) {
    if let Command::UpdateField { name, .. } | Command::RemoveField { name } = cmd
        && let Some((_, new)) = renames.iter().find(|(old, _)| old == name)
    {
        name.clone_from(new);
    }
}

fn field_update(name: &str, key: &str, value: Value) -> Command {
    let mut properties = Map::new();
    properties.insert(key.to_owned(), value);
    Command::UpdateField {
        name: name.to_owned(),
        properties,
    }
}

fn when_missing_value(when_missing: &WhenMissing) -> Value {
    serde_json::to_value(when_missing).expect("when_missing serializes")
}

/// Returns the commands renaming field `old` to `new`; with `placeholders`
/// also the element updates that rewrite `{{ old }}` to `{{ new }}`.
/// Applied together they form one undo step.
pub fn rename_commands(t: &Template, old: &str, new: &str, placeholders: bool) -> Vec<Command> {
    let mut commands = vec![field_update(old, "name", Value::String(new.to_owned()))];
    if !placeholders {
        return commands;
    }
    for e in t.walk().map(|n| n.element) {
        let mut properties = Map::new();
        for (key, source) in e.kind().template_strings() {
            let renamed = rename_placeholder(source, old, new);
            if renamed != source {
                properties.insert(key.to_owned(), Value::String(renamed));
            }
        }
        if !properties.is_empty() {
            commands.push(Command::UpdateElement {
                id: e.id().to_owned(),
                properties,
            });
        }
    }
    commands
}

/// Returns `source` with every variable `old` inside `{{ }}` and `{% %}`
/// renamed to `new`. String literals, attributes (`x.old`) and filter
/// names (`| old`) stay.
pub fn rename_placeholder(source: &str, old: &str, new: &str) -> String {
    let mut out = String::with_capacity(source.len());
    let mut rest = source;
    loop {
        let open = [rest.find("{{"), rest.find("{%")]
            .into_iter()
            .flatten()
            .min();
        let Some(i) = open else {
            out.push_str(rest);
            return out;
        };
        let close = if rest[i..].starts_with("{{") {
            "}}"
        } else {
            "%}"
        };
        out.push_str(&rest[..i + 2]);
        let body = &rest[i + 2..];
        let Some(j) = body.find(close) else {
            out.push_str(body);
            return out;
        };
        out.push_str(&rename_in_expression(&body[..j], old, new));
        out.push_str(close);
        rest = &body[j + 2..];
    }
}

fn rename_in_expression(expr: &str, old: &str, new: &str) -> String {
    let mut out = String::with_capacity(expr.len());
    let mut quote: Option<char> = None;
    // Last non-space character outside identifiers.
    let mut prev = ' ';
    let mut chars = expr.char_indices().peekable();
    while let Some((i, c)) = chars.next() {
        if let Some(q) = quote {
            out.push(c);
            if c == q {
                quote = None;
            } else if c == '\\'
                && let Some((_, esc)) = chars.next()
            {
                out.push(esc);
            }
            continue;
        }
        if c == '"' || c == '\'' {
            quote = Some(c);
            out.push(c);
            prev = c;
            continue;
        }
        if c.is_ascii_alphabetic() || c == '_' {
            let mut end = i + c.len_utf8();
            while let Some(&(j, d)) = chars.peek() {
                if d.is_ascii_alphanumeric() || d == '_' {
                    end = j + d.len_utf8();
                    chars.next();
                } else {
                    break;
                }
            }
            let ident = &expr[i..end];
            if ident == old && prev != '.' && prev != '|' {
                out.push_str(new);
            } else {
                out.push_str(ident);
            }
            prev = 'a';
            continue;
        }
        if c.is_ascii_digit() {
            prev = 'a';
        } else if !c.is_whitespace() {
            prev = c;
        }
        out.push(c);
    }
    out
}

/// Returns a field name `field_<n>` not in use.
fn unused_name(t: &Template) -> String {
    (1..)
        .map(|n| format!("field_{n}"))
        .find(|n| t.field(n).is_none())
        .unwrap_or_default()
}

/// Row of the Fields table the user works on, by field name. A name the
/// template no longer has stands for no row; [`FieldRow::prune`] drops it
/// after each change.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub enum FieldRow {
    #[default]
    None,
    /// The row is selected; the detail strip edits its field.
    Selected(String),
}

impl FieldRow {
    /// Returns the name of the selected field.
    pub fn name(&self) -> Option<&str> {
        match self {
            FieldRow::None => None,
            FieldRow::Selected(name) => Some(name),
        }
    }

    /// Follows the rename of field `old` to `new`.
    pub fn follow_rename(&mut self, old: &str, new: &str) {
        if self.name() == Some(old) {
            *self = FieldRow::Selected(new.to_owned());
        }
    }

    /// Drops the selection of a field `t` does not have.
    pub fn prune(&mut self, t: &Template) {
        if self.name().is_some_and(|n| t.field(n).is_none()) {
            *self = FieldRow::None;
        }
    }
}

/// Height of a table row without its description note, points.
const ROW_HEIGHT: f32 = 28.0;
/// Height the description note adds to its row, points.
const NOTE_HEIGHT: f32 = 16.0;
/// Height of the table's column titles, points.
const HEADER_HEIGHT: f32 = 20.0;
/// Space between columns, points.
const GAP: f32 = 4.0;
/// Width of the drag handle, points.
const HANDLE_WIDTH: f32 = 16.0;
/// Width of the required column, which holds its title, points.
const REQUIRED_WIDTH: f32 = 62.0;
/// Height of the field name line of the detail strip, points.
const DETAIL_TITLE_HEIGHT: f32 = 40.0;
/// Height of one input line of the detail strip, points.
const DETAIL_LINE_HEIGHT: f32 = 32.0;
/// Height of the detail strip, points: the title, two inputs and a gap
/// to the footer's line. It stays the same with and without a selection,
/// so the table keeps its place.
const DETAIL_HEIGHT: f32 = DETAIL_TITLE_HEIGHT + 2.0 * DETAIL_LINE_HEIGHT + 8.0;
/// Height of the footer with the add and remove buttons, points.
const FOOTER_HEIGHT: f32 = theme::ICON_BUTTON + 6.0;

const EMPTY_HINT: &str =
    "No fields. Placeholders such as {{ name }} take their values from fields.";
const DEFAULT_HOVER: &str = "Empty means no default";
/// Keys of the detail strip's inputs, each paired with the field name.
const DEFAULT_KEY: &str = "field-default";
const DESCRIPTION_KEY: &str = "field-description";

/// Horizontal extents of a row's cells.
struct Cells {
    handle: egui::Rangef,
    name: egui::Rangef,
    required: egui::Rangef,
}

impl Cells {
    /// Lays out the cells of `row`; the name takes the rest of the width.
    fn new(row: Rect) -> Self {
        let left = row.left() + GAP / 2.0;
        let right = row.right() - GAP / 2.0;
        let handle = egui::Rangef::new(left, left + HANDLE_WIDTH);
        let required = egui::Rangef::new(right - REQUIRED_WIDTH, right);
        let name_left = handle.max + GAP / 2.0;
        Cells {
            handle,
            name: egui::Rangef::new(name_left, (required.min - GAP).max(name_left)),
            required,
        }
    }
}

/// Shows the Fields panel: a table with a row per field in template
/// order, the detail strip of the selected field and the footer with the
/// add and remove buttons.
pub fn show_panel(ui: &mut Ui, editor: &mut Editor) {
    let before = editor.template().fields.clone();
    inspector::form_pass(ui, editor, fields_table);
    // The ids of the detail inputs contain the field name. A click from the
    // name field into one of them applies the rename, so the focus has to
    // move to the input's new id.
    let focused = ui.memory(|m| m.focused());
    for (old, new) in field_renames(&before, &editor.template().fields) {
        for key in [DEFAULT_KEY, DESCRIPTION_KEY] {
            if focused == Some(Form::key_id((key, old.as_str()))) {
                ui.memory_mut(|m| m.request_focus(Form::key_id((key, new.as_str()))));
            }
        }
    }
}

fn fields_table(ui: &mut Ui, form: &mut Form<'_>, t: &Template) {
    // Fixed child rects keep the footer at the bottom of the panel.
    let rect = ui.available_rect_before_wrap();
    ui.allocate_rect(rect, Sense::hover());
    let footer_top = (rect.bottom() - FOOTER_HEIGHT).max(rect.top());
    let detail_top = if t.fields.is_empty() {
        footer_top
    } else {
        (footer_top - DETAIL_HEIGHT).max(rect.top())
    };
    let table = Rect::from_x_y_ranges(rect.x_range(), rect.top()..=detail_top);
    let detail = Rect::from_x_y_ranges(rect.x_range(), detail_top..=footer_top);
    let footer_rect = Rect::from_x_y_ranges(rect.x_range(), footer_top..=rect.bottom());
    let child = |ui: &mut Ui, r: Rect| {
        let mut child = ui.new_child(
            egui::UiBuilder::new()
                .max_rect(r)
                .layout(egui::Layout::top_down(egui::Align::Min)),
        );
        child.set_clip_rect(r.intersect(ui.clip_rect()));
        child
    };
    if t.fields.is_empty() {
        let mut ui = child(ui, table);
        ui.add_space(4.0);
        ui.label(
            RichText::new(EMPTY_HINT)
                .color(theme::current(&ui).text_weak)
                .small(),
        );
    } else {
        table_rows(&mut child(ui, table), form, t);
        detail_strip(&mut child(ui, detail), form, t);
    }
    footer(&mut child(ui, footer_rect), form, t);
}

fn table_rows(ui: &mut Ui, form: &mut Form<'_>, t: &Template) {
    let p = theme::current(ui);
    let (header, _) =
        ui.allocate_exact_size(vec2(ui.available_width(), HEADER_HEIGHT), Sense::hover());
    let cells = Cells::new(header);
    let title = |x: f32, align: egui::Align2, text: &str| {
        ui.painter().text(
            pos2(x, header.center().y),
            align,
            text,
            egui::FontId::new(11.0, theme::semibold()),
            p.text_weak,
        );
    };
    title(cells.name.min, egui::Align2::LEFT_CENTER, "FIELD");
    title(
        cells.required.center(),
        egui::Align2::CENTER_CENTER,
        "REQUIRED",
    );
    ScrollArea::vertical()
        .id_salt("fields-table")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for f in &t.fields {
                field_row(ui, form, t, f);
            }
            // A click below the rows clears the selection.
            let height = ui.available_height().max(ROW_HEIGHT);
            let (_, rest) =
                ui.allocate_exact_size(vec2(ui.available_width(), height), Sense::click());
            if rest.clicked() {
                form.state.field_row = FieldRow::None;
            }
        });
}

/// Returns "unused", "1 element" or "`n` elements" for a use count.
fn uses_text(uses: usize) -> String {
    match uses {
        0 => "unused".to_owned(),
        1 => "1 element".to_owned(),
        n => format!("{n} elements"),
    }
}

fn placeholder(name: &str) -> String {
    format!("{{{{ {name} }}}}")
}

/// Shows the row of field `f`: the drag handle, the name input, the
/// required checkbox, and below them the description as a note.
fn field_row(ui: &mut Ui, form: &mut Form<'_>, t: &Template, f: &Field) {
    let p = theme::current(ui);
    let name = f.name.as_str();
    let note = f.description.trim();
    let note_height = if note.is_empty() { 0.0 } else { NOTE_HEIGHT };
    let size = vec2(ui.available_width(), ROW_HEIGHT + note_height);
    let (rect, _) = ui.allocate_exact_size(size, Sense::hover());
    let response = ui.interact(
        rect,
        ui.scope_id().with(("field-row", name)),
        Sense::click_and_drag(),
    );
    let selected = form.state.field_row.name() == Some(name);
    response.widget_info(|| WidgetInfo::selected(egui::Role::Button, true, selected, name));
    let used = uses_text(elements_using(t, name).len());
    ui.ctx()
        .accesskit_node_builder(response.id, |n| n.set_description(used));
    let dragging = egui::DragAndDrop::has_any_payload(ui.ctx());
    outline::paint_background(ui, rect, &p, selected, response.hovered() && !dragging);
    // Past the drag threshold a press becomes a drag of the field onto
    // the canvas.
    response.dnd_set_drag_payload(FieldDrag {
        field: name.to_owned(),
    });

    let cells = Cells::new(rect);
    let line = egui::Rangef::new(rect.top(), rect.top() + ROW_HEIGHT);
    let handle = Rect::from_x_y_ranges(cells.handle, line);
    ui.painter().text(
        handle.center(),
        egui::Align2::CENTER_CENTER,
        icon::DOTS_SIX_VERTICAL,
        egui::FontId::proportional(14.0),
        p.text_weak,
    );
    let mut select = response.clicked() || response.drag_started();
    if !dragging && response.hover_pos().is_some_and(|pos| handle.contains(pos)) {
        ui.ctx().set_cursor_icon(egui::CursorIcon::Grab);
        response.on_hover_text("Drag onto the label to add a text with this field");
    }

    let name_rect = Rect::from_x_y_ranges(cells.name, line);
    let r = name_input(&mut cell_ui(ui, name_rect), form, name);
    select |= r.gained_focus() || r.clicked();
    let required_rect = Rect::from_center_size(
        pos2(cells.required.center(), line.center()),
        Vec2::splat(ui.spacing().interact_size.y),
    );
    select |= required_checkbox(&mut cell_ui(ui, required_rect), form, f).clicked();
    if !note.is_empty() {
        let note_rect = Rect::from_min_max(
            // The name input ends above the line's bottom edge.
            pos2(cells.name.min, line.max - 1.0),
            pos2(cells.required.max, rect.bottom() - 3.0),
        );
        // A truncated label shows its full text on hover.
        cell_ui(ui, note_rect).add(
            Label::new(RichText::new(note).small().color(p.text_weak))
                .selectable(false)
                .truncate(),
        );
    }
    if select {
        form.state.field_row = FieldRow::Selected(name.to_owned());
    }
}

/// Returns a child of `ui` that lays out one cell at `rect`, centred
/// vertically.
fn cell_ui(ui: &mut Ui, rect: Rect) -> Ui {
    ui.new_child(
        egui::UiBuilder::new()
            .max_rect(rect)
            .layout(egui::Layout::left_to_right(egui::Align::Center)),
    )
}

/// Shows the name input of field `name`. Enter or a click elsewhere ends
/// the edit and the panel applies the rename like any buffered edit, with
/// the placeholder prompt; Esc cancels.
fn name_input(ui: &mut Ui, form: &mut Form<'_>, name: &str) -> egui::Response {
    let key = ("field-name", name);
    let r = form.text(ui, key, name, false, |s| {
        field_update(name, "name", Value::String(s.trim().to_owned()))
    });
    ui.ctx()
        .accesskit_node_builder(r.id, |n| n.set_label(format!("Name of `{name}`")));
    // egui takes the focus on Esc but leaves the key, which the canvas
    // would read to clear the selection.
    if r.lost_focus() && ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
        form.state.discard(Form::key_id(key));
    }
    r
}

/// Shows the default value input of `f`; empty means no default. A
/// required field has no default, so its input is disabled.
fn default_input(ui: &mut Ui, form: &mut Form<'_>, f: &Field) {
    let name = f.name.as_str();
    let key = (DEFAULT_KEY, name);
    let r = if f.when_missing == WhenMissing::Required {
        ui.add_enabled(
            false,
            TextEdit::singleline(&mut "")
                .id(Form::key_id(key))
                .hint_text("None: required")
                .desired_width(f32::INFINITY),
        )
        .on_disabled_hover_text("A required field has no default")
    } else {
        form.text(ui, key, f.default_value().unwrap_or(""), false, |s| {
            let when_missing = if s.is_empty() {
                WhenMissing::Empty
            } else {
                WhenMissing::Default(s)
            };
            field_update(name, "when_missing", when_missing_value(&when_missing))
        })
        .on_hover_text(DEFAULT_HOVER)
    };
    ui.ctx()
        .accesskit_node_builder(r.id, |n| n.set_label(format!("Default of `{name}`")));
}

/// Shows the required checkbox of `f`. A default fills every missing
/// value, so the checkbox of a field with one is disabled.
fn required_checkbox(ui: &mut Ui, form: &mut Form<'_>, f: &Field) -> egui::Response {
    let mut required = f.when_missing == WhenMissing::Required;
    let r = ui
        .add_enabled(
            f.default_value().is_none(),
            Checkbox::without_text(&mut required),
        )
        .on_hover_text("Printing fails without a value")
        .on_disabled_hover_text("A field with a default cannot be required");
    ui.ctx()
        .accesskit_node_builder(r.id, |n| n.set_label(format!("Required `{}`", f.name)));
    if r.changed() {
        let when_missing = if required {
            WhenMissing::Required
        } else {
            WhenMissing::Empty
        };
        form.immediate.push(field_update(
            &f.name,
            "when_missing",
            when_missing_value(&when_missing),
        ));
    }
    r
}

/// Shows the placeholder, use count, default and description of the
/// selected field; a hint without a selection.
fn detail_strip(ui: &mut Ui, form: &mut Form<'_>, t: &Template) {
    let p = theme::current(ui);
    let top = ui.max_rect().top();
    ui.painter().hline(
        ui.max_rect().x_range(),
        top + 0.5,
        egui::Stroke::new(1.0, p.border),
    );
    ui.add_space(8.0);
    let Some(f) = form.state.field_row.name().and_then(|n| t.field(n)) else {
        ui.label(
            RichText::new("Select a field to edit its default and description")
                .color(p.text_weak)
                .small(),
        );
        return;
    };
    let name = f.name.as_str();
    ui.horizontal(|ui| {
        let uses = RichText::new(uses_text(elements_using(t, name).len()))
            .small()
            .color(p.text_weak);
        let uses_width = egui::WidgetText::from(uses.clone())
            .into_galley(
                ui,
                Some(egui::TextWrapMode::Extend),
                f32::INFINITY,
                egui::TextStyle::Small,
            )
            .size()
            .x;
        // The use count keeps its room; a long name ends with an ellipsis.
        ui.scope(|ui| {
            ui.set_max_width(ui.available_width() - uses_width - ui.spacing().item_spacing.x);
            ui.add(
                Label::new(RichText::new(placeholder(name)).monospace().color(p.accent)).truncate(),
            );
        });
        ui.label(uses);
    });
    ui.add_space(4.0);
    grid("field-detail").show(ui, |ui| {
        row_label(ui, "Default");
        default_input(ui, form, f);
        ui.end_row();
        let label = row_label(ui, "Description");
        form.text(ui, (DESCRIPTION_KEY, name), &f.description, false, |s| {
            field_update(name, "description", Value::String(s))
        })
        .labelled_by(label);
        ui.end_row();
    });
}

/// Shows the add and remove buttons under the table.
fn footer(ui: &mut Ui, form: &mut Form<'_>, t: &Template) {
    let p = theme::current(ui);
    let rect = ui.max_rect();
    ui.painter().hline(
        rect.x_range(),
        rect.top() + 0.5,
        egui::Stroke::new(1.0, p.border),
    );
    ui.add_space(5.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        if ui
            .add(theme::IconButton::new(icon::PLUS, "Add field"))
            .clicked()
        {
            let name = unused_name(t);
            form.state.field_row = FieldRow::Selected(name.clone());
            form.immediate.push(Command::AddField {
                field: Field {
                    when_missing: WhenMissing::Empty,
                    ..Field::new(name)
                },
                index: None,
            });
        }
        let selected = form.state.field_row.name().and_then(|n| t.field(n));
        let tip = match selected {
            Some(f) => format!("Remove field `{}`", f.name),
            None => "Remove selected field".to_owned(),
        };
        let remove = ui.add_enabled(
            selected.is_some(),
            theme::IconButton::new(icon::TRASH, &tip),
        );
        if remove.clicked()
            && let Some(f) = selected
        {
            form.immediate.push(Command::RemoveField {
                name: f.name.clone(),
            });
        }
    });
}

/// Shows the placeholder question of a pending field rename.
pub fn show_rename_prompt(ctx: &egui::Context, editor: &mut Editor) {
    let Some(prompt) = editor.inspector.rename.clone() else {
        return;
    };
    // The click on the remove button that ends a name edit removes the field.
    if editor.template().field(&prompt.old).is_none() {
        editor.inspector.rename = None;
        return;
    }
    let mut choice = None;
    let modal = Modal::new(Id::unique("rename-field-prompt"))
        .frame(files::dialog_frame(ctx))
        .show(ctx, |ui| {
            ui.set_width(380.0);
            ui.heading(format!("Rename field “{}”", prompt.old));
            ui.add_space(6.0);
            let n = prompt.elements.len();
            ui.label(format!(
                "{n} element{} use{} {{{{ {} }}}}. Update {} to {{{{ {} }}}}?",
                if n == 1 { "" } else { "s" },
                if n == 1 { "s" } else { "" },
                prompt.old,
                if n == 1 { "it" } else { "them" },
                prompt.new,
            ));
            ui.add_space(14.0);
            ui.horizontal(|ui| {
                if files::primary_button(ui, "Update placeholders").clicked() {
                    choice = Some(true);
                }
                if files::secondary_button(ui, "Rename only").clicked() {
                    choice = Some(false);
                }
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    if files::secondary_button(ui, "Cancel").clicked() {
                        ui.close();
                    }
                });
            });
        });
    match choice {
        Some(update) => {
            editor.inspector.rename = None;
            let commands = rename_commands(editor.template(), &prompt.old, &prompt.new, update);
            editor.apply(commands);
        }
        None if modal.should_close() => editor.inspector.rename = None,
        None => {}
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cells_stay_in_order_at_every_width() {
        let cells = |width| Cells::new(Rect::from_min_size(pos2(0.0, 0.0), vec2(width, 28.0)));
        for width in [210.0, 120.0, 40.0] {
            let cells = cells(width);
            assert!(cells.handle.max <= cells.name.min);
            assert!(cells.name.span() >= 0.0, "{width}: {:?}", cells.name);
        }
        let cells = cells(210.0);
        assert!(cells.name.max < cells.required.min);
        assert!(cells.name.span() >= 110.0, "{:?}", cells.name);
    }

    #[test]
    fn commands_follow_a_rename() {
        let renames = [("room".to_owned(), "place".to_owned())];
        let mut cmd = field_update("room", "description", Value::Null);
        follow_renames(&mut cmd, &renames);
        assert_eq!(cmd, field_update("place", "description", Value::Null));
        let mut cmd = Command::RemoveField {
            name: "rack".into(),
        };
        follow_renames(&mut cmd, &renames);
        assert!(matches!(cmd, Command::RemoveField { name } if name == "rack"));
    }

    #[test]
    fn field_row_follows_renames_and_removals() {
        let mut t = crate::test_tree::template(12.0);
        t.fields = vec![Field::new("room")];
        let mut row = FieldRow::Selected("rack".into());
        row.follow_rename("rack", "room");
        assert_eq!(row, FieldRow::Selected("room".into()));
        row.prune(&t);
        assert_eq!(row.name(), Some("room"));
        t.fields.clear();
        row.prune(&t);
        assert_eq!(row, FieldRow::None);
    }

    #[test]
    fn renames_variables_only() {
        let r = |s: &str| rename_placeholder(s, "name", "person");
        assert_eq!(r("{{ name }}"), "{{ person }}");
        assert_eq!(r("Hi {{name|upper}}!"), "Hi {{person|upper}}!");
        assert_eq!(r("{{ x.name }} {{ 'name' }}"), "{{ x.name }} {{ 'name' }}");
        assert_eq!(
            r("{{ names }} {{ a | name }}"),
            "{{ names }} {{ a | name }}"
        );
        assert_eq!(
            r("{% if name %}{{ name ~ \"name\" }}{% endif %} name"),
            "{% if person %}{{ person ~ \"name\" }}{% endif %} name"
        );
        assert_eq!(r("{{ default(name) }}"), "{{ default(person) }}");
        assert_eq!(r("plain {{ broken"), "plain {{ broken");
    }
}
