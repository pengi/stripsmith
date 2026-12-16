//! Fields panel of the template: a table with a row per field, the detail
//! strip of the selected row, and renaming a field together with the
//! placeholders that use it. A row dragged onto the label adds a text
//! bound to its field ([`crate::field_drag`]).

use eframe::egui::{
    self, Id, Modal, Rect, RichText, ScrollArea, Sense, Ui, Vec2, WidgetInfo, pos2, vec2,
};
use egui_phosphor::regular as icon;
use serde_json::{Map, Value};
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
    /// The row is selected and its name is an inline text edit.
    Renaming(String),
}

impl FieldRow {
    /// Returns the name of the selected field, renaming or not.
    pub fn name(&self) -> Option<&str> {
        match self {
            FieldRow::None => None,
            FieldRow::Selected(name) | FieldRow::Renaming(name) => Some(name),
        }
    }

    /// Follows the rename of field `old` to `new`.
    pub fn follow_rename(&mut self, old: &str, new: &str) {
        match self {
            FieldRow::Selected(name) | FieldRow::Renaming(name) if name == old => {
                *name = new.to_owned();
            }
            _ => {}
        }
    }

    /// Drops the selection of a field `t` does not have.
    pub fn prune(&mut self, t: &Template) {
        if self.name().is_some_and(|n| t.field(n).is_none()) {
            *self = FieldRow::None;
        }
    }

    fn is_renaming(&self, field: &str) -> bool {
        matches!(self, FieldRow::Renaming(name) if name == field)
    }
}

/// Height of a table row, points.
const ROW_HEIGHT: f32 = 24.0;
/// Font size of the field names in the table, a little under the body
/// size so short names fit the narrow default column.
const NAME_SIZE: f32 = 12.0;
/// Height of the table's column titles, points.
const HEADER_HEIGHT: f32 = 20.0;
/// Space between columns and before the first one, points.
const GAP: f32 = 4.0;
const USES_WIDTH: f32 = 38.0;
const DEFAULT_WIDTH: f32 = 60.0;
const REQUIRED_WIDTH: f32 = 22.0;
/// Narrowest name column; a narrower panel drops columns instead.
const MIN_NAME_WIDTH: f32 = 72.0;
/// Height of the field name line of the detail strip, points.
const DETAIL_TITLE_HEIGHT: f32 = 40.0;
/// Height of one input line of the detail strip, points.
const DETAIL_LINE_HEIGHT: f32 = 32.0;
/// Height of the footer with the add and remove buttons, points.
const FOOTER_HEIGHT: f32 = theme::ICON_BUTTON + 6.0;

const EMPTY_HINT: &str =
    "No fields. Placeholders such as {{ name }} take their values from fields.";
const DEFAULT_HOVER: &str = "Empty means no default";

/// Columns of the table besides the name and required columns; the
/// panel width decides which fit. A column left out shows in the detail
/// strip: the use count always does, the default then as an input.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Columns {
    UsesAndDefault,
    Default,
    NameOnly,
}

impl Columns {
    /// Returns the widest set of columns that leaves the name column
    /// [`MIN_NAME_WIDTH`] in a table `width` wide. The use count goes
    /// first: the detail strip shows it anyway.
    fn fit(width: f32) -> Self {
        let rest = width - GAP - REQUIRED_WIDTH - GAP - MIN_NAME_WIDTH;
        if rest >= USES_WIDTH + GAP + DEFAULT_WIDTH + GAP {
            Columns::UsesAndDefault
        } else if rest >= DEFAULT_WIDTH + GAP {
            Columns::Default
        } else {
            Columns::NameOnly
        }
    }

    fn uses(self) -> bool {
        self == Columns::UsesAndDefault
    }

    fn default(self) -> bool {
        self != Columns::NameOnly
    }
}

/// Horizontal extents of a row's cells.
struct Cells {
    name: egui::Rangef,
    uses: Option<egui::Rangef>,
    default: Option<egui::Rangef>,
    required: egui::Rangef,
}

impl Cells {
    /// Lays out the cells of `columns` in `row`, right to left.
    fn new(row: Rect, columns: Columns) -> Self {
        let mut right = row.right() - GAP / 2.0;
        let mut take = |width: f32| {
            let range = egui::Rangef::new(right - width, right);
            right -= width + GAP;
            range
        };
        let required = take(REQUIRED_WIDTH);
        let default = columns.default().then(|| take(DEFAULT_WIDTH));
        let uses = columns.uses().then(|| take(USES_WIDTH));
        Cells {
            name: egui::Rangef::new(row.left() + GAP, right.max(row.left() + GAP)),
            uses,
            default,
            required,
        }
    }
}

/// Shows the Fields panel: a table with a row per field in template
/// order, the detail strip of the selected field and the footer with the
/// add and remove buttons.
pub fn show_panel(ui: &mut Ui, editor: &mut Editor) {
    inspector::form_pass(ui, editor, fields_table);
}

fn fields_table(ui: &mut Ui, form: &mut Form<'_>, t: &Template) {
    // Fixed child rects keep the footer at the bottom of the panel.
    let rect = ui.available_rect_before_wrap();
    ui.allocate_rect(rect, Sense::hover());
    let columns = Columns::fit(rect.width());
    let footer_top = (rect.bottom() - FOOTER_HEIGHT).max(rect.top());
    let detail_top = if t.fields.is_empty() {
        footer_top
    } else {
        (footer_top - detail_height(columns)).max(rect.top())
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
        table_rows(&mut child(ui, table), form, t, columns);
        detail_strip(&mut child(ui, detail), form, t, columns);
    }
    footer(&mut child(ui, footer_rect), form, t);
}

/// Returns the height of the detail strip; it stays the same with and
/// without a selection, so the table keeps its place.
fn detail_height(columns: Columns) -> f32 {
    let lines = if columns.default() { 2.0 } else { 3.0 };
    // The last input keeps a gap to the footer's line.
    DETAIL_TITLE_HEIGHT + lines * DETAIL_LINE_HEIGHT + 8.0
}

fn table_rows(ui: &mut Ui, form: &mut Form<'_>, t: &Template, columns: Columns) {
    let p = theme::current(ui);
    let (header, _) =
        ui.allocate_exact_size(vec2(ui.available_width(), HEADER_HEIGHT), Sense::hover());
    let cells = Cells::new(header, columns);
    let title = |range: egui::Rangef, text: &str| {
        let galley = ui.painter().layout_no_wrap(
            text.to_uppercase(),
            egui::FontId::new(11.0, theme::semibold()),
            p.text_weak,
        );
        let y = header.center().y - galley.size().y / 2.0;
        ui.painter().galley(pos2(range.min, y), galley, p.text_weak);
    };
    title(cells.name, "Field");
    if let Some(range) = cells.uses {
        title(range, "Uses");
    }
    if let Some(range) = cells.default {
        title(range, "Default");
    }
    ui.painter().text(
        pos2(cells.required.center(), header.center().y),
        egui::Align2::CENTER_CENTER,
        icon::ASTERISK,
        egui::FontId::proportional(12.0),
        p.text_weak,
    );
    ScrollArea::vertical()
        .id_salt("fields-table")
        .auto_shrink([false, false])
        .show(ui, |ui| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for f in &t.fields {
                field_row(ui, form, t, f, columns);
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

fn field_row(ui: &mut Ui, form: &mut Form<'_>, t: &Template, f: &Field, columns: Columns) {
    let p = theme::current(ui);
    let name = f.name.as_str();
    let uses = elements_using(t, name).len();
    let (rect, _) = ui.allocate_exact_size(vec2(ui.available_width(), ROW_HEIGHT), Sense::hover());
    let response = ui.interact(
        rect,
        ui.scope_id().with(("field-row", name)),
        Sense::click_and_drag(),
    );
    let selected = form.state.field_row.name() == Some(name);
    response.widget_info(|| WidgetInfo::selected(egui::Role::Button, true, selected, name));
    let used = uses_text(uses);
    ui.ctx()
        .accesskit_node_builder(response.id, |n| n.set_description(used));
    let dragging = egui::DragAndDrop::has_any_payload(ui.ctx());
    outline::paint_background(ui, rect, &p, selected, response.hovered() && !dragging);
    let cells = Cells::new(rect, columns);
    let cell = |range: egui::Rangef| Rect::from_x_y_ranges(range, rect.y_range());

    let start_rename = response.double_clicked();
    if start_rename {
        form.state.field_row = FieldRow::Renaming(name.to_owned());
    } else if response.clicked() || response.drag_started() {
        form.state.field_row = FieldRow::Selected(name.to_owned());
    }
    // Past the drag threshold a press becomes a drag of the field onto
    // the canvas.
    response.dnd_set_drag_payload(FieldDrag {
        field: name.to_owned(),
    });

    if form.state.field_row.is_renaming(name) {
        let rect = cell(cells.name).shrink2(vec2(0.0, 1.0));
        rename_cell(ui, form, name, rect, start_rename);
    } else {
        let mut job = egui::text::LayoutJob::simple_singleline(
            placeholder(name),
            egui::FontId::monospace(NAME_SIZE),
            p.accent,
        );
        job.wrap = egui::text::TextWrapping::truncate_at_width(cells.name.span());
        let galley = ui.painter().layout_job(job);
        let elided = galley.elided;
        let y = rect.center().y - galley.size().y / 2.0;
        ui.painter()
            .galley(pos2(cells.name.min, y), galley, p.accent);
        if elided {
            response.on_hover_text(RichText::new(placeholder(name)).monospace());
        }
    }
    if let Some(range) = cells.uses {
        let (text, color) = match uses {
            0 => ("unused".to_owned(), p.text_weak),
            n => (n.to_string(), p.text),
        };
        ui.painter().text(
            pos2(range.min, rect.center().y),
            egui::Align2::LEFT_CENTER,
            text,
            egui::FontId::proportional(11.0),
            color,
        );
    }
    if let Some(range) = cells.default {
        let r = default_input(&mut cell_ui(ui, cell(range)), form, f);
        if r.gained_focus() || r.clicked() {
            form.state.field_row = FieldRow::Selected(name.to_owned());
        }
    }
    if required_toggle(ui, form, f, cell(cells.required)).clicked() {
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

/// Shows the inline name edit of field `name`; `start` on the pass of the
/// double-click that opened it. Enter or a click elsewhere ends it and
/// the panel applies the rename like any buffered edit, with the
/// placeholder prompt; Esc cancels.
fn rename_cell(ui: &mut Ui, form: &mut Form<'_>, name: &str, rect: Rect, start: bool) {
    let key = ("field-name", name);
    let id = Form::key_id(key);
    let r = form.text(&mut cell_ui(ui, rect), key, name, false, |s| {
        field_update(name, "name", Value::String(s.trim().to_owned()))
    });
    ui.ctx()
        .accesskit_node_builder(r.id, |n| n.set_label("Field name"));
    if start {
        // Focus requested before the edit exists would end with the
        // double-click's release, which egui counts as a click elsewhere.
        // Typing replaces the selected name.
        let mut state = egui::text_edit::TextEditState::load(ui.ctx(), id).unwrap_or_default();
        state
            .cursor
            .set_char_range(Some(egui::text::CCursorRange::select_all_str(name)));
        state.store(ui.ctx(), id);
        ui.memory_mut(|m| m.request_focus(id));
        return;
    }
    // The canvas would also read the key and clear the selection.
    if ui.input_mut(|i| i.consume_key(egui::Modifiers::NONE, egui::Key::Escape)) {
        form.state.discard(id);
        form.state.field_row = FieldRow::Selected(name.to_owned());
    } else if !r.has_focus() {
        form.state.field_row = FieldRow::Selected(name.to_owned());
    }
}

/// Shows the default value input of `f`; empty means no default.
fn default_input(ui: &mut Ui, form: &mut Form<'_>, f: &Field) -> egui::Response {
    let name = f.name.as_str();
    let r = form.text(
        ui,
        ("field-default", name),
        f.default_value().unwrap_or(""),
        false,
        |s| {
            let when_missing = if s.is_empty() {
                WhenMissing::Empty
            } else {
                WhenMissing::Default(s)
            };
            field_update(name, "when_missing", when_missing_value(&when_missing))
        },
    );
    ui.ctx()
        .accesskit_node_builder(r.id, |n| n.set_label(format!("Default of `{name}`")));
    r.on_hover_text(DEFAULT_HOVER)
}

/// Shows the required toggle of `f` centred in `rect`.
fn required_toggle(ui: &mut Ui, form: &mut Form<'_>, f: &Field, rect: Rect) -> egui::Response {
    let p = theme::current(ui);
    // A default fills every missing value, so a field with one cannot
    // also be required.
    let has_default = f.default_value().is_some();
    let required = f.when_missing == WhenMissing::Required;
    let hover = if has_default {
        "The default fills missing values"
    } else {
        "Printing fails without a value or default"
    };
    let button = Rect::from_center_size(rect.center(), Vec2::splat(REQUIRED_WIDTH));
    let sense = if has_default {
        Sense::hover()
    } else {
        Sense::click()
    };
    let response = ui.interact(
        button,
        ui.scope_id().with(("field-required", &f.name)),
        sense,
    );
    let label = format!("Required `{}`", f.name);
    response
        .widget_info(|| WidgetInfo::selected(egui::Role::Button, !has_default, required, &label));
    let fill = if required {
        p.accent_weak
    } else if response.hovered() && !has_default {
        p.hover
    } else {
        egui::Color32::TRANSPARENT
    };
    ui.painter()
        .rect_filled(button, egui::CornerRadius::same(4), fill);
    let color = if has_default {
        p.text_weak.gamma_multiply(0.45)
    } else if required {
        p.accent
    } else {
        p.text_weak
    };
    ui.painter().text(
        button.center(),
        egui::Align2::CENTER_CENTER,
        icon::ASTERISK,
        egui::FontId::proportional(13.0),
        color,
    );
    let response = response.on_hover_text(hover);
    if response.clicked() {
        let when_missing = if required {
            WhenMissing::Empty
        } else {
            WhenMissing::Required
        };
        form.immediate.push(field_update(
            &f.name,
            "when_missing",
            when_missing_value(&when_missing),
        ));
    }
    response
}

/// Shows the full name, use count, label and description of the selected
/// field, and its default when the table has no default column; a hint
/// without a selection.
fn detail_strip(ui: &mut Ui, form: &mut Form<'_>, t: &Template, columns: Columns) {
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
            RichText::new("Select a field to edit its label and description")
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
                egui::Label::new(RichText::new(placeholder(name)).monospace().color(p.accent))
                    .truncate(),
            );
        });
        ui.label(uses);
    });
    ui.add_space(4.0);
    grid("field-detail").show(ui, |ui| {
        let label = row_label(ui, "Label");
        form.text(ui, ("field-label", name), &f.label, false, |s| {
            field_update(name, "label", Value::String(s))
        })
        .labelled_by(label);
        ui.end_row();
        let label = row_label(ui, "Description");
        form.text(
            ui,
            ("field-description", name),
            &f.description,
            false,
            |s| field_update(name, "description", Value::String(s)),
        )
        .labelled_by(label);
        ui.end_row();
        if !columns.default() {
            row_label(ui, "Default");
            default_input(ui, form, f);
            ui.end_row();
        }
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
    fn narrow_tables_drop_the_use_count_then_the_default() {
        assert_eq!(Columns::fit(210.0), Columns::UsesAndDefault);
        assert_eq!(Columns::fit(170.0), Columns::Default);
        assert_eq!(Columns::fit(120.0), Columns::NameOnly);
        let cells = Cells::new(
            Rect::from_min_size(pos2(0.0, 0.0), vec2(210.0, 24.0)),
            Columns::fit(210.0),
        );
        assert!(cells.name.span() >= MIN_NAME_WIDTH, "{:?}", cells.name);
        assert!(cells.name.max < cells.uses.unwrap().min);
    }

    #[test]
    fn field_row_follows_renames_and_removals() {
        let mut t = crate::test_tree::template(12.0);
        t.fields = vec![Field::new("room")];
        let mut row = FieldRow::Renaming("rack".into());
        row.follow_rename("rack", "room");
        assert_eq!(row, FieldRow::Renaming("room".into()));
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
