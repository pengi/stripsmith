//! Inspector sections of dynamic layout: the position and size of every
//! element with its size rules and the sizing of its content, and the auto
//! layout of frames. Every change is a `set_sizing`, `set_bounds` or
//! `update_element` command, the same commands MCP clients send.

use eframe::egui::{self, Ui};
use egui_phosphor::regular as icon;
use serde_json::{Value, json};
use stripsmith_app::FactsKind;
use stripsmith_model::{
    AutoLayout, Bounds, Command, ContentMode, ContentSizing, CrossAlign, Element, ElementKind,
    ImageFit, Justify, LayoutDirection, QR_MAX_MODULE_DOTS, QrSizing, Rotation, SizeMode, SizeRule,
    Sizing, Template, TextSizing,
};

use crate::inspector::{Form, grid, row_label};
use crate::properties::update;
use crate::resolved;
use crate::state::round_mm;
use crate::theme::{self, IconButton};

/// Returns why Hug content has no effect on `e`, `None` when it has or
/// when it switches the content to Fixed first.
pub fn hug_blocker(e: &Element) -> Option<&'static str> {
    if e.has_natural_size() || fixable(e).is_some() {
        return None;
    }
    Some(match &e.kind {
        ElementKind::Barcode(_) => "Barcodes have no content size",
        ElementKind::Image(_) => "Images have no content size",
        ElementKind::Frame(_) => "Empty frame has no content size",
        ElementKind::Line(_) => "Lines have no content size",
        ElementKind::Text(_) | ElementKind::Qr(_) => return None,
    })
}

/// Returns the content sizing of `e` when it fits the box and the kind
/// offers Fixed, the content Hug content switches to Fixed first.
fn fixable(e: &Element) -> Option<ContentSizing> {
    e.content_sizing()
        .filter(|c| c.mode() == ContentMode::FitBox && c.modes().contains(&ContentMode::Fixed))
}

/// Returns why Fill has no effect on element `id`, `None` when it has.
fn fill_blocker(t: &Template, id: &str) -> Option<&'static str> {
    (!resolved::is_placed_by_layout(t, id)).then_some("Fill needs an auto-layout parent")
}

/// Returns the size rule of `axis` (0 width, 1 height).
fn rule_of(s: &Sizing, axis: usize) -> SizeRule {
    if axis == 0 { s.width } else { s.height }
}

/// Returns the hover text of size mode `mode` on `axis` (0 width,
/// 1 height) of element `id`: what the mode does there, given the
/// element's kind and its parent's direction and sizing.
pub fn mode_hover(t: &Template, id: &str, axis: usize, mode: SizeMode) -> String {
    let dim = if axis == 0 { "width" } else { "height" };
    let Some(e) = t.element(id) else {
        return String::new();
    };
    match mode {
        SizeMode::Fixed => format!("Keeps the set {dim}"),
        SizeMode::Hug => {
            let content = match &e.kind {
                ElementKind::Text(_) => Some("the text"),
                ElementKind::Qr(_) => Some("the QR code"),
                ElementKind::Frame(_) if e.children.is_empty() => None,
                ElementKind::Frame(g) if g.layout.is_some() => Some("the children plus padding"),
                ElementKind::Frame(_) => Some("the children"),
                _ => None,
            };
            let cap = capitalised(dim);
            match content {
                Some(c) => format!("{cap} follows the content: {c}"),
                None => format!("{cap} follows the content"),
            }
        }
        SizeMode::Fill => {
            let Some(parent) = t
                .parent_of(id)
                .ok()
                .flatten()
                .filter(|p| p.auto_layout().is_some())
            else {
                return "Fill needs an auto-layout parent".to_owned();
            };
            let name = crate::outline::display_name(parent);
            let main = match parent.auto_layout().map(|l| l.direction) {
                Some(LayoutDirection::Horizontal) => 0,
                _ => 1,
            };
            if main == axis {
                format!("Shares the free {dim} of \"{name}\" with the other Fill elements")
            } else {
                format!("Stretches to the inner {dim} of \"{name}\"")
            }
        }
    }
}

fn capitalised(s: &str) -> String {
    let mut c = s.chars();
    c.next()
        .map(|f| f.to_uppercase().chain(c).collect())
        .unwrap_or_default()
}

fn rule_mut(s: &mut Sizing, axis: usize) -> &mut SizeRule {
    if axis == 0 {
        &mut s.width
    } else {
        &mut s.height
    }
}

/// Shows a compact toggle button with an icon, labelled `label` for
/// screen readers; disabled with the reason `blocker` on hover.
fn small_toggle(
    ui: &mut Ui,
    glyph: &str,
    label: &str,
    selected: bool,
    blocker: Option<&str>,
) -> egui::Response {
    let text = egui::RichText::new(glyph).size(14.0);
    let r = ui
        .add_enabled(blocker.is_none(), egui::Button::selectable(selected, text))
        .on_disabled_hover_text(blocker.unwrap_or_default());
    ui.ctx()
        .accesskit_node_builder(r.id, |n| n.set_label(label.to_owned()));
    r
}

/// Row labels of the position and size table. The label column takes the
/// widest, so it keeps its width from one element kind to the next.
const ROW_LABELS: [&str; 5] = ["Position", "Size", "Rotation", "Content", "Image fit"];

/// Space between the table's columns, points.
const GAP: f32 = 6.0;

/// Padding of the table's combo boxes and buttons, points: narrower than
/// the default, so "Hug content" fits a column at the default width.
const BUTTON_PAD: f32 = 4.0;

/// Space between the lines of one row, points; rows add as much again.
const LINE_GAP: f32 = 4.0;

/// Space between a small prefix such as "Min" and its field, points.
const PREFIX_GAP: f32 = 4.0;

/// Narrowest value column, points: below it fields hide their values.
const MIN_COL: f32 = 48.0;

/// Narrowest number field beside a prefix, points: room for "400.0 pt".
const MIN_FIELD: f32 = 64.0;

/// Column geometry of the position and size table: a label column, then
/// a Width and a Height column of equal width that share the rest of the
/// panel.
#[derive(Debug, Clone, Copy)]
struct Table {
    label_w: f32,
    col_w: f32,
}

impl Table {
    fn new(ui: &Ui) -> Self {
        let label_w = ROW_LABELS
            .iter()
            .map(|t| text_width(ui, t, egui::TextStyle::Body))
            .fold(0.0, f32::max)
            .ceil();
        let col_w = ((ui.available_width() - label_w - 2.0 * GAP) / 2.0)
            .floor()
            .max(MIN_COL);
        Self { label_w, col_w }
    }

    /// Returns the width of a cell over both value columns.
    fn span_w(&self) -> f32 {
        2.0 * self.col_w + GAP
    }

    /// Shows one line: `label` in the label column, empty on the further
    /// lines of a row, then the cells `add` shows with [`cell`].
    fn line(&self, ui: &mut Ui, label: &str, add: impl FnOnce(&mut Ui)) {
        if !label.is_empty() {
            ui.add_space(LINE_GAP);
        }
        ui.horizontal(|ui| {
            ui.spacing_mut().item_spacing.x = GAP;
            cell(ui, self.label_w, |ui| row_label(ui, label));
            add(ui);
        });
    }
}

/// Returns the width of `text` in `style`, points.
fn text_width(ui: &Ui, text: &str, style: egui::TextStyle) -> f32 {
    let font = style.resolve(ui.style());
    ui.painter()
        .layout_no_wrap(text.to_owned(), font, egui::Color32::PLACEHOLDER)
        .size()
        .x
}

/// Shows a table cell `width` wide whatever it holds, so the columns line
/// up from one line to the next.
fn cell<R>(ui: &mut Ui, width: f32, add: impl FnOnce(&mut Ui) -> R) -> R {
    let size = egui::vec2(width, ui.spacing().interact_size.y);
    ui.allocate_ui_with_layout(
        size,
        egui::Layout::left_to_right(egui::Align::Center),
        |ui| {
            ui.set_min_size(size);
            add(ui)
        },
    )
    .inner
}

/// Runs `add` with number fields `width` wide.
fn fields_wide<R>(ui: &mut Ui, width: f32, add: impl FnOnce(&mut Ui) -> R) -> R {
    ui.scope(|ui| {
        ui.spacing_mut().interact_size.x = width;
        add(ui)
    })
    .inner
}

/// Shows `prefix` as a small label `prefix_w` wide, then `add` with the
/// width left in the cell.
fn prefixed<R>(ui: &mut Ui, prefix: &str, prefix_w: f32, add: impl FnOnce(&mut Ui, f32) -> R) -> R {
    ui.spacing_mut().item_spacing.x = PREFIX_GAP;
    let weak = theme::current(ui).text_weak;
    cell(ui, prefix_w, |ui| {
        ui.label(egui::RichText::new(prefix).small().color(weak));
    });
    let rest = ui.available_width();
    add(ui, rest)
}

/// Names the widget of `r` `label` for screen readers and tests.
fn name(ui: &Ui, r: &egui::Response, label: &str) {
    ui.ctx()
        .accesskit_node_builder(r.id, |n| n.set_label(label.to_owned()));
}

/// Returns the axis's name as a column header and the lower-case word.
fn axis_names(axis: usize) -> (&'static str, &'static str) {
    if axis == 0 {
        ("Width", "width")
    } else {
        ("Height", "height")
    }
}

/// Shows the position and size of `e` as one table with a Width and a
/// Height column: the position, a size mode per axis with the fields of
/// that mode, the rotation of kinds that rotate, then the content sizing.
pub(crate) fn position_size_section(ui: &mut Ui, form: &mut Form<'_>, t: &Template, e: &Element) {
    theme::section_heading(ui, "Position & size");
    // Bounds show on the label as the shown data row lays them out; the
    // stored x and y are relative to the parent's origin.
    let shown = form
        .preview
        .resolved
        .as_ref()
        .and_then(|r| r.bounds(&e.id))
        .or_else(|| t.absolute_bounds(&e.id))
        .unwrap_or(e.bounds);
    let table = Table::new(ui);
    let weak = theme::current(ui).text_weak;
    ui.scope(|ui| {
        ui.spacing_mut().item_spacing.y = LINE_GAP;
        ui.spacing_mut().button_padding.x = BUTTON_PAD;
        table.line(ui, "", |ui| {
            for axis in 0..2 {
                cell(ui, table.col_w, |ui| {
                    ui.label(egui::RichText::new(axis_names(axis).0).small().color(weak));
                });
            }
        });
        position_line(ui, form, &table, t, e, shown);
        size_lines(ui, form, &table, t, e, shown);
        if rotates(e) {
            rotation_line(ui, form, &table, e);
        }
        content_lines(ui, form, &table, e, shown);
    });
}

/// Shows the position: x and y on the label for an element its parent
/// does not place, else the auto-layout frame that places it, with a
/// button that selects that frame.
fn position_line(
    ui: &mut Ui,
    form: &mut Form<'_>,
    table: &Table,
    t: &Template,
    e: &Element,
    shown: Bounds,
) {
    let id = e.id.as_str();
    let f = e.bounds;
    let placer = t
        .parent_of(id)
        .ok()
        .flatten()
        .filter(|p| p.auto_layout().is_some());
    table.line(ui, "Position", |ui| match placer {
        Some(p) => {
            cell(ui, table.span_w(), |ui| {
                let frame = crate::outline::display_name(p);
                let weak = theme::current(ui).text_weak;
                let tip = format!("Select frame `{frame}`");
                let button_w = ICON_SIZE + 2.0 * ui.spacing().button_padding.x;
                ui.scope(|ui| {
                    // The frame's name gives way before the button does.
                    ui.set_max_width(ui.available_width() - button_w - ui.spacing().item_spacing.x);
                    ui.add(
                        egui::Label::new(
                            egui::RichText::new(format!("Placed by {frame}")).color(weak),
                        )
                        .truncate(),
                    )
                    .on_hover_text("The frame's auto layout places the element");
                });
                let r = ui
                    .add(
                        egui::Button::new(
                            egui::RichText::new(icon::ARROW_ELBOW_LEFT_UP).size(ICON_SIZE),
                        )
                        .frame(false),
                    )
                    .on_hover_text(&tip);
                name(ui, &r, &tip);
                if r.clicked() {
                    form.select = Some(p.id.clone());
                }
            });
        }
        None => {
            let (ox, oy) = (shown.x - f.x, shown.y - f.y);
            let set = |bounds: Bounds| Command::SetBounds {
                id: id.to_owned(),
                bounds,
            };
            cell(ui, table.col_w, |ui| {
                fields_wide(ui, table.col_w, |ui| {
                    let r =
                        form.number(ui, ("x", id), shown.x, -1000.0..=1000.0, 0.1, " mm", |v| {
                            set(Bounds {
                                x: round_mm(v - ox),
                                ..f
                            })
                        });
                    name(ui, &r, "Position x");
                });
            });
            cell(ui, table.col_w, |ui| {
                fields_wide(ui, table.col_w, |ui| {
                    let r = form.number(ui, ("y", id), shown.y, -100.0..=100.0, 0.1, " mm", |v| {
                        set(Bounds {
                            y: round_mm(v - oy),
                            ..f
                        })
                    });
                    name(ui, &r, "Position y");
                });
            });
        }
    });
}

/// Size of the glyph of a small icon button in the table, points.
const ICON_SIZE: f32 = 14.0;

/// One line of an axis below its mode.
#[derive(Debug, Clone, Copy, PartialEq)]
enum AxisLine {
    /// The stored size, editable.
    Value,
    /// The size the layout gives, read-only.
    Resolved,
    Min,
    Max,
}

/// Returns the lines an axis in `mode` shows below the mode: only what
/// the mode uses.
fn axis_lines(mode: SizeMode) -> &'static [AxisLine] {
    match mode {
        SizeMode::Fixed => &[AxisLine::Value],
        SizeMode::Hug | SizeMode::Fill => &[AxisLine::Resolved, AxisLine::Min, AxisLine::Max],
    }
}

/// Shows the size mode of each axis, then the lines of each mode; an
/// axis with fewer lines leaves its cells empty.
fn size_lines(
    ui: &mut Ui,
    form: &mut Form<'_>,
    table: &Table,
    t: &Template,
    e: &Element,
    shown: Bounds,
) {
    let to_fixed = fixable(e).map(|c| c.with_mode(ContentMode::Fixed, fitted(form, e)));
    let switch = to_fixed.as_ref().and_then(value_text);
    let mut chosen = [None, None];
    table.line(ui, "Size", |ui| {
        for (axis, choice) in chosen.iter_mut().enumerate() {
            *choice = cell(ui, table.col_w, |ui| {
                mode_combo(ui, t, e, axis, switch.as_deref(), table.col_w)
            });
        }
    });
    let sized = resolved::placement(t, &e.id).sized;
    let lines = [0, 1].map(|axis| axis_lines(rule_of(&e.sizing, axis).mode));
    let count = lines.iter().map(|l| l.len()).max().unwrap_or(0);
    for i in 0..count {
        table.line(ui, "", |ui| {
            for (axis, lines) in lines.iter().enumerate() {
                cell(ui, table.col_w, |ui| {
                    if let Some(&line) = lines.get(i) {
                        axis_line(ui, form, e, axis, line, shown, sized[axis]);
                    }
                });
            }
        });
    }
    for (axis, mode) in chosen.into_iter().enumerate() {
        if let Some(mode) = mode {
            form.immediate
                .push(mode_command(e, axis, mode, to_fixed, shown));
        }
    }
}

/// Shows one line of `axis` below its mode. `sized` is the mode that
/// sets the axis as the renderer resolves it, `None` when the stored size
/// applies.
fn axis_line(
    ui: &mut Ui,
    form: &mut Form<'_>,
    e: &Element,
    axis: usize,
    line: AxisLine,
    shown: Bounds,
    sized: Option<SizeMode>,
) {
    let (cap, dim) = axis_names(axis);
    let id = e.id.as_str();
    let f = e.bounds;
    let width = ui.available_width();
    match line {
        AxisLine::Value => {
            let (key, value, max) = if axis == 0 {
                ("w", f.w, 1000.0)
            } else {
                ("h", f.h, 100.0)
            };
            fields_wide(ui, width, |ui| {
                let r = form.number(ui, (key, id), value, 0.1..=max, 0.1, " mm", |v| {
                    let mut bounds = f;
                    if axis == 0 {
                        bounds.w = v;
                    } else {
                        bounds.h = v;
                    }
                    Command::SetBounds {
                        id: id.to_owned(),
                        bounds,
                    }
                });
                name(ui, &r, cap);
            });
        }
        AxisLine::Resolved => {
            let v = if axis == 0 { shown.w } else { shown.h };
            let hover = match sized {
                Some(SizeMode::Hug) => "Set by hug sizing".to_owned(),
                Some(SizeMode::Fill) => "Set by fill sizing".to_owned(),
                _ => format!("Set {dim}: the mode has no effect here"),
            };
            let weak = theme::current(ui).text_weak;
            ui.label(egui::RichText::new(format!("= {v:.1} mm")).color(weak))
                .on_hover_text(hover);
        }
        AxisLine::Min | AxisLine::Max => {
            let rule = rule_of(&e.sizing, axis);
            let (prefix, key, value, what) = if line == AxisLine::Min {
                ("Min", "min", rule.min_mm, "Smallest")
            } else {
                ("Max", "max", rule.max_mm, "Largest")
            };
            let prefix_w = ["Min", "Max"]
                .map(|p| text_width(ui, p, egui::TextStyle::Small))
                .into_iter()
                .fold(0.0, f32::max)
                .ceil();
            prefixed(ui, prefix, prefix_w, |ui, rest| {
                fields_wide(ui, rest, |ui| {
                    let r = form
                        .optional_number(ui, (key, dim, id), value, 0.1, |v| {
                            let mut sizing = e.sizing;
                            let rule = rule_mut(&mut sizing, axis);
                            if line == AxisLine::Min {
                                rule.min_mm = v;
                            } else {
                                rule.max_mm = v;
                            }
                            Command::SetSizing {
                                id: id.to_owned(),
                                sizing,
                            }
                        })
                        .on_hover_text(format!("{what} {dim}; none for no limit"));
                    name(ui, &r, &format!("{prefix} {dim}"));
                });
            });
        }
    }
}

/// Returns the command that sets `axis` of `e` to `mode`. Hug content on
/// fit-box content also fixes the content at `to_fixed`; Fixed takes the
/// size the axis shows (`shown`), so the box keeps its look. Either is
/// one batch, one undo step.
fn mode_command(
    e: &Element,
    axis: usize,
    mode: SizeMode,
    to_fixed: Option<ContentSizing>,
    shown: Bounds,
) -> Command {
    if let (SizeMode::Hug, Some(content)) = (mode, to_fixed) {
        return hug_with_content(e, axis, content);
    }
    let mut sizing = e.sizing;
    rule_mut(&mut sizing, axis).mode = mode;
    let set = Command::SetSizing {
        id: e.id.clone(),
        sizing,
    };
    let mut bounds = e.bounds;
    if axis == 0 {
        bounds.w = shown.w;
    } else {
        bounds.h = shown.h;
    }
    if mode != SizeMode::Fixed || bounds == e.bounds {
        return set;
    }
    Command::Batch {
        commands: vec![
            set,
            Command::SetBounds {
                id: e.id.clone(),
                bounds,
            },
        ],
    }
}

/// Returns whether the kind of `e` rotates: frames and lines do not.
fn rotates(e: &Element) -> bool {
    matches!(
        e.kind,
        ElementKind::Text(_) | ElementKind::Barcode(_) | ElementKind::Qr(_) | ElementKind::Image(_)
    )
}

const ROTATIONS: [(Rotation, &str); 4] = [
    (Rotation::R0, "0°"),
    (Rotation::R90, "90°"),
    (Rotation::R180, "180°"),
    (Rotation::R270, "270°"),
];

fn rotation_line(ui: &mut Ui, form: &mut Form<'_>, table: &Table, e: &Element) {
    let f = e.bounds;
    table.line(ui, "Rotation", |ui| {
        cell(ui, table.col_w, |ui| {
            if let Some(rotation) = combo(
                ui,
                ("rotation", &e.id),
                "Rotation",
                "Clockwise rotation of the content",
                f.rotation,
                &ROTATIONS,
                table.col_w,
            ) {
                form.immediate.push(Command::SetBounds {
                    id: e.id.clone(),
                    bounds: Bounds { rotation, ..f },
                });
            }
        });
    });
}

/// Returns the size the content of `e` renders at in the shown row, in
/// the unit of its kind: text in pt to 0.1 pt, QR in dots per module.
/// `None` without render facts or for a code that does not fit.
fn fitted(form: &Form<'_>, e: &Element) -> Option<f64> {
    match form.preview.facts_of(&e.id).map(|f| &f.kind) {
        Some(FactsKind::Text(f)) if f.size_pt.is_finite() && f.size_pt > 0.0 => {
            Some((f.size_pt * 10.0).round() / 10.0)
        }
        Some(FactsKind::Qr(f)) if f.module_dots > 0 => Some(f.module_dots as f64),
        _ => None,
    }
}

/// Returns the fixed size of content `c` as text, e.g. `12 pt` or
/// `2 dots`; `None` when it fits the box.
fn value_text(c: &ContentSizing) -> Option<String> {
    match c {
        ContentSizing::Text(TextSizing::Fixed { pt }) => Some(format!("{pt} pt")),
        ContentSizing::Qr(QrSizing::Fixed { module_dots }) => Some(dots_text(*module_dots)),
        _ => None,
    }
}

fn dots_text(d: u8) -> String {
    if d == 1 {
        "1 dot".to_owned()
    } else {
        format!("{d} dots")
    }
}

/// Returns the `update_element` command that gives `e` the content sizing
/// `c`.
fn content_update(e: &Element, c: ContentSizing) -> Command {
    Command::UpdateElement {
        id: e.id.clone(),
        properties: c.patch(),
    }
}

/// Returns one batch that gives `e` the fixed content sizing `content` and
/// hug on `axis`, so the content keeps its look and the box follows it.
pub fn hug_with_content(e: &Element, axis: usize, content: ContentSizing) -> Command {
    let mut sizing = e.sizing;
    rule_mut(&mut sizing, axis).mode = SizeMode::Hug;
    Command::Batch {
        commands: vec![
            content_update(e, content),
            Command::SetSizing {
                id: e.id.clone(),
                sizing,
            },
        ],
    }
}

/// Returns one batch that gives `e` the content sizing `content`; Fit box
/// also makes each hugging axis fixed at its size in the shown row
/// (`resolved`, else the stored bounds), so the box keeps its look and
/// the content fits it.
pub fn set_content(e: &Element, content: ContentSizing, resolved: Option<Bounds>) -> Command {
    let set = content_update(e, content);
    let hugging = [0, 1].map(|axis| rule_of(&e.sizing, axis).mode == SizeMode::Hug);
    if content.mode() != ContentMode::FitBox || hugging == [false, false] {
        return set;
    }
    let shown = resolved.unwrap_or(e.bounds);
    let mut bounds = e.bounds;
    let mut sizing = e.sizing;
    if hugging[0] {
        bounds.w = shown.w;
        sizing.width.mode = SizeMode::Fixed;
    }
    if hugging[1] {
        bounds.h = shown.h;
        sizing.height.mode = SizeMode::Fixed;
    }
    Command::Batch {
        commands: vec![
            Command::SetBounds {
                id: e.id.clone(),
                bounds,
            },
            Command::SetSizing {
                id: e.id.clone(),
                sizing,
            },
            set,
        ],
    }
}

fn mode_text(mode: SizeMode) -> &'static str {
    match mode {
        SizeMode::Fixed => "Fixed",
        SizeMode::Hug => "Hug content",
        SizeMode::Fill => "Fill",
    }
}

/// Returns the text a combo box `width` wide shows for `mode`: "Hug" when
/// "Hug content" does not fit, as in a narrow inspector.
fn mode_box_text(ui: &Ui, mode: SizeMode, width: f32) -> &'static str {
    let s = ui.spacing();
    let text = mode_text(mode);
    let need = text_width(ui, text, egui::TextStyle::Button)
        + 2.0 * s.button_padding.x
        + s.icon_width
        + s.icon_spacing;
    if mode == SizeMode::Hug && need > width {
        "Hug"
    } else {
        text
    }
}

/// Shows the size mode of one axis as a combo box `width` wide; returns
/// the mode chosen. Hug content and Fill are disabled where they take no
/// effect, with the reason on hover; a mode set anyway (by file or MCP)
/// stays shown. `switch` is the fixed size fit-box content switches to on
/// Hug content, which then always acts.
fn mode_combo(
    ui: &mut Ui,
    t: &Template,
    e: &Element,
    axis: usize,
    switch: Option<&str>,
    width: f32,
) -> Option<SizeMode> {
    let current = rule_of(&e.sizing, axis).mode;
    let options = [
        (SizeMode::Fixed, None),
        (SizeMode::Hug, hug_blocker(e)),
        (SizeMode::Fill, fill_blocker(t, &e.id)),
    ];
    let mut out = None;
    let r = egui::ComboBox::from_id_salt(("size-mode", axis, &e.id))
        .selected_text(mode_box_text(ui, current, width))
        .width(width)
        .truncate()
        .show_ui(ui, |ui| {
            for (mode, blocker) in options {
                let selected = current == mode;
                let switches = mode == SizeMode::Hug && switch.is_some();
                let hover = match switch {
                    Some(v) if switches => format!("Switches Content to Fixed at {v}"),
                    _ => mode_hover(t, &e.id, axis, mode),
                };
                let r = ui
                    .add_enabled(
                        blocker.is_none(),
                        egui::Button::selectable(selected, mode_text(mode)),
                    )
                    .on_hover_text(hover)
                    .on_disabled_hover_text(blocker.unwrap_or_default());
                if r.clicked() && (!selected || switches) {
                    out = Some(mode);
                }
            }
        })
        .response;
    let blocked = options.iter().find(|o| o.0 == current).and_then(|o| o.1);
    let r =
        r.on_hover_text(blocked.map_or_else(|| mode_hover(t, &e.id, axis, current), str::to_owned));
    name(ui, &r, &format!("{} mode", axis_names(axis).0));
    out
}

const CONTENT_FIXED_HOVER: &str = "Fixed: content keeps its size; the box can hug it";
const CONTENT_FIT_HOVER: &str = "Fit box: content scales to the box";

const IMAGE_FIT_HOVER: &str = "Contain keeps the aspect ratio inside the box, Cover fills the box and crops, Stretch ignores the aspect ratio";

/// Shows the content sizing of `e`: the mode, with the option of the mode
/// beside it where it fits, else on the line below. Kinds with one mode
/// show only its option; kinds without content sizing show nothing.
fn content_lines(ui: &mut Ui, form: &mut Form<'_>, table: &Table, e: &Element, shown: Bounds) {
    let Some(c) = e.content_sizing() else {
        return;
    };
    match c {
        // A barcode always fits the box and has no options: a line would
        // only repeat that.
        ContentSizing::Barcode => {}
        ContentSizing::Image { fit } => {
            table.line(ui, "Image fit", |ui| {
                cell(ui, table.col_w, |ui| {
                    if let Some(fit) = combo(
                        ui,
                        ("image-fit", &e.id),
                        "Image fit",
                        IMAGE_FIT_HOVER,
                        fit,
                        &IMAGE_FITS,
                        table.col_w,
                    ) {
                        form.immediate
                            .push(content_update(e, ContentSizing::Image { fit }));
                    }
                });
            });
        }
        ContentSizing::Text(_) | ContentSizing::Qr(_) => {
            let inline = option_width(ui, form, e, &c) <= table.col_w;
            let mut chosen = None;
            table.line(ui, "Content", |ui| {
                chosen = cell(ui, table.col_w, |ui| {
                    content_mode_combo(ui, &c, &e.id, table.col_w)
                });
                if inline {
                    cell(ui, table.col_w, |ui| content_option(ui, form, e, &c));
                }
            });
            if !inline {
                // The prefix takes the Width column and the widget the
                // Height column, so both line up with the fields above.
                table.line(ui, "", |ui| {
                    match (option_info(form, e, &c), option_prefix(&c)) {
                        (Some(info), _) => {
                            cell(ui, table.span_w(), |ui| info_label(ui, info));
                        }
                        (None, Some(prefix)) => {
                            let weak = theme::current(ui).text_weak;
                            cell(ui, table.col_w, |ui| {
                                ui.label(egui::RichText::new(prefix).small().color(weak));
                            });
                            cell(ui, table.col_w, |ui| {
                                option_widget(ui, form, e, &c, table.col_w, prefix);
                            });
                        }
                        (None, None) => {}
                    }
                });
            }
            if let Some(mode) = chosen {
                let content = c.with_mode(mode, fitted(form, e));
                form.immediate.push(set_content(e, content, Some(shown)));
            }
        }
    }
}

/// Returns the small prefix of the option of content `c`.
fn option_prefix(c: &ContentSizing) -> Option<&'static str> {
    match c {
        ContentSizing::Text(TextSizing::Fixed { .. }) => Some("Font size"),
        ContentSizing::Text(TextSizing::FitBox { .. }) => Some("Max size"),
        ContentSizing::Qr(QrSizing::Fixed { .. }) => Some("Module size"),
        _ => None,
    }
}

/// Returns the text the option of content `c` shows without a field:
/// the module size a fit-box QR code renders at.
fn option_info(form: &Form<'_>, e: &Element, c: &ContentSizing) -> Option<String> {
    match c {
        ContentSizing::Qr(QrSizing::FitBox) => Some(match fitted(form, e) {
            Some(d) => format!("Fits at {} per module", dots_text(d as u8)),
            None => "Does not fit the box".to_owned(),
        }),
        _ => None,
    }
}

fn info_label(ui: &mut Ui, info: String) {
    let weak = theme::current(ui).text_weak;
    ui.label(egui::RichText::new(info).small().color(weak));
}

/// Returns the width the option of content `c` needs on one line with its
/// prefix, points.
fn option_width(ui: &Ui, form: &Form<'_>, e: &Element, c: &ContentSizing) -> f32 {
    if let Some(info) = option_info(form, e, c) {
        return text_width(ui, &info, egui::TextStyle::Small);
    }
    let prefix = option_prefix(c).map_or(0.0, |p| {
        text_width(ui, p, egui::TextStyle::Small) + PREFIX_GAP
    });
    let s = ui.spacing();
    let widget = match c {
        ContentSizing::Qr(QrSizing::Fixed { .. }) => {
            let text = (1..=QR_MAX_MODULE_DOTS)
                .map(|d| text_width(ui, &dots_text(d), egui::TextStyle::Button))
                .fold(0.0, f32::max);
            text + 2.0 * s.button_padding.x + s.icon_width + s.icon_spacing
        }
        _ => MIN_FIELD,
    };
    prefix + widget
}

/// Shows the option of content mode `c` with its prefix in one cell: the
/// font size or maximum size of text, the module size of a fixed QR
/// code, or the size a fit-box QR code renders at.
fn content_option(ui: &mut Ui, form: &mut Form<'_>, e: &Element, c: &ContentSizing) {
    if let Some(info) = option_info(form, e, c) {
        info_label(ui, info);
        return;
    }
    let Some(prefix) = option_prefix(c) else {
        return;
    };
    let prefix_w = text_width(ui, prefix, egui::TextStyle::Small).ceil();
    prefixed(ui, prefix, prefix_w, |ui, rest| {
        option_widget(ui, form, e, c, rest, prefix);
    });
}

/// Shows the field or combo box of content `c`, `width` wide and named
/// `label`.
fn option_widget(
    ui: &mut Ui,
    form: &mut Form<'_>,
    e: &Element,
    c: &ContentSizing,
    width: f32,
    label: &str,
) {
    let id = e.id.as_str();
    match *c {
        ContentSizing::Text(sizing) => {
            let (pt, make): (_, fn(f64) -> TextSizing) = match sizing {
                TextSizing::Fixed { pt } => (pt, |pt| TextSizing::Fixed { pt }),
                TextSizing::FitBox { max_pt } => (max_pt, |max_pt| TextSizing::FitBox { max_pt }),
            };
            fields_wide(ui, width, |ui| {
                let r = form.number(ui, ("content-pt", id), pt, 1.0..=400.0, 0.2, " pt", |v| {
                    content_update(e, ContentSizing::Text(make(v)))
                });
                name(ui, &r, label);
            });
        }
        ContentSizing::Qr(QrSizing::Fixed { module_dots }) => {
            if let Some(d) = module_combo(ui, id, module_dots, form.dpi, width) {
                let qr = QrSizing::Fixed { module_dots: d };
                form.immediate
                    .push(content_update(e, ContentSizing::Qr(qr)));
            }
        }
        _ => {}
    }
}

/// Shows the module size as a combo box `width` wide: the dots in the box,
/// the dots with their size at `dpi` in the list. Returns the new size.
fn module_combo(ui: &mut Ui, id: &str, current: u8, dpi: Option<u32>, width: f32) -> Option<u8> {
    let mut sel = current;
    let options = module_size_options(dpi);
    let hover = options
        .iter()
        .find(|(d, _)| *d == current)
        .map_or_else(String::new, |(_, t)| {
            format!("Printer dots per module: {t}")
        });
    let r = egui::ComboBox::from_id_salt(("module-size", id))
        .selected_text(dots_text(current))
        .width(width)
        .truncate()
        .show_ui(ui, |ui| {
            for (d, t) in &options {
                ui.selectable_value(&mut sel, *d, t);
            }
        })
        .response
        .on_hover_text(hover);
    name(ui, &r, "Module size");
    (sel != current).then_some(sel)
}

/// Shows the content modes `c`'s kind offers as a combo box `width`
/// wide; returns the mode chosen.
fn content_mode_combo(ui: &mut Ui, c: &ContentSizing, id: &str, width: f32) -> Option<ContentMode> {
    let text = |mode| match mode {
        ContentMode::Fixed => ("Fixed", CONTENT_FIXED_HOVER),
        ContentMode::FitBox => ("Fit box", CONTENT_FIT_HOVER),
    };
    let current = c.mode();
    let mut out = None;
    let r = egui::ComboBox::from_id_salt(("content-mode", id))
        .selected_text(text(current).0)
        .width(width)
        .truncate()
        .show_ui(ui, |ui| {
            for &mode in c.modes() {
                let (label, hover) = text(mode);
                let selected = current == mode;
                if ui
                    .add(egui::Button::selectable(selected, label))
                    .on_hover_text(hover)
                    .clicked()
                    && !selected
                {
                    out = Some(mode);
                }
            }
        })
        .response
        .on_hover_text(text(current).1);
    name(ui, &r, "Content mode");
    out
}

const IMAGE_FITS: [(ImageFit, &str); 3] = [
    (ImageFit::Contain, "Contain"),
    (ImageFit::Cover, "Cover"),
    (ImageFit::Stretch, "Stretch"),
];

/// Returns the module sizes 1 to 8 dots with their size at `dpi`.
fn module_size_options(dpi: Option<u32>) -> Vec<(u8, String)> {
    (1..=QR_MAX_MODULE_DOTS)
        .map(|d| {
            let text = match dpi {
                Some(dpi) => format!(
                    "{} ({:.2} mm)",
                    dots_text(d),
                    f64::from(d) * 25.4 / f64::from(dpi)
                ),
                None => dots_text(d),
            };
            (d, text)
        })
        .collect()
}

/// Shows a combo box `width` wide over `options`, named `name` for screen
/// readers; returns the newly chosen value.
fn combo<T: Copy + PartialEq>(
    ui: &mut Ui,
    salt: impl std::hash::Hash + std::fmt::Debug,
    name: &str,
    hover: &str,
    current: T,
    options: &[(T, &str)],
    width: f32,
) -> Option<T> {
    let mut sel = current;
    let text = options
        .iter()
        .find(|(v, _)| *v == current)
        .map_or("", |(_, t)| *t);
    let r = egui::ComboBox::from_id_salt(salt)
        .selected_text(text)
        .width(width)
        .truncate()
        .show_ui(ui, |ui| {
            for (v, t) in options {
                ui.selectable_value(&mut sel, *v, *t);
            }
        })
        .response
        .on_hover_text(hover);
    self::name(ui, &r, name);
    (sel != current).then_some(sel)
}

/// Returns an update of the frame's layout object (JSON merge patch).
fn layout_update(id: &str, patch: Value) -> Command {
    update(id, "layout", patch)
}

/// Shows a row of icon buttons with a per-option disabled reason; returns
/// the newly chosen value.
fn icon_row<T: Copy + PartialEq>(
    ui: &mut Ui,
    current: T,
    options: &[(T, &str, &str, Option<&str>)],
) -> Option<T> {
    let mut out = None;
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        for &(v, glyph, tip, blocker) in options {
            let r = ui.add_enabled(
                blocker.is_none(),
                IconButton::new(glyph, blocker.unwrap_or(tip)).selected(current == v),
            );
            if blocker.is_some() {
                // The hover names the reason; screen readers and tests
                // keep the option's name.
                ui.ctx()
                    .accesskit_node_builder(r.id, |n| n.set_label(tip.to_owned()));
            }
            if r.clicked() && current != v {
                out = Some(v);
            }
        }
    });
    out
}

/// Shows the auto layout of a frame: a direction box with Off, Horizontal
/// and Vertical, and, while a layout is on, gap, padding, justification
/// and alignment.
pub(crate) fn auto_layout_section(ui: &mut Ui, form: &mut Form<'_>, e: &Element) {
    let ElementKind::Frame(g) = &e.kind else {
        return;
    };
    let id = e.id.as_str();
    theme::section_heading(ui, "Auto layout");
    let l = g.layout.as_ref();
    grid("auto-layout-grid").show(ui, |ui| {
        row_label(ui, "Direction");
        let width = ui.available_width();
        let chosen = combo(
            ui,
            ("layout-direction", id),
            "Direction",
            "Off: children keep the bounds they have now in the file",
            l.map(|l| l.direction),
            &[
                (None, "Off"),
                (Some(LayoutDirection::Horizontal), "Horizontal"),
                (Some(LayoutDirection::Vertical), "Vertical"),
            ],
            width,
        );
        ui.end_row();
        match (chosen, l) {
            (None, _) => {}
            (Some(None), _) => form.immediate.push(layout_update(id, Value::Null)),
            (Some(Some(d)), None) => form
                .immediate
                .push(layout_update(id, json!({ "direction": d }))),
            (Some(Some(d)), Some(l)) => {
                let mut patch = json!({ "direction": d });
                // Baseline means start in a column; keep the alignment meaningful.
                if d == LayoutDirection::Vertical && l.align == CrossAlign::Baseline {
                    patch["align"] = json!(CrossAlign::Start);
                }
                form.immediate.push(layout_update(id, patch));
            }
        }
        let Some(l) = l else {
            return;
        };

        let label = row_label(ui, "Gap");
        let field = form
            .number(ui, ("gap", id), l.gap_mm, 0.0..=100.0, 0.05, " mm", |v| {
                layout_update(id, json!({ "gap_mm": v }))
            })
            .labelled_by(label);
        if l.justify == Justify::SpaceBetween {
            field.on_hover_text("Least space between children");
        }
        ui.end_row();

        padding_rows(ui, form, id, l);

        let horizontal = l.direction == LayoutDirection::Horizontal;
        let blocker = justify_blocker(form, e, l);
        let justify_row = |ui: &mut Ui, form: &mut Form<'_>| {
            let (start, center, end, between) = if horizontal {
                (
                    icon::ALIGN_LEFT_SIMPLE,
                    icon::ALIGN_CENTER_HORIZONTAL_SIMPLE,
                    icon::ALIGN_RIGHT_SIMPLE,
                    icon::ARROWS_OUT_LINE_HORIZONTAL,
                )
            } else {
                (
                    icon::ALIGN_TOP_SIMPLE,
                    icon::ALIGN_CENTER_VERTICAL_SIMPLE,
                    icon::ALIGN_BOTTOM_SIMPLE,
                    icon::ARROWS_OUT_LINE_VERTICAL,
                )
            };
            let options = [
                (Justify::Start, start, "Justify start", blocker),
                (Justify::Center, center, "Justify centre", blocker),
                (Justify::End, end, "Justify end", blocker),
                (Justify::SpaceBetween, between, "Space between", blocker),
            ];
            if let Some(j) = icon_row(ui, l.justify, &options) {
                form.immediate
                    .push(layout_update(id, json!({ "justify": j })));
            }
        };
        let align_row = |ui: &mut Ui, form: &mut Form<'_>| {
            let options = if horizontal {
                [
                    (CrossAlign::Start, icon::ALIGN_TOP_SIMPLE, "Align top", None),
                    (
                        CrossAlign::Center,
                        icon::ALIGN_CENTER_VERTICAL_SIMPLE,
                        "Align middle",
                        None,
                    ),
                    (
                        CrossAlign::End,
                        icon::ALIGN_BOTTOM_SIMPLE,
                        "Align bottom",
                        None,
                    ),
                    (
                        CrossAlign::Baseline,
                        icon::TEXT_A_UNDERLINE,
                        "Align baselines",
                        None,
                    ),
                ]
            } else {
                [
                    (
                        CrossAlign::Start,
                        icon::ALIGN_LEFT_SIMPLE,
                        "Align left",
                        None,
                    ),
                    (
                        CrossAlign::Center,
                        icon::ALIGN_CENTER_HORIZONTAL_SIMPLE,
                        "Align centre",
                        None,
                    ),
                    (
                        CrossAlign::End,
                        icon::ALIGN_RIGHT_SIMPLE,
                        "Align right",
                        None,
                    ),
                    (
                        CrossAlign::Baseline,
                        icon::TEXT_A_UNDERLINE,
                        "Align baselines",
                        Some("Baselines need a horizontal layout"),
                    ),
                ]
            };
            if let Some(a) = icon_row(ui, l.align, &options) {
                form.immediate
                    .push(layout_update(id, json!({ "align": a })));
            }
        };
        // Rows are named by screen axis; justify runs along the layout
        // direction and align across it.
        row_label(ui, "Horizontal");
        if horizontal {
            justify_row(ui, form);
        } else {
            align_row(ui, form);
        }
        ui.end_row();
        row_label(ui, "Vertical");
        if horizontal {
            align_row(ui, form);
        } else {
            justify_row(ui, form);
        }
        ui.end_row();
    });
}

/// Smallest free space along the layout direction that justification can
/// distribute, mm.
const FREE_MM: f64 = 0.01;

/// Returns why justification has no effect on frame `e`, `None` when it
/// has or when the shown row has no resolved layout.
fn justify_blocker(form: &Form<'_>, e: &Element, l: &AutoLayout) -> Option<&'static str> {
    let resolved = form.preview.resolved.as_ref()?;
    let axis = usize::from(l.direction == LayoutDirection::Vertical);
    let size = |b: Bounds| if axis == 0 { b.w } else { b.h };
    let frame = resolved.bounds(&e.id)?;
    let pad = if axis == 0 {
        l.padding.left_mm + l.padding.right_mm
    } else {
        l.padding.top_mm + l.padding.bottom_mm
    };
    let mut used = l.gap_mm * e.children.len().saturating_sub(1) as f64;
    for c in &e.children {
        used += size(resolved.bounds(&c.id)?);
    }
    if size(frame) - pad - used > FREE_MM {
        return None;
    }
    let (fill, hug) = if axis == 0 {
        (
            e.children
                .iter()
                .any(|c| c.sizing.width.mode == SizeMode::Fill),
            e.sizing.width.mode == SizeMode::Hug,
        )
    } else {
        (
            e.children
                .iter()
                .any(|c| c.sizing.height.mode == SizeMode::Fill),
            e.sizing.height.mode == SizeMode::Hug,
        )
    };
    Some(if fill {
        "Fill child takes the free space"
    } else if hug {
        if axis == 0 {
            "No free space: frame hugs its width"
        } else {
            "No free space: frame hugs its height"
        }
    } else if axis == 0 {
        "No free space along the width"
    } else {
        "No free space along the height"
    })
}

/// Shows the padding: one value for all sides while they are equal and
/// the expand toggle is off, else left / right and top / bottom.
fn padding_rows(ui: &mut Ui, form: &mut Form<'_>, id: &str, l: &AutoLayout) {
    let p = l.padding;
    let equal = p.left_mm == p.right_mm && p.left_mm == p.top_mm && p.left_mm == p.bottom_mm;
    let expanded = form.state.padding_expanded || !equal;
    let toggle = |ui: &mut Ui, form: &mut Form<'_>| {
        let blocker = (!equal).then_some("Sides differ; set them equal to link them");
        let r = small_toggle(ui, icon::CORNERS_OUT, "Padding per side", expanded, blocker)
            .on_hover_text("Padding per side");
        if r.clicked() {
            form.state.padding_expanded = !form.state.padding_expanded;
        }
    };
    let side = |key: &'static str| {
        move |v: f64| {
            let mut sides = serde_json::Map::new();
            sides.insert(key.to_owned(), json!(v));
            layout_update(id, json!({ "padding": sides }))
        }
    };
    // The toggle sits beside the row label: beside the fields it would
    // widen the panel.
    let label = ui
        .horizontal(|ui| {
            let label = row_label(ui, "Padding");
            toggle(ui, form);
            label
        })
        .inner;
    if !expanded {
        form.number(
            ui,
            ("padding", id),
            p.left_mm,
            0.0..=100.0,
            0.05,
            " mm",
            |v| {
                let all = json!({ "left_mm": v, "right_mm": v, "top_mm": v, "bottom_mm": v });
                layout_update(id, json!({ "padding": all }))
            },
        )
        .labelled_by(label);
        ui.end_row();
        return;
    }
    // Left and right on the first row, top and bottom on the second; an
    // icon marks each side and the hover names it.
    for (row, sides) in [
        [
            ("left_mm", icon::ARROW_LINE_LEFT, "Left"),
            ("right_mm", icon::ARROW_LINE_RIGHT, "Right"),
        ],
        [
            ("top_mm", icon::ARROW_LINE_UP, "Top"),
            ("bottom_mm", icon::ARROW_LINE_DOWN, "Bottom"),
        ],
    ]
    .into_iter()
    .enumerate()
    {
        if row == 1 {
            row_label(ui, "");
        }
        ui.horizontal(|ui| {
            for (key, glyph, name) in sides {
                let p_weak = theme::current(ui).text_weak;
                let side_label = ui
                    .label(egui::RichText::new(glyph).color(p_weak))
                    .on_hover_text(format!("{name} padding"));
                let side_id = side_label.id;
                ui.ctx().accesskit_node_builder(side_id, |n| {
                    n.set_label(format!("{name} padding"));
                });
                let value = match key {
                    "left_mm" => p.left_mm,
                    "right_mm" => p.right_mm,
                    "top_mm" => p.top_mm,
                    _ => p.bottom_mm,
                };
                form.number(
                    ui,
                    ("padding-side", key, id),
                    value,
                    0.0..=100.0,
                    0.05,
                    " mm",
                    side(key),
                )
                .labelled_by(side_id)
                .on_hover_text(format!("{name} padding"));
            }
        });
        ui.end_row();
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use stripsmith_model::FrameProps;

    fn rect(x: f64, y: f64) -> Element {
        Element::new(
            "r",
            Bounds::new(x, y, 5.0, 3.0),
            ElementKind::Frame(FrameProps::rectangle()),
        )
    }

    /// Returns a template with group `group-1` named `name` in direction
    /// `dir`, fixed on both axes, holding `rect-1` with fill width.
    fn fill_in(dir: LayoutDirection, name: &str) -> Template {
        let mut t = stripsmith_app::new_template("t", 12.0, 180);
        let mut child = rect(0.0, 0.0);
        child.id = "rect-1".into();
        child.sizing.width.mode = SizeMode::Fill;
        let mut g = Element::new(
            "group-1",
            Bounds::new(0.0, 0.0, 30.0, 8.0),
            ElementKind::Frame(stripsmith_model::FrameProps {
                layout: Some(AutoLayout {
                    direction: dir,
                    ..AutoLayout::default()
                }),
                ..Default::default()
            }),
        );
        g.name = Some(name.into());
        g.children = vec![child];
        t.elements.push(g);
        t
    }

    /// Hug on a frame works once it holds children.
    #[test]
    fn empty_frame_cannot_hug() {
        let t = fill_in(LayoutDirection::Horizontal, "Row");
        assert_eq!(
            hug_blocker(&rect(0.0, 0.0)),
            Some("Empty frame has no content size")
        );
        assert_eq!(hug_blocker(t.element("group-1").unwrap()), None);
    }

    #[test]
    fn fill_hover_follows_parent_direction_and_sizing() {
        let row = fill_in(LayoutDirection::Horizontal, "Row");
        assert_eq!(
            mode_hover(&row, "rect-1", 0, SizeMode::Fill),
            "Shares the free width of \"Row\" with the other Fill elements"
        );
        assert_eq!(
            mode_hover(&row, "rect-1", 1, SizeMode::Fill),
            "Stretches to the inner height of \"Row\""
        );
        let stack = fill_in(LayoutDirection::Vertical, "Stack");
        assert_eq!(
            mode_hover(&stack, "rect-1", 0, SizeMode::Fill),
            "Stretches to the inner width of \"Stack\""
        );
        let mut hugging = row.clone();
        hugging.elements[0].sizing.width.mode = SizeMode::Hug;
        assert_eq!(
            mode_hover(&hugging, "rect-1", 0, SizeMode::Fill),
            "Shares the free width of \"Row\" with the other Fill elements"
        );
        let mut hugging = stack.clone();
        hugging.elements[0].sizing.width.mode = SizeMode::Hug;
        assert_eq!(
            mode_hover(&hugging, "rect-1", 0, SizeMode::Fill),
            "Stretches to the inner width of \"Stack\""
        );
        assert_eq!(
            mode_hover(&row, "rect-1", 1, SizeMode::Fixed),
            "Keeps the set height"
        );
        assert_eq!(
            mode_hover(&row, "group-1", 0, SizeMode::Hug),
            "Width follows the content: the children plus padding"
        );
        assert_eq!(
            mode_hover(&row, "group-1", 0, SizeMode::Fill),
            "Fill needs an auto-layout parent"
        );
    }
}
