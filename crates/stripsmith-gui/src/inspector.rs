//! Forms of the panels that edit the template and the selection: the
//! [`Form`] every such panel draws with ([`panel`]), and the Properties
//! panel of the selected elements.
//!
//! Continuous edits (dragging a number, typing text) are buffered while the
//! widget is active and applied as one command when the interaction ends,
//! so each interaction is one undo step. The buffer is shared by all
//! panels: an edit ends when its widget is released, or when it is not
//! shown in a pass (selection changed, panel hidden or closed), which
//! [`finish_pass`] checks after every panel ran.

use std::hash::Hash;
use std::ops::RangeInclusive;

use eframe::egui::{self, DragValue, Grid, Id, RichText, ScrollArea, TextEdit, Ui};
use egui_phosphor::regular as icon;
use stripsmith_model::{Command, DeviceProfile, ElementKind, ElementRef, Field, Template};

use stripsmith_app::{DocId, LayoutFacts, field_renames};
use stripsmith_mcp::SharedWorkspace;

use crate::actions::{self, EditAction};
use crate::canvas::PreviewCache;
use crate::fields::{self, FieldRow, RenamePrompt};
use crate::fonts::{self, FontsState};
use crate::from_printer::PrinterView;
use crate::issues;
use crate::layout_form;
use crate::outline;
use crate::products::ProductsState;
use crate::properties;
use crate::resolved;
use crate::state::{Editor, round_mm};
use crate::theme;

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
    /// Row of the Fields table the user works on.
    pub field_row: FieldRow,
    /// Width changes scale the layout (`convert_media`) instead of only
    /// setting the media (`set_media`).
    pub scale_on_width_change: bool,
    /// Selected printer for the buttons of the Media panel; the app writes
    /// it each frame.
    pub printer: PrinterView,
    /// The user clicked "Tape from printer"; the app takes the request.
    pub tape_from_printer: bool,
    /// The user clicked "Print reference sheet"; the app takes the request.
    pub print_reference_sheet: bool,
    /// The auto layout section shows the padding per side.
    pub padding_expanded: bool,
    /// Label sheet presets of the user and their dialogs.
    pub sheet_presets: crate::sheet_presets::PresetsState,
}

impl Default for InspectorState {
    fn default() -> Self {
        Self {
            pending: Vec::new(),
            rename: None,
            field_row: FieldRow::None,
            scale_on_width_change: true,
            printer: PrinterView::default(),
            tape_from_printer: false,
            print_reference_sheet: false,
            padding_expanded: false,
            sheet_presets: Default::default(),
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

    /// Drops the buffered edit of widget `id`, for an edit the user
    /// cancelled.
    pub(crate) fn discard(&mut self, id: Id) {
        self.pending.retain(|p| p.id != id);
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

    /// Removes and returns the commands of edits whose widget was shown
    /// this pass and is no longer active.
    fn take_released(&mut self) -> Vec<Command> {
        let mut done = Vec::new();
        self.pending.retain(|p| {
            let released = p.seen && !p.active;
            if released {
                done.push(p.command.clone());
            }
            !released
        });
        done
    }

    /// Removes and returns the commands of finished edits: widgets no
    /// longer active, or not shown this pass. Starts the next pass for
    /// the edits that stay.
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

/// Collects commands during one pass of a panel.
pub(crate) struct Form<'a> {
    pub state: &'a mut InspectorState,
    /// Commands of discrete edits (combo boxes, checkboxes), applied after
    /// the pass, each as its own undo step.
    pub immediate: Vec<Command>,
    /// Fields of the template, for placeholder hints and the insert menu.
    pub fields: Vec<Field>,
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
    /// Profile of the document's device; `None` for an unknown device.
    pub profile: Option<&'a DeviceProfile>,
    /// Printable area of the template's tape or page; `None` for media
    /// the editor cannot lay out.
    pub layout: Option<LayoutFacts>,
    /// Element to select instead of the current selection.
    pub select: Option<String>,
}

impl Form<'_> {
    /// Returns the resolution across the tape or of the page, dots per
    /// inch.
    pub fn dpi(&self) -> Option<u32> {
        self.layout.as_ref().map(|l| l.resolution)
    }

    /// Returns the printable height in dots: the head pins of tape, the
    /// dots between a page's top and bottom margins.
    pub fn printable_dots(&self) -> Option<u32> {
        self.layout.as_ref().map(|l| l.printable_dots)
    }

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
                // Clamping a shown value would edit the template without
                // any input; the range limits entered values only.
                .clamp_existing_to_range(false)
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

    /// Shows a field for a whole number.
    pub fn count(
        &mut self,
        ui: &mut Ui,
        key: impl Hash + std::fmt::Debug,
        model: u32,
        range: RangeInclusive<u32>,
        make: impl FnOnce(u32) -> Command,
    ) -> egui::Response {
        let id = Self::key_id(key);
        let mut v = match self.state.buffered(id) {
            Some(Buffered::Num(v)) => *v as u32,
            _ => model,
        };
        let r = ui.add(
            DragValue::new(&mut v)
                .range(range)
                // As in `number`: the range limits entered values only.
                .clamp_existing_to_range(false)
                .speed(0.05),
        );
        if r.changed() {
            self.state.store(id, Buffered::Num(f64::from(v)), make(v));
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
                .range(0.0..=f64::INFINITY)
                .clamp_existing_to_range(false)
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

/// Shows one panel of the template or the selection in a vertical
/// scroll area, with a [`Form`] as [`form_pass`] runs it.
pub(crate) fn panel(
    ui: &mut Ui,
    editor: &mut Editor,
    salt: &str,
    body: impl FnOnce(&mut Ui, &mut Form<'_>, &Template),
) {
    form_pass(ui, editor, |ui, form, t| {
        ScrollArea::vertical()
            .id_salt(("panel-scroll", salt))
            .auto_shrink([false, false])
            .show(ui, |ui| body(ui, form, t));
    });
}

/// Builds a [`Form`] over `editor`, runs `body` with it and the template
/// in `ui`, then applies what `body` recorded, in the order of the pass:
/// released buffered edits, discrete edits, then the requests. Panels
/// that lay out their own scroll areas call it directly.
pub(crate) fn form_pass(
    ui: &mut Ui,
    editor: &mut Editor,
    body: impl FnOnce(&mut Ui, &mut Form<'_>, &Template),
) {
    let template = editor.template().clone();
    let profile = editor.profile();
    // From the cached template: frames never wait for the workspace lock.
    let layout = stripsmith_app::layout_of(&template).ok();
    let doc = editor.doc.clone();
    // Lists fonts once per document, for the font selector and the font
    // status of the Fonts panel.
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
        fields: template.fields.clone(),
        workspace,
        doc: &doc,
        fonts,
        products,
        replace_image: None,
        action: None,
        embed_fonts: false,
        preview,
        profile: profile.as_ref(),
        layout,
        select: None,
    };
    body(ui, &mut form, &template);
    let Form {
        immediate,
        replace_image,
        action,
        embed_fonts,
        select,
        ..
    } = form;
    let released = editor.inspector.take_released();
    apply_edits(editor, released);
    let renames = field_renames(&template.fields, &editor.template().fields);
    for mut cmd in immediate {
        fields::follow_renames(&mut cmd, &renames);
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

/// Applies the buffered edits that ended in this pass and were not
/// applied by their panel: the widget was not shown (selection changed,
/// panel hidden or closed). Runs once per pass, after every panel.
pub fn finish_pass(editor: &mut Editor) {
    let finished = editor.inspector.take_finished();
    apply_edits(editor, finished);
}

/// Applies finished buffered edits, each as its own undo step; a field
/// rename whose old name placeholders use waits for the rename prompt.
fn apply_edits(editor: &mut Editor, commands: Vec<Command>) {
    for cmd in commands {
        if let Some(prompt) = fields::rename_prompt(&cmd, editor.template()) {
            editor.inspector.rename = Some(prompt);
        } else {
            editor.apply(vec![cmd]);
        }
    }
}

/// Shows the Properties panel: the selected element's properties, the
/// arrange actions of several, or a hint without a selection.
pub fn show_properties(ui: &mut Ui, editor: &mut Editor) {
    let selection = editor.selection.clone();
    panel(ui, editor, "properties", |ui, form, t| {
        match selection.as_slice() {
            [] => hint(ui, "Select an element to edit its properties"),
            [id] => match t.element(id) {
                Some(e) => element_section(ui, form, t, e),
                None => hint(ui, "No element selected"),
            },
            ids => {
                ui.label(format!("{} elements selected", ids.len()));
                ui.add_space(6.0);
                arrange_section(ui, form);
            }
        }
    });
}

/// Shows `text` in weak colour, for a panel with nothing to edit.
fn hint(ui: &mut Ui, text: &str) {
    let p = theme::current(ui);
    ui.label(RichText::new(text).color(p.text_weak));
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

/// Shows `combo` with `text` selected, exactly `width` wide: a longer text
/// ends with an ellipsis and shows in full on hover, so long values keep
/// the inspector's columns.
pub(crate) fn fixed_combo<R>(
    ui: &mut Ui,
    combo: egui::ComboBox,
    text: &str,
    width: f32,
    contents: impl FnOnce(&mut Ui) -> R,
) -> egui::InnerResponse<Option<R>> {
    // Truncation follows the available width, not the combo's own width.
    let mut inner = ui
        .scope(|ui| {
            ui.set_max_width(width);
            combo
                .selected_text(text)
                .width(width)
                .truncate()
                .show_ui(ui, contents)
        })
        .inner;
    if combo_text_width(ui, text) > width {
        inner.response = inner.response.on_hover_text(text);
    }
    inner
}

/// Returns the width a combo box needs to show `text` in full.
pub(crate) fn combo_text_width(ui: &Ui, text: &str) -> f32 {
    let s = ui.spacing();
    let font = egui::TextStyle::Button.resolve(ui.style());
    let text_w = ui
        .painter()
        .layout_no_wrap(text.to_owned(), font, egui::Color32::PLACEHOLDER)
        .size()
        .x;
    text_w + 2.0 * s.button_padding.x + s.icon_width + s.icon_spacing
}

pub(crate) fn grid(id: &str) -> Grid {
    Grid::new(id)
        .num_columns(2)
        .spacing([10.0, 8.0])
        .min_col_width(72.0)
}

fn element_section(ui: &mut Ui, form: &mut Form<'_>, t: &Template, e: ElementRef<'_>) {
    let p = theme::current(ui);
    let parent = t.parent_of(e.id()).ok().flatten();
    ui.horizontal(|ui| {
        ui.label(
            RichText::new(outline::element_icon(e.node()))
                .size(18.0)
                .color(p.accent),
        );
        ui.label(RichText::new(kind_name(e.kind())).family(theme::semibold()));
        ui.label(RichText::new(e.id()).color(p.text_weak).small());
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
    if !matches!(e.kind(), ElementKind::Barcode(_) | ElementKind::Qr(_)) {
        let issues: Vec<_> = form.preview.issues_of(e.id()).collect();
        issues::inline(ui, &issues);
    }
    ui.add_space(6.0);
    let id = e.id().to_owned();
    theme::section_heading(ui, "Element");
    grid("element-grid").show(ui, |ui| {
        let label = row_label(ui, "Name");
        form.text(ui, ("name", &id), e.name().unwrap_or(""), false, |s| {
            Command::RenameElement {
                id: id.clone(),
                name: (!s.trim().is_empty()).then_some(s),
            }
        })
        .labelled_by(label);
        ui.end_row();
    });

    layout_form::position_size_section(ui, form, t, e);
    layout_form::auto_layout_section(ui, form, e);
    properties::show(ui, form, e);
    ui.add_space(6.0);
    arrange_section(ui, form);
}
