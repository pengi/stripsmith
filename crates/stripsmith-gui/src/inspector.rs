//! Right panel: properties of the selected element, or the template
//! settings when nothing is selected.
//!
//! Continuous edits (dragging a number, typing text) are buffered while the
//! widget is active and applied as one command when the interaction ends,
//! so each interaction is one undo step.

use std::hash::Hash;
use std::ops::RangeInclusive;

use eframe::egui::{self, DragValue, Grid, Id, RichText, ScrollArea, TextEdit, Ui};
use egui_phosphor::regular as icon;
use stripsmith_model::{
    Command, DeviceProfile, Element, ElementKind, LabelLength, Margins, Requirements, Template,
    device_profiles, resolutions,
};

use stripsmith_app::DocId;
use stripsmith_mcp::SharedWorkspace;

use crate::actions::{self, EditAction};
use crate::canvas::PreviewCache;
use crate::fields::{self, RenamePrompt};
use crate::fonts::{self, FontsState};
use crate::from_printer::PrinterView;
use crate::issues;
use crate::layout_form;
use crate::outline;
use crate::products::{self, ProductsState};
use crate::properties;
use crate::resolved;
use crate::state::{Editor, round_mm};
use crate::theme;

/// Width of the inspector panel, points.
pub const WIDTH: f32 = 304.0;

#[derive(Debug, Clone, PartialEq)]
enum Buffered {
    Num(f64),
    Text(String),
}

/// Edit held back while its widget is active.
#[derive(Debug, Clone)]
struct Pending {
    id: Id,
    value: Buffered,
    command: Command,
    /// The widget was shown this frame.
    seen: bool,
    /// The widget was active (dragged or focused) this frame.
    active: bool,
}

/// Inspector state between frames.
#[derive(Debug, Clone)]
pub struct InspectorState {
    pending: Vec<Pending>,
    /// Field rename waiting for the placeholder question.
    pub rename: Option<RenamePrompt>,
    /// Width changes scale the layout (`convert_to_tape`) instead of only
    /// setting the tape (`set_tape`).
    pub scale_on_width_change: bool,
    /// Selected printer for the "Tape from printer" button; the app
    /// writes it each frame.
    pub printer: PrinterView,
    /// The user clicked "Tape from printer"; the app takes the request.
    pub tape_from_printer: bool,
    /// The auto layout section shows the padding per side.
    pub padding_expanded: bool,
}

impl Default for InspectorState {
    fn default() -> Self {
        Self {
            pending: Vec::new(),
            rename: None,
            scale_on_width_change: true,
            printer: PrinterView::default(),
            tape_from_printer: false,
            padding_expanded: false,
        }
    }
}

impl InspectorState {
    fn buffered(&self, id: Id) -> Option<&Buffered> {
        self.pending.iter().find(|p| p.id == id).map(|p| &p.value)
    }

    fn store(&mut self, id: Id, value: Buffered, command: Command) {
        self.pending.retain(|p| p.id != id);
        self.pending.push(Pending {
            id,
            value,
            command,
            seen: true,
            active: true,
        });
    }

    fn touch(&mut self, id: Id, active: bool) {
        if let Some(p) = self.pending.iter_mut().find(|p| p.id == id) {
            p.seen = true;
            p.active = active;
        }
    }

    /// Returns whether an edit is buffered; the canvas and shortcuts wait
    /// for it.
    pub fn has_pending(&self) -> bool {
        !self.pending.is_empty()
    }

    /// Removes and returns the commands of all buffered edits, finished or
    /// not.
    pub fn take_all(&mut self) -> Vec<Command> {
        self.pending.drain(..).map(|p| p.command).collect()
    }

    /// Removes and returns the commands of finished edits: widgets no
    /// longer active, or not shown this frame (selection changed).
    fn take_finished(&mut self) -> Vec<Command> {
        let mut done = Vec::new();
        self.pending.retain_mut(|p| {
            if p.seen && p.active {
                p.seen = false;
                true
            } else {
                done.push(p.command.clone());
                false
            }
        });
        done
    }
}

/// Collects commands during one inspector pass.
pub(crate) struct Form<'a> {
    pub state: &'a mut InspectorState,
    /// Commands of discrete edits (combo boxes, checkboxes), applied after
    /// the pass, each as its own undo step.
    pub immediate: Vec<Command>,
    /// Field names of the template, for placeholder hints.
    pub fields: Vec<String>,
    /// Workspace and document, for font samples.
    pub workspace: &'a SharedWorkspace,
    pub doc: &'a DocId,
    pub fonts: &'a mut FontsState,
    pub products: &'a mut ProductsState,
    /// Element whose image asset the user asked to replace.
    pub replace_image: Option<String>,
    /// Edit action chosen from the inspector's buttons.
    pub action: Option<EditAction>,
    /// The user asked to embed the template's fonts.
    pub embed_fonts: bool,
    /// Issues and render facts of the current revision.
    pub preview: &'a PreviewCache,
    /// Printer resolution across the tape, dots per inch.
    pub dpi: Option<u32>,
    /// Element to select instead of the current selection.
    pub select: Option<String>,
}

impl Form<'_> {
    /// Returns the widget id of an inspector field key.
    pub fn key_id(key: impl Hash + std::fmt::Debug) -> Id {
        Id::unique(("inspector", key))
    }

    /// Returns the buffered text of a field still being edited.
    pub fn current_text(&self, id: Id) -> Option<String> {
        match self.state.buffered(id) {
            Some(Buffered::Text(s)) => Some(s.clone()),
            _ => None,
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn number(
        &mut self,
        ui: &mut Ui,
        key: impl Hash + std::fmt::Debug,
        model: f64,
        range: RangeInclusive<f64>,
        speed: f64,
        suffix: &str,
        make: impl FnOnce(f64) -> Command,
    ) -> egui::Response {
        let id = Self::key_id(key);
        let mut v = match self.state.buffered(id) {
            Some(Buffered::Num(v)) => *v,
            _ => model,
        };
        let r = ui.add(
            DragValue::new(&mut v)
                .range(range)
                .speed(speed)
                .max_decimals(2)
                .suffix(suffix),
        );
        if r.changed() {
            let v = round_mm(v);
            self.state.store(id, Buffered::Num(v), make(v));
        }
        self.state.touch(id, r.dragged() || r.has_focus());
        r
    }

    /// Shows a length field in mm for an optional value; 0 stands for no
    /// value and shows as "none".
    pub fn optional_number(
        &mut self,
        ui: &mut Ui,
        key: impl Hash + std::fmt::Debug,
        model: Option<f64>,
        speed: f64,
        make: impl FnOnce(Option<f64>) -> Command,
    ) -> egui::Response {
        let id = Self::key_id(key);
        let mut v = match self.state.buffered(id) {
            Some(Buffered::Num(v)) => *v,
            _ => model.unwrap_or(0.0),
        };
        let r = ui.add(
            DragValue::new(&mut v)
                .range(0.0..=1000.0)
                .speed(speed)
                .custom_formatter(|v, _| {
                    if v == 0.0 {
                        "none".to_owned()
                    } else {
                        format!("{} mm", round_mm(v))
                    }
                })
                .custom_parser(|s| {
                    let s = s.trim().trim_end_matches("mm").trim();
                    if s.is_empty() || s.eq_ignore_ascii_case("none") {
                        Some(0.0)
                    } else {
                        s.parse().ok()
                    }
                }),
        );
        if r.changed() {
            let v = round_mm(v);
            self.state
                .store(id, Buffered::Num(v), make((v > 0.0).then_some(v)));
        }
        self.state.touch(id, r.dragged() || r.has_focus());
        r
    }

    pub fn text(
        &mut self,
        ui: &mut Ui,
        key: impl Hash + std::fmt::Debug,
        model: &str,
        multiline: bool,
        make: impl FnOnce(String) -> Command,
    ) -> egui::Response {
        let id = Self::key_id(key);
        let mut s = match self.state.buffered(id) {
            Some(Buffered::Text(s)) => s.clone(),
            _ => model.to_owned(),
        };
        let edit = if multiline {
            TextEdit::multiline(&mut s).desired_rows(3)
        } else {
            TextEdit::singleline(&mut s)
        };
        let r = ui.add(edit.id(id).desired_width(f32::INFINITY));
        if r.changed() {
            self.state.store(id, Buffered::Text(s.clone()), make(s));
        }
        self.state.touch(id, r.has_focus());
        r
    }
}

/// Shows the inspector and applies its edits.
pub fn show(ui: &mut Ui, editor: &mut Editor) {
    let template = editor.template().clone();
    let profile = editor.profile();
    let selection = editor.selection.clone();
    let embedded: Vec<(String, usize)> = editor
        .ws()
        .document(&editor.doc)
        .map(|d| {
            d.resources
                .fonts
                .iter()
                .map(|(name, data)| (name.clone(), data.len()))
                .collect()
        })
        .unwrap_or_default();
    let doc = editor.doc.clone();
    // Lists fonts once per document, for the selector and the font status
    // of the template settings.
    editor.fonts.families(&editor.workspace, &doc);
    let Editor {
        inspector,
        workspace,
        fonts,
        products,
        preview,
        ..
    } = editor;
    let mut form = Form {
        state: inspector,
        immediate: Vec::new(),
        fields: template.fields.iter().map(|f| f.name.clone()).collect(),
        workspace,
        doc: &doc,
        fonts,
        products,
        replace_image: None,
        action: None,
        embed_fonts: false,
        preview,
        dpi: profile.as_ref().map(|p| p.dpi_y),
        select: None,
    };
    ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| match selection.as_slice() {
            [] => template_section(ui, &mut form, &template, profile.as_ref(), &embedded),
            [id] => match template.element(id) {
                Some(e) => element_section(ui, &mut form, &template, e),
                None => {
                    ui.label("No element selected");
                }
            },
            ids => {
                theme::section_heading(ui, "Selection");
                ui.label(format!("{} elements selected", ids.len()));
                ui.add_space(6.0);
                arrange_section(ui, &mut form);
            }
        });
    let Form {
        immediate,
        replace_image,
        action,
        embed_fonts,
        select,
        ..
    } = form;
    let finished = editor.inspector.take_finished();
    for cmd in finished {
        if let Some(prompt) = fields::rename_prompt(&cmd, &template) {
            editor.inspector.rename = Some(prompt);
        } else {
            editor.apply(vec![cmd]);
        }
    }
    for cmd in immediate {
        editor.apply(vec![cmd]);
    }
    if let Some(id) = replace_image {
        properties::replace_image(editor, &id);
    }
    if let Some(action) = action {
        actions::perform(ui.ctx(), editor, action);
    }
    if embed_fonts {
        fonts::embed(editor);
    }
    if let Some(id) = select {
        editor.select(&id, false);
    }
}

/// Shows rotate, z-order, duplicate and delete for the selection.
fn arrange_section(ui: &mut Ui, form: &mut Form<'_>) {
    theme::section_heading(ui, "Arrange");
    ui.horizontal_wrapped(|ui| {
        ui.spacing_mut().item_spacing.x = 2.0;
        if let Some(a) = actions::arrange_buttons(ui, true) {
            form.action = Some(a);
        }
        let tip = EditAction::Delete.tooltip();
        if ui.add(theme::IconButton::new(icon::TRASH, &tip)).clicked() {
            form.action = Some(EditAction::Delete);
        }
    });
}

fn kind_name(kind: &ElementKind) -> &'static str {
    match kind {
        ElementKind::Text(_) => "Text",
        ElementKind::Barcode(_) => "Barcode",
        ElementKind::Qr(_) => "QR code",
        ElementKind::Image(_) => "Image",
        ElementKind::Frame(_) => "Frame",
        ElementKind::Line(_) => "Line",
    }
}

/// Shows a row label and returns its id, which labels the row's widget
/// for screen readers.
pub(crate) fn row_label(ui: &mut Ui, text: &str) -> Id {
    let p = theme::current(ui);
    ui.label(RichText::new(text).color(p.text_weak)).id
}

pub(crate) fn grid(id: &str) -> Grid {
    Grid::new(id)
        .num_columns(2)
        .spacing([10.0, 8.0])
        .min_col_width(72.0)
}

fn element_section(ui: &mut Ui, form: &mut Form<'_>, t: &Template, e: &Element) {
    let p = theme::current(ui);
    let parent = t.parent_of(&e.id).ok().flatten();
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(outline::element_icon(e))
                .size(18.0)
                .color(p.accent),
        );
        ui.label(RichText::new(kind_name(&e.kind)).family(theme::semibold()));
        ui.label(RichText::new(&e.id).color(p.text_weak).small());
        if let Some(parent) = parent {
            ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                let tip = format!("Select parent frame `{}`", resolved::display_name(parent));
                if ui
                    .add(theme::IconButton::new(icon::ARROW_ELBOW_LEFT_UP, &tip))
                    .clicked()
                {
                    form.select = Some(parent.id.clone());
                }
            });
        }
    });
    // Barcodes and QR codes show their issues under the data field.
    if !matches!(e.kind, ElementKind::Barcode(_) | ElementKind::Qr(_)) {
        let issues: Vec<_> = form.preview.issues_of(&e.id).collect();
        issues::inline(ui, &issues);
    }
    ui.add_space(6.0);
    let id = e.id.clone();
    theme::section_heading(ui, "Element");
    grid("element-grid").show(ui, |ui| {
        let label = row_label(ui, "Name");
        form.text(
            ui,
            ("name", &id),
            e.name.as_deref().unwrap_or(""),
            false,
            |s| Command::RenameElement {
                id: id.clone(),
                name: (!s.trim().is_empty()).then_some(s),
            },
        )
        .labelled_by(label);
        ui.end_row();
    });

    layout_form::position_size_section(ui, form, t, e);
    layout_form::auto_layout_section(ui, form, e);
    properties::show(ui, form, e);
    ui.add_space(6.0);
    arrange_section(ui, form);
}

/// Shows the "Enforce at print" checkboxes; returns the requirements
/// after a click. "Tape colour" stands for both colour fields of the
/// model, which files and MCP may set apart: then it shows neither state,
/// and a click enforces both.
fn enforce_checkboxes(ui: &mut Ui, current: &Requirements) -> Option<Requirements> {
    let mut req = *current;
    ui.checkbox(&mut req.enforce_media, "Tape type")
        .on_hover_text("Refuses printing on another tape type unless overridden");
    let mixed = req.enforce_tape_color != req.enforce_text_color;
    let mut colour = req.enforce_tape_color && req.enforce_text_color;
    let hover = match (req.enforce_tape_color, req.enforce_text_color) {
        (true, false) => "Only the tape colour is enforced; a click enforces both",
        (false, true) => "Only the text colour is enforced; a click enforces both",
        _ => "Refuses printing on other tape or text colours unless overridden",
    };
    let r = ui.add(egui::Checkbox::new(&mut colour, "Tape colour").indeterminate(mixed));
    if mixed {
        ui.ctx()
            .accesskit_node_builder(r.id, |n| n.set_toggled(egui::accesskit::Toggled::Mixed));
    }
    if r.on_hover_text(hover).clicked() {
        req.enforce_tape_color = colour;
        req.enforce_text_color = colour;
    }
    (req != *current).then_some(req)
}

/// Shows the resolution selector, outlined in `outline` when it differs
/// from the selected printer's; returns the new resolution when the user
/// picks another one. The hover text names the models of each resolution.
fn resolution_combo(ui: &mut Ui, current: u32, outline: Option<egui::Color32>) -> Option<u32> {
    let mut sel = current;
    let profiles = device_profiles();
    let models = |dpi: u32| {
        profiles
            .iter()
            .filter(|p| p.dpi() == dpi)
            .map(|p| p.model.as_str())
            .collect::<Vec<_>>()
            .join(", ")
    };
    let hover: Vec<String> = resolutions()
        .into_iter()
        .map(|dpi| format!("{dpi} dpi: {}", models(dpi)))
        .collect();
    let response = egui::ComboBox::from_id_salt("template-dpi")
        .selected_text(format!("{current} dpi"))
        .width(150.0)
        .show_ui(ui, |ui| {
            for dpi in resolutions() {
                ui.selectable_value(&mut sel, dpi, format!("{dpi} dpi"));
            }
        })
        .response;
    // The heading above names the combo for the eye; screen readers and
    // tests get the plain word.
    ui.ctx()
        .accesskit_node_builder(response.id, |n| n.set_label("Resolution"));
    if let Some(color) = outline
        && ui.is_rect_visible(response.rect)
    {
        ui.painter().rect_stroke(
            response.rect,
            ui.visuals().widgets.inactive.corner_radius,
            egui::Stroke::new(theme::ALERT_OUTLINE, color),
            egui::StrokeKind::Inside,
        );
    }
    response.on_hover_text(format!(
        "Printer resolution the label is designed for; sets the printable area\n{}",
        hover.join("\n")
    ));
    (sel != current).then_some(sel)
}

fn template_section(
    ui: &mut Ui,
    form: &mut Form<'_>,
    t: &Template,
    profile: Option<&DeviceProfile>,
    embedded: &[(String, usize)],
) {
    let p = theme::current(ui);
    ui.horizontal(|ui| {
        ui.label(RichText::new(icon::TAG).size(18.0).color(p.accent));
        ui.label(RichText::new("Template").family(theme::semibold()));
    });
    ui.add_space(6.0);

    theme::section_heading(ui, "General");
    grid("general-grid").show(ui, |ui| {
        let label = row_label(ui, "Name");
        form.text(ui, "template-name", &t.name, false, |s| {
            Command::RenameTemplate { name: s }
        })
        .labelled_by(label);
        ui.end_row();
    });

    let warnings = form.state.printer.warnings(&p);
    theme::section_heading_icon(ui, "Target tape", warnings.tape.as_ref());
    // The editor's profile is the reference pin table of the template's
    // resolution, which every printer of that resolution shares.
    let target = format!("{} dpi printers", t.dpi);
    let opts = products::SelectorOptions {
        target: &target,
        salt: "inspector",
        locked_width: None,
        from_printer: Some(&form.state.printer),
        outlines: warnings.outlines,
    };
    let selection = products::tape_selector(ui, form.products, &t.tape, profile, &opts);
    if selection.from_printer {
        form.state.tape_from_printer = true;
    }
    if let Some(pick) = selection.pick
        && pick.spec != t.tape
    {
        form.immediate.push(products::spec_command(
            t,
            pick.spec,
            form.state.scale_on_width_change,
        ));
    }
    ui.add_space(4.0);
    ui.checkbox(&mut form.state.scale_on_width_change, "Scale layout")
        .on_hover_text("Scales bounds and font sizes with the printable height");

    theme::section_heading_icon(ui, "Resolution", warnings.resolution.as_ref());
    if let Some(dpi) = resolution_combo(ui, t.dpi, warnings.resolution_outline) {
        form.immediate.push(Command::SetDpi { dpi });
    }

    theme::section_heading(ui, "Enforce at print");
    if let Some(requirements) = enforce_checkboxes(ui, &t.requirements) {
        form.immediate
            .push(Command::SetRequirements { requirements });
    }

    theme::section_heading(ui, "Length");
    let length_mm = form
        .preview
        .resolved
        .as_ref()
        .map_or_else(|| t.label_length_mm(), |r| r.length_mm);
    grid("length-grid").show(ui, |ui| {
        row_label(ui, "Mode");
        let fixed = matches!(t.length, LabelLength::Fixed { .. });
        let mut fixed_sel = fixed;
        ui.horizontal(|ui| {
            ui.selectable_value(&mut fixed_sel, false, "Auto");
            ui.selectable_value(&mut fixed_sel, true, "Fixed");
        });
        if fixed_sel != fixed {
            let length = if fixed_sel {
                LabelLength::Fixed {
                    mm: round_mm(length_mm),
                }
            } else {
                LabelLength::Auto { min_mm: 0.0 }
            };
            form.immediate.push(Command::SetLength { length });
        }
        ui.end_row();
        match t.length {
            LabelLength::Fixed { mm } => {
                let label = row_label(ui, "Length");
                form.number(ui, "length-fixed", mm, 1.0..=1000.0, 0.1, " mm", |v| {
                    Command::SetLength {
                        length: LabelLength::Fixed { mm: v },
                    }
                })
                .labelled_by(label);
            }
            LabelLength::Auto { min_mm } => {
                let label = row_label(ui, "Minimum");
                form.number(ui, "length-min", min_mm, 0.0..=1000.0, 0.1, " mm", |v| {
                    Command::SetLength {
                        length: LabelLength::Auto { min_mm: v },
                    }
                })
                .labelled_by(label);
                ui.end_row();
                let label = row_label(ui, "Current");
                ui.label(format!("{length_mm:.1} mm"))
                    .on_hover_text("Length with the shown data row")
                    .labelled_by(label);
            }
        }
        ui.end_row();
        let label = row_label(ui, "Margins");
        let m = t.margins;
        ui.horizontal(|ui| {
            form.number(
                ui,
                "margin-lead",
                m.leading_mm,
                0.0..=100.0,
                0.1,
                " mm",
                |v| Command::SetMargins {
                    margins: Margins { leading_mm: v, ..m },
                },
            )
            .labelled_by(label);
            form.number(
                ui,
                "margin-trail",
                m.trailing_mm,
                0.0..=100.0,
                0.1,
                " mm",
                |v| Command::SetMargins {
                    margins: Margins {
                        trailing_mm: v,
                        ..m
                    },
                },
            )
            .labelled_by(label);
        });
        ui.end_row();
    });

    theme::section_heading(ui, "Cutting");
    let mut half = t.half_cut;
    ui.checkbox(&mut half, "Half cut between labels")
        .on_hover_text("Laminated tape only");
    if half != t.half_cut {
        form.immediate.push(Command::SetHalfCut { enabled: half });
    }

    fields::section(ui, form, t);

    ui.add_space(6.0);
    if fonts::template_section(ui, form.fonts, t, embedded) {
        form.embed_fonts = true;
    }
}
