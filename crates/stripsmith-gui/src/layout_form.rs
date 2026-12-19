//! Inspector sections of dynamic layout: the position and size of every
//! element with its size rules and the sizing of its content, and the auto
//! layout of frames. Every change is a `set_position`, `set_size`,
//! `set_layout` or `update_element` command, the same commands MCP clients
//! send.

use eframe::egui::{self, Ui};
use egui_phosphor::regular as icon;
use serde_json::{Value, json};
use stripsmith_app::FactsKind;
use stripsmith_model::{
    AutoLayout, Bounds, ColumnAlign, Command, ContentMode, ContentSizing, CrossAlign, ElementKind,
    ElementRef, FontSize, ImageFit, Justify, LayoutDirection, LineLayout, ModuleSize, Point,
    QR_MAX_MODULE_SIZE, Rotation, RowAlign, SizeRule, Template, ceil_mm, dots_to_mm, floor_mm,
};

use crate::actions::rotates;
use crate::inspector::{Form, combo_text_width, fixed_combo, grid, row_label};
use crate::properties::update;
use crate::resolved::{self, SizeMode, axis as axis_of};
use crate::state::round_mm;
use crate::theme::{self, IconButton};

/// Returns why Hug content has no effect on `e`, `None` when it has or
/// when it switches the content to Fixed first.
pub fn hug_blocker(e: ElementRef<'_>) -> Option<&'static str> {
    if e.node().has_natural_size() || fixable(e).is_some() {
        return None;
    }
    Some(match e.kind() {
        ElementKind::Barcode(_) => "Barcodes have no content size",
        ElementKind::Image(_) => "Images have no content size",
        ElementKind::Frame(_) => "Empty frame has no content size",
        ElementKind::Line(_) => "Lines have no content size",
        ElementKind::Text(_) | ElementKind::Qr(_) => return None,
    })
}

/// Returns the content sizing of `e` when it fits the box and the kind
/// offers Fixed, the content Hug content switches to Fixed first.
fn fixable(e: ElementRef<'_>) -> Option<ContentSizing> {
    e.node()
        .content_sizing()
        .filter(|c| c.mode() == ContentMode::FitBox && c.modes().contains(&ContentMode::Fixed))
}

/// Returns why Fill has no effect on element `id`, `None` when it has.
fn fill_blocker(t: &Template, id: &str) -> Option<&'static str> {
    (!resolved::is_placed_by_layout(t, id)).then_some("Fill needs an auto-layout parent")
}

/// Returns the size rule of `axis` (0 width, 1 height).
fn rule_of(e: ElementRef<'_>, axis: usize) -> SizeRule {
    e.size_rule(axis_of(axis))
}

/// Returns the extent of `b` along `axis` (0 width, 1 height).
fn extent(b: Bounds, axis: usize) -> f64 {
    b.extent(axis_of(axis))
}

/// Returns the `set_size` command that gives `axis` of `e` the rule
/// `rule` and keeps the other axis.
fn set_axis(e: ElementRef<'_>, axis: usize, rule: SizeRule) -> Command {
    let mut size = e.size();
    *size.get_mut(axis_of(axis)) = rule;
    Command::SetSize {
        id: e.id().to_owned(),
        size,
    }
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
            let content = match e.kind() {
                ElementKind::Text(_) => Some("the text"),
                ElementKind::Qr(_) => Some("the QR code"),
                ElementKind::Frame(_) if e.children().is_empty() => None,
                ElementKind::Frame(g) if g.arrangement.layout().is_some() => {
                    Some("the children plus padding")
                }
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
            let name = resolved::display_name(parent);
            let main = match parent.auto_layout().map(AutoLayout::direction) {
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
pub(crate) fn position_size_section(
    ui: &mut Ui,
    form: &mut Form<'_>,
    t: &Template,
    e: ElementRef<'_>,
) {
    theme::section_heading(ui, "Position & size");
    // Bounds show on the label as the shown data row lays them out; the
    // stored position is relative to the parent's origin. `None` when
    // neither the render nor the stored tree gives the box.
    let shown = form
        .preview
        .resolved()
        .and_then(|r| r.bounds(e.id()))
        .or_else(|| resolved::stored_bounds(t, e.id()));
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
        if rotates(e.kind()) {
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
    e: ElementRef<'_>,
    shown: Option<Bounds>,
) {
    let id = e.id();
    let placer = match e.position() {
        Some(stored) => Err(stored),
        None => Ok(t.parent_of(id).ok().flatten()),
    };
    table.line(ui, "Position", |ui| match placer {
        Ok(p) => {
            let Some(p) = p else {
                return;
            };
            cell(ui, table.span_w(), |ui| {
                let frame = resolved::display_name(p);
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
        Err(stored) => {
            // The parent's shown origin turns label coordinates back into
            // the stored position.
            let at = shown.map_or_else(
                || t.absolute_position(id).unwrap_or(stored),
                |b| b.position(),
            );
            let origin = at - stored;
            let set = |position: Point| Command::SetPosition {
                id: id.to_owned(),
                position,
            };
            cell(ui, table.col_w, |ui| {
                fields_wide(ui, table.col_w, |ui| {
                    let r = form.number(
                        ui,
                        ("x", id),
                        at.x,
                        f64::NEG_INFINITY..=f64::INFINITY,
                        0.1,
                        " mm",
                        |v| {
                            set(Point {
                                x: round_mm(v - origin.x),
                                ..stored
                            })
                        },
                    );
                    name(ui, &r, "Position x");
                });
            });
            cell(ui, table.col_w, |ui| {
                fields_wide(ui, table.col_w, |ui| {
                    let r = form.number(
                        ui,
                        ("y", id),
                        at.y,
                        f64::NEG_INFINITY..=f64::INFINITY,
                        0.1,
                        " mm",
                        |v| {
                            set(Point {
                                y: round_mm(v - origin.y),
                                ..stored
                            })
                        },
                    );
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
    e: ElementRef<'_>,
    shown: Option<Bounds>,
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
    let sized = resolved::placement(t, e.id()).sized;
    let lines = [0, 1].map(|axis| axis_lines(SizeMode::of(rule_of(e, axis))));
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
    e: ElementRef<'_>,
    axis: usize,
    line: AxisLine,
    shown: Option<Bounds>,
    sized: Option<SizeMode>,
) {
    let (cap, dim) = axis_names(axis);
    let id = e.id();
    let rule = rule_of(e, axis);
    let width = ui.available_width();
    match line {
        AxisLine::Value => {
            let SizeRule::Fixed(value) = rule else {
                return;
            };
            let key = if axis == 0 { "w" } else { "h" };
            fields_wide(ui, width, |ui| {
                let r = form.number(ui, (key, id), value, 0.1..=f64::INFINITY, 0.1, " mm", |v| {
                    set_axis(e, axis, SizeRule::Fixed(v))
                });
                name(ui, &r, cap);
            });
        }
        AxisLine::Resolved => {
            let hover = match sized {
                Some(SizeMode::Hug) => "Set by hug sizing".to_owned(),
                Some(SizeMode::Fill) => "Set by fill sizing".to_owned(),
                _ => format!("Set {dim}: the mode has no effect here"),
            };
            let text = shown.map_or_else(
                || "= ? mm".to_owned(),
                |b| format!("= {:.1} mm", extent(b, axis)),
            );
            let weak = theme::current(ui).text_weak;
            ui.label(egui::RichText::new(text).color(weak))
                .on_hover_text(hover);
        }
        AxisLine::Min | AxisLine::Max => {
            let limits = rule.limits().unwrap_or_default();
            let (prefix, key, value, what) = if line == AxisLine::Min {
                ("Min", "min", limits.min, "Smallest")
            } else {
                ("Max", "max", limits.max, "Largest")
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
                            let mut limits = limits;
                            if line == AxisLine::Min {
                                limits.min = v;
                            } else {
                                limits.max = v;
                            }
                            let rule = match rule {
                                SizeRule::Fill(_) => SizeRule::Fill(limits),
                                SizeRule::Hug(_) | SizeRule::Fixed(_) => SizeRule::Hug(limits),
                            };
                            set_axis(e, axis, rule)
                        })
                        .on_hover_text(format!("{what} {dim}; none for no limit"));
                    name(ui, &r, &format!("{prefix} {dim}"));
                });
            });
        }
    }
}

/// Returns the command that sets `axis` of `e` to `mode`. Hug content on
/// fit-box content also fixes the content at `to_fixed`, one batch and one
/// undo step; Fixed takes the size the axis shows (`shown`), so the box
/// keeps its look. Hug and Fill keep the limits of the other.
fn mode_command(
    e: ElementRef<'_>,
    axis: usize,
    mode: SizeMode,
    to_fixed: Option<ContentSizing>,
    shown: Option<Bounds>,
) -> Command {
    if let (SizeMode::Hug, Some(content)) = (mode, to_fixed) {
        return hug_with_content(e, axis, content);
    }
    let rule = rule_of(e, axis);
    let limits = rule.limits().unwrap_or_default();
    let next = match mode {
        SizeMode::Fixed => SizeRule::Fixed(fixed_size(rule, shown, axis)),
        SizeMode::Hug => SizeRule::Hug(limits),
        SizeMode::Fill => SizeRule::Fill(limits),
    };
    set_axis(e, axis, next)
}

/// Returns the size an axis with `rule` keeps when it turns fixed: the
/// shown size, else the stored one, else the smallest the limits allow.
fn fixed_size(rule: SizeRule, shown: Option<Bounds>, axis: usize) -> f64 {
    match (shown, rule) {
        (Some(b), _) => round_mm(extent(b, axis)),
        (None, SizeRule::Fixed(v)) => v,
        (None, SizeRule::Hug(l) | SizeRule::Fill(l)) => l.min.unwrap_or(MIN_FIXED_MM),
    }
}

/// Fixed size of an axis that turns fixed without a laid-out box, mm.
const MIN_FIXED_MM: f64 = 1.0;

const ROTATIONS: [(Rotation, &str); 4] = [
    (Rotation::R0, "0°"),
    (Rotation::R90, "90°"),
    (Rotation::R180, "180°"),
    (Rotation::R270, "270°"),
];

fn rotation_line(ui: &mut Ui, form: &mut Form<'_>, table: &Table, e: ElementRef<'_>) {
    table.line(ui, "Rotation", |ui| {
        cell(ui, table.col_w, |ui| {
            if let Some(rotation) = combo(
                ui,
                ("rotation", e.id()),
                "Rotation",
                "Clockwise rotation of the content",
                e.node().rotation(),
                &ROTATIONS,
                table.col_w,
            ) {
                form.immediate
                    .push(update(e.id(), "rotation", json!(rotation.degrees())));
            }
        });
    });
}

/// Returns the size the content of `e` renders at in the shown row, in
/// the unit of its kind: text in pt to 0.1 pt, QR in dots per module.
/// `None` without render facts or for a code that does not fit.
fn fitted(form: &Form<'_>, e: ElementRef<'_>) -> Option<f64> {
    match form.preview.facts_of(e.id()).map(|f| &f.kind) {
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
        ContentSizing::Text(FontSize::Fixed(pt)) => Some(format!("{pt} pt")),
        ContentSizing::Qr(ModuleSize::Fixed(dots)) => Some(dots_text(*dots)),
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
fn content_update(e: ElementRef<'_>, c: ContentSizing) -> Command {
    Command::UpdateElement {
        id: e.id().to_owned(),
        properties: c.patch(),
    }
}

/// Returns one batch that gives `e` the fixed content sizing `content` and
/// hug on `axis`, so the content keeps its look and the box follows it.
pub fn hug_with_content(e: ElementRef<'_>, axis: usize, content: ContentSizing) -> Command {
    let limits = rule_of(e, axis).limits().unwrap_or_default();
    Command::Batch {
        commands: vec![
            content_update(e, content),
            set_axis(e, axis, SizeRule::Hug(limits)),
        ],
    }
}

/// Returns one batch that gives `e` the content sizing `content`; Fit box
/// also makes each hugging axis fixed at its size in the shown row
/// (`shown`), so the box keeps its look and the content fits it.
pub fn set_content(e: ElementRef<'_>, content: ContentSizing, shown: Option<Bounds>) -> Command {
    let set = content_update(e, content);
    let hugging = [0, 1].map(|axis| matches!(rule_of(e, axis), SizeRule::Hug(_)));
    if content.mode() != ContentMode::FitBox || hugging == [false, false] {
        return set;
    }
    let mut size = e.size();
    for axis in [0, 1].into_iter().filter(|a| hugging[*a]) {
        let rule = rule_of(e, axis);
        *size.get_mut(axis_of(axis)) = SizeRule::Fixed(fixed_size(rule, shown, axis));
    }
    Command::Batch {
        commands: vec![
            Command::SetSize {
                id: e.id().to_owned(),
                size,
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
    let text = mode_text(mode);
    if mode == SizeMode::Hug && combo_text_width(ui, text) > width {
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
    e: ElementRef<'_>,
    axis: usize,
    switch: Option<&str>,
    width: f32,
) -> Option<SizeMode> {
    let id = e.id();
    let current = SizeMode::of(rule_of(e, axis));
    let options = [
        (SizeMode::Fixed, None),
        (SizeMode::Hug, hug_blocker(e)),
        (SizeMode::Fill, fill_blocker(t, id)),
    ];
    let mut out = None;
    let text = mode_box_text(ui, current, width);
    let r = fixed_combo(
        ui,
        egui::ComboBox::from_id_salt(("size-mode", axis, id)),
        text,
        width,
        |ui| {
            for (mode, blocker) in options {
                let selected = current == mode;
                let switches = mode == SizeMode::Hug && switch.is_some();
                let hover = match switch {
                    Some(v) if switches => format!("Switches Content to Fixed at {v}"),
                    _ => mode_hover(t, id, axis, mode),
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
        },
    )
    .response;
    let blocked = options.iter().find(|o| o.0 == current).and_then(|o| o.1);
    let r =
        r.on_hover_text(blocked.map_or_else(|| mode_hover(t, id, axis, current), str::to_owned));
    name(ui, &r, &format!("{} mode", axis_names(axis).0));
    out
}

const CONTENT_FIXED_HOVER: &str = "Fixed: content keeps its size; the box can hug it";
const CONTENT_FIT_HOVER: &str = "Fit box: content scales to the box";

const IMAGE_FIT_HOVER: &str = "Contain keeps the aspect ratio inside the box, Cover fills the box and crops, Stretch ignores the aspect ratio";

/// Shows the content sizing of `e`: the mode, with the option of the mode
/// beside it where it fits, else on the line below. Kinds with one mode
/// show only its option; kinds without content sizing show nothing.
fn content_lines(
    ui: &mut Ui,
    form: &mut Form<'_>,
    table: &Table,
    e: ElementRef<'_>,
    shown: Option<Bounds>,
) {
    let Some(c) = e.node().content_sizing() else {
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
                        ("image-fit", e.id()),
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
                    content_mode_combo(ui, &c, e.id(), table.col_w)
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
                form.immediate.push(set_content(e, content, shown));
            }
        }
    }
}

/// Returns the small prefix of the option of content `c`.
fn option_prefix(c: &ContentSizing) -> Option<&'static str> {
    match c {
        ContentSizing::Text(FontSize::Fixed(_)) => Some("Font size"),
        ContentSizing::Text(FontSize::FitBox { .. }) => Some("Max size"),
        ContentSizing::Qr(ModuleSize::Fixed(_)) => Some("Module size"),
        _ => None,
    }
}

/// Returns the text the option of content `c` shows without a field:
/// the module size a fit-box QR code renders at.
fn option_info(form: &Form<'_>, e: ElementRef<'_>, c: &ContentSizing) -> Option<String> {
    match c {
        ContentSizing::Qr(ModuleSize::FitBox) => Some(match fitted(form, e) {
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
fn option_width(ui: &Ui, form: &Form<'_>, e: ElementRef<'_>, c: &ContentSizing) -> f32 {
    if let Some(info) = option_info(form, e, c) {
        return text_width(ui, &info, egui::TextStyle::Small);
    }
    let prefix = option_prefix(c).map_or(0.0, |p| {
        text_width(ui, p, egui::TextStyle::Small) + PREFIX_GAP
    });
    let s = ui.spacing();
    let widget = match c {
        ContentSizing::Qr(ModuleSize::Fixed(_)) => {
            let text = (1..=QR_MAX_MODULE_SIZE)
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
fn content_option(ui: &mut Ui, form: &mut Form<'_>, e: ElementRef<'_>, c: &ContentSizing) {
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
    e: ElementRef<'_>,
    c: &ContentSizing,
    width: f32,
    label: &str,
) {
    let id = e.id();
    match *c {
        ContentSizing::Text(sizing) => {
            let (pt, make): (_, fn(f64) -> FontSize) = match sizing {
                FontSize::Fixed(pt) => (pt, FontSize::Fixed),
                FontSize::FitBox { max } => (max, |max| FontSize::FitBox { max }),
            };
            fields_wide(ui, width, |ui| {
                let r = form.number(ui, ("content-pt", id), pt, 1.0..=400.0, 0.2, " pt", |v| {
                    content_update(e, ContentSizing::Text(make(v)))
                });
                name(ui, &r, label);
            });
        }
        ContentSizing::Qr(ModuleSize::Fixed(dots)) => {
            let blockers: Vec<Option<String>> = (1..=QR_MAX_MODULE_SIZE)
                .map(|d| module_blocker(form, id, d))
                .collect();
            if let Some(d) = module_combo(ui, id, dots, form.dpi(), &blockers, width) {
                let qr = ModuleSize::Fixed(d);
                form.immediate
                    .push(content_update(e, ContentSizing::Qr(qr)));
            }
        }
        _ => {}
    }
}

/// Returns why a QR code `id` with modules of `dots` cannot fit the
/// printable height: its code, quiet zone included, as encoded for the
/// shown data row. `None` when it fits or without render facts or tape.
fn module_blocker(form: &Form<'_>, id: &str, dots: u8) -> Option<String> {
    let Some(FactsKind::Qr(f)) = form.preview.facts_of(id).map(|f| &f.kind) else {
        return None;
    };
    let (pins, dpi) = (form.printable_dots()?, form.dpi()?);
    let side = (f.modules + 2 * f.quiet_zone) * usize::from(dots);
    // Rounded apart like validation messages, so the two never show equal.
    (side > pins as usize).then(|| {
        format!(
            "Needs {:.2} mm, printable height {:.2} mm",
            ceil_mm(dots_to_mm(side as f64, dpi)),
            floor_mm(dots_to_mm(f64::from(pins), dpi))
        )
    })
}

/// Shows the module size as a combo box `width` wide: the dots in the box,
/// the dots with their size at `dpi` in the list. Sizes with a reason in
/// `blockers` (indexed from 1 dot) are disabled, the reason on hover; the
/// current size stays selectable, so it shows.
fn module_combo(
    ui: &mut Ui,
    id: &str,
    current: u8,
    dpi: Option<u32>,
    blockers: &[Option<String>],
    width: f32,
) -> Option<u8> {
    let mut sel = current;
    let options = module_size_options(dpi);
    let hover = options
        .iter()
        .find(|(d, _)| *d == current)
        .map_or_else(String::new, |(_, t)| {
            format!("Printer dots per module: {t}")
        });
    let r = fixed_combo(
        ui,
        egui::ComboBox::from_id_salt(("module-size", id)),
        &dots_text(current),
        width,
        |ui| {
            for (d, t) in &options {
                let blocker = blockers.get(usize::from(*d) - 1).cloned().flatten();
                let selected = sel == *d;
                let r = ui.add_enabled(
                    blocker.is_none() || *d == current,
                    egui::Button::selectable(selected, t),
                );
                let r = match blocker {
                    Some(b) => r.on_hover_text(&b).on_disabled_hover_text(b),
                    None => r,
                };
                if r.clicked() {
                    sel = *d;
                }
            }
        },
    )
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
    let r = fixed_combo(
        ui,
        egui::ComboBox::from_id_salt(("content-mode", id)),
        text(current).0,
        width,
        |ui| {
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
        },
    )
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
    (1..=QR_MAX_MODULE_SIZE)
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
    let r = fixed_combo(ui, egui::ComboBox::from_id_salt(salt), text, width, |ui| {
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

/// Returns the `set_layout` command that switches the auto layout of frame
/// `id` on or off. Off leaves the children's positions to the workspace,
/// which takes them from the label laid out for the shown row.
fn set_layout(id: &str, layout: Option<AutoLayout>) -> Command {
    Command::SetLayout {
        id: id.to_owned(),
        layout,
        placements: Vec::new(),
    }
}

/// Returns the default layout in direction `d`.
fn layout_in(d: LayoutDirection) -> AutoLayout {
    match d {
        LayoutDirection::Horizontal => AutoLayout::Horizontal(LineLayout::default()),
        LayoutDirection::Vertical => AutoLayout::Vertical(LineLayout::default()),
    }
}

/// Returns the name `a` has in a layout patch.
fn align_value(a: CrossAlign) -> Value {
    match a {
        CrossAlign::Start => json!(RowAlign::Start),
        CrossAlign::Center => json!(RowAlign::Center),
        CrossAlign::End => json!(RowAlign::End),
        CrossAlign::Baseline => json!(RowAlign::Baseline),
    }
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
pub(crate) fn auto_layout_section(ui: &mut Ui, form: &mut Form<'_>, e: ElementRef<'_>) {
    let ElementKind::Frame(g) = e.kind() else {
        return;
    };
    let id = e.id();
    theme::section_heading(ui, "Auto layout");
    let l = g.arrangement.layout();
    grid("auto-layout-grid").show(ui, |ui| {
        row_label(ui, "Direction");
        let width = ui.available_width();
        let chosen = combo(
            ui,
            ("layout-direction", id),
            "Direction",
            "Off: children keep the bounds they have now in the file",
            l.map(AutoLayout::direction),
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
            (Some(None), _) => form.immediate.push(set_layout(id, None)),
            (Some(Some(d)), None) => form.immediate.push(set_layout(id, Some(layout_in(d)))),
            (Some(Some(d)), Some(l)) => {
                let direction = match d {
                    LayoutDirection::Horizontal => json!("horizontal"),
                    LayoutDirection::Vertical => json!("vertical"),
                };
                let mut patch = json!({ "direction": direction });
                // A column has no baseline: it aligns at the start instead.
                if d == LayoutDirection::Vertical && l.align() == CrossAlign::Baseline {
                    patch["align"] = json!(ColumnAlign::Start);
                }
                form.immediate.push(layout_update(id, patch));
            }
        }
        let Some(l) = l else {
            return;
        };

        let label = row_label(ui, "Gap");
        let field = form
            .number(
                ui,
                ("gap", id),
                l.gap(),
                0.0..=f64::INFINITY,
                0.05,
                " mm",
                |v| layout_update(id, json!({ "gap": v })),
            )
            .labelled_by(label);
        if l.justify() == Justify::SpaceBetween {
            field.on_hover_text("Least space between children");
        }
        ui.end_row();

        padding_rows(ui, form, id, l);

        let horizontal = l.direction() == LayoutDirection::Horizontal;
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
            if let Some(j) = icon_row(ui, l.justify(), &options) {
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
            if let Some(a) = icon_row(ui, l.align(), &options) {
                form.immediate
                    .push(layout_update(id, json!({ "align": align_value(a) })));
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
fn justify_blocker(form: &Form<'_>, e: ElementRef<'_>, l: &AutoLayout) -> Option<&'static str> {
    let resolved = form.preview.resolved()?;
    let axis = usize::from(l.direction() == LayoutDirection::Vertical);
    let frame = resolved.bounds(e.id())?;
    let padding = l.padding();
    let pad = if axis == 0 {
        padding.left + padding.right
    } else {
        padding.top + padding.bottom
    };
    let children = e.children();
    let mut used = l.gap() * children.len().saturating_sub(1) as f64;
    for c in children.iter() {
        used += extent(resolved.bounds(c.id())?, axis);
    }
    if extent(frame, axis) - pad - used > FREE_MM {
        return None;
    }
    let fill = children
        .iter()
        .any(|c| matches!(rule_of(c, axis), SizeRule::Fill(_)));
    let hug = matches!(rule_of(e, axis), SizeRule::Hug(_));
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
    let p = l.padding();
    let equal = p.left == p.right && p.left == p.top && p.left == p.bottom;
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
            p.left,
            0.0..=f64::INFINITY,
            0.05,
            " mm",
            |v| {
                let all = json!({ "left": v, "right": v, "top": v, "bottom": v });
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
            ("left", icon::ARROW_LINE_LEFT, "Left"),
            ("right", icon::ARROW_LINE_RIGHT, "Right"),
        ],
        [
            ("top", icon::ARROW_LINE_UP, "Top"),
            ("bottom", icon::ARROW_LINE_DOWN, "Bottom"),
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
                    "left" => p.left,
                    "right" => p.right,
                    "top" => p.top,
                    _ => p.bottom,
                };
                form.number(
                    ui,
                    ("padding-side", key, id),
                    value,
                    0.0..=f64::INFINITY,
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
    use crate::test_tree::{auto, auto_group, rect, template};
    use stripsmith_model::{FrameProps, FreeRule, Limits, Size};

    /// Returns a template with group `group-1` named `name` in direction
    /// `dir`, fixed on both axes, holding `rect-1` with fill width.
    fn fill_in(dir: LayoutDirection, name: &str) -> Template {
        let mut t = template(12.0);
        let child = auto(
            "rect-1",
            Size {
                width: SizeRule::fill(),
                height: SizeRule::Fixed(3.0),
            },
            ElementKind::Frame(FrameProps::rectangle()),
        );
        let mut g = auto_group(
            "group-1",
            [0.0, 0.0, 30.0, 8.0],
            layout_in(dir),
            vec![child],
        );
        g.node.name = Some(name.into());
        t.elements.push(g);
        t
    }

    fn hug_width(t: &mut Template) {
        let g = &mut t.elements[0];
        g.size.width = FreeRule::hug();
    }

    /// Hug on a frame works once it holds children.
    #[test]
    fn empty_frame_cannot_hug() {
        let t = fill_in(LayoutDirection::Horizontal, "Row");
        let empty = rect("r", [0.0, 0.0, 5.0, 3.0]);
        assert_eq!(
            hug_blocker(ElementRef::Free(&empty)),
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
        hug_width(&mut hugging);
        assert_eq!(
            mode_hover(&hugging, "rect-1", 0, SizeMode::Fill),
            "Shares the free width of \"Row\" with the other Fill elements"
        );
        let mut hugging = stack.clone();
        hug_width(&mut hugging);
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

    /// Fixed takes the shown size; Hug and Fill keep the limits.
    #[test]
    fn mode_change_sets_one_size() {
        let t = fill_in(LayoutDirection::Horizontal, "Row");
        let e = t.element("rect-1").unwrap();
        let shown = Some(Bounds::new(0.0, 0.0, 17.043, 3.0));
        assert_eq!(
            mode_command(e, 0, SizeMode::Fixed, None, shown),
            Command::SetSize {
                id: "rect-1".into(),
                size: Size::<SizeRule>::fixed(17.04, 3.0),
            }
        );
        let limited = Limits {
            min: Some(2.0),
            max: None,
        };
        assert_eq!(
            set_axis(e, 0, SizeRule::Hug(limited)),
            Command::SetSize {
                id: "rect-1".into(),
                size: Size {
                    width: SizeRule::Hug(limited),
                    height: SizeRule::Fixed(3.0),
                },
            }
        );
    }

    /// Switching a frame's layout off leaves the placements to the
    /// workspace; a direction change keeps the other layout fields.
    #[test]
    fn layout_commands() {
        assert_eq!(
            set_layout("g", None),
            Command::SetLayout {
                id: "g".into(),
                layout: None,
                placements: Vec::new(),
            }
        );
        assert_eq!(align_value(CrossAlign::Baseline), json!("baseline"));
    }
}
