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
    Color, Command, DeviceProfile, Element, ElementKind, Frame, LabelLength, Margins, MediaKind,
    Rotation, TapeSpec, Template, device_profiles, resolutions,
};

use stripsmith_app::DocId;
use stripsmith_mcp::SharedWorkspace;

use crate::actions::{self, EditAction};
use crate::canvas::PreviewCache;
use crate::fields::{self, RenamePrompt};
use crate::fonts::{self, FontsState};
use crate::issues;
use crate::products::{self, ProductsState};
use crate::properties;
use crate::state::{Editor, round_mm};
use crate::theme;

/// Width of the inspector panel, points.
pub const WIDTH: f32 = 284.0;

pub(crate) const MEDIA: [MediaKind; 7] = [
    MediaKind::Laminated,
    MediaKind::NonLaminated,
    MediaKind::Fabric,
    MediaKind::HeatShrink,
    MediaKind::HeatShrink3To1,
    MediaKind::FlexibleId,
    MediaKind::Satin,
];

const COLORS: [Color; 26] = [
    Color::White,
    Color::Clear,
    Color::Black,
    Color::Red,
    Color::Blue,
    Color::Yellow,
    Color::Green,
    Color::Gold,
    Color::Silver,
    Color::Orange,
    Color::Pink,
    Color::Purple,
    Color::Brown,
    Color::Grey,
    Color::Navy,
    Color::LightBlue,
    Color::LimeGreen,
    Color::FluorescentOrange,
    Color::FluorescentYellow,
    Color::FluorescentGreen,
    Color::FluorescentPink,
    Color::MatteWhite,
    Color::MatteClear,
    Color::MatteSilver,
    Color::SatinGold,
    Color::SatinSilver,
];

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
}

impl Default for InspectorState {
    fn default() -> Self {
        Self {
            pending: Vec::new(),
            rename: None,
            scale_on_width_change: true,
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
    state: &'a mut InspectorState,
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
    };
    ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| match selection.as_slice() {
            [] => template_section(ui, &mut form, &template, profile.as_ref(), &embedded),
            [id] => match template.element(id) {
                Some(e) => element_section(ui, &mut form, e),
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

fn kind_icon(kind: &ElementKind) -> &'static str {
    match kind {
        ElementKind::Text(_) => icon::TEXT_T,
        ElementKind::Barcode(_) => icon::BARCODE,
        ElementKind::Qr(_) => icon::QR_CODE,
        ElementKind::Image(_) => icon::IMAGE,
        ElementKind::Rect(_) => icon::RECTANGLE,
        ElementKind::Line(_) => icon::LINE_SEGMENT,
    }
}

fn kind_name(kind: &ElementKind) -> &'static str {
    match kind {
        ElementKind::Text(_) => "Text",
        ElementKind::Barcode(_) => "Barcode",
        ElementKind::Qr(_) => "QR code",
        ElementKind::Image(_) => "Image",
        ElementKind::Rect(_) => "Rectangle",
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

fn element_section(ui: &mut Ui, form: &mut Form<'_>, e: &Element) {
    let p = theme::current(ui);
    ui.horizontal(|ui| {
        ui.label(RichText::new(kind_icon(&e.kind)).size(18.0).color(p.accent));
        ui.label(RichText::new(kind_name(&e.kind)).family(theme::semibold()));
        ui.label(RichText::new(&e.id).color(p.text_weak).small());
    });
    // Barcodes and QR codes show their issues under the data field.
    if !matches!(e.kind, ElementKind::Barcode(_) | ElementKind::Qr(_)) {
        let issues: Vec<_> = form.preview.issues_of(&e.id).collect();
        issues::inline(ui, &issues);
    }
    ui.add_space(6.0);
    let id = e.id.clone();
    let f = e.frame;
    let set_frame = |frame: Frame| Command::SetFrame {
        id: id.clone(),
        frame,
    };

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

    theme::section_heading(ui, "Frame");
    grid("frame-grid").show(ui, |ui| {
        let label = row_label(ui, "Position");
        ui.horizontal(|ui| {
            form.number(ui, ("x", &id), f.x, -1000.0..=1000.0, 0.1, " mm", |v| {
                set_frame(Frame { x: v, ..f })
            })
            .labelled_by(label);
            form.number(ui, ("y", &id), f.y, -100.0..=100.0, 0.1, " mm", |v| {
                set_frame(Frame { y: v, ..f })
            })
            .labelled_by(label);
        });
        ui.end_row();
        let label = row_label(ui, "Size");
        ui.horizontal(|ui| {
            form.number(ui, ("w", &id), f.w, 0.1..=1000.0, 0.1, " mm", |v| {
                set_frame(Frame { w: v, ..f })
            })
            .labelled_by(label);
            form.number(ui, ("h", &id), f.h, 0.1..=100.0, 0.1, " mm", |v| {
                set_frame(Frame { h: v, ..f })
            })
            .labelled_by(label);
        });
        ui.end_row();
        let label = row_label(ui, "Rotation");
        let mut rot = f.rotation;
        egui::ComboBox::from_id_salt(("rotation", &id))
            .selected_text(rotation_text(rot))
            .show_ui(ui, |ui| {
                for r in [Rotation::R0, Rotation::R90, Rotation::R180, Rotation::R270] {
                    ui.selectable_value(&mut rot, r, rotation_text(r));
                }
            })
            .response
            .labelled_by(label);
        if rot != f.rotation {
            form.immediate.push(set_frame(Frame { rotation: rot, ..f }));
        }
        ui.end_row();
    });

    properties::show(ui, form, e);
    ui.add_space(6.0);
    arrange_section(ui, form);
}

/// Returns the nominal widths of the media's family on the device.
pub(crate) fn family_widths(profile: Option<&DeviceProfile>, media: &MediaKind) -> Vec<f64> {
    profile
        .map(|p| {
            p.widths(media.family())
                .into_iter()
                .map(|w| w.width_mm)
                .collect()
        })
        .unwrap_or_default()
}

/// Shows the resolution selector; returns the new resolution when the user
/// picks another one. The hover text names the models of each resolution.
fn resolution_combo(ui: &mut Ui, label: Id, current: u32) -> Option<u32> {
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
    egui::ComboBox::from_id_salt("template-dpi")
        .selected_text(format!("{current} dpi"))
        .width(150.0)
        .show_ui(ui, |ui| {
            for dpi in resolutions() {
                ui.selectable_value(&mut sel, dpi, format!("{dpi} dpi"));
            }
        })
        .response
        .labelled_by(label)
        .on_hover_text(format!(
            "Printer resolution the label is designed for; sets the printable area\n{}",
            hover.join("\n")
        ));
    (sel != current).then_some(sel)
}

fn rotation_text(r: Rotation) -> &'static str {
    match r {
        Rotation::R0 => "0°",
        Rotation::R90 => "90°",
        Rotation::R180 => "180°",
        Rotation::R270 => "270°",
    }
}

pub(crate) fn color_combo(ui: &mut Ui, salt: &str, label: Id, current: &Color) -> Option<Color> {
    let mut sel = current.clone();
    ui.horizontal(|ui| {
        products::swatch(ui, current, 16.0);
        egui::ComboBox::from_id_salt(salt)
            .selected_text(current.to_string())
            .width(150.0)
            .show_ui(ui, |ui| {
                for c in COLORS {
                    let text = c.to_string();
                    ui.selectable_value(&mut sel, c, text);
                }
            })
            .response
            .labelled_by(label);
    });
    (sel != *current).then_some(sel)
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

    theme::section_heading(ui, "Target tape");
    // The editor's profile is the reference pin table of the template's
    // resolution, which every printer of that resolution shares.
    let target = format!("{} dpi printers", t.dpi);
    if let Some(product) = products::product_picker(ui, form.products, &t.tape, profile, &target) {
        form.immediate.push(products::tape_command(
            t,
            profile,
            &product,
            form.state.scale_on_width_change,
        ));
    }
    ui.add_space(4.0);
    let set_tape = |tape: TapeSpec| Command::SetTape { tape };
    grid("tape-grid").show(ui, |ui| {
        let label = row_label(ui, "Resolution");
        if let Some(dpi) = resolution_combo(ui, label, t.dpi) {
            form.immediate.push(Command::SetDpi { dpi });
        }
        ui.end_row();

        let label = row_label(ui, "Width");
        let mut width = t.tape.width_mm;
        // Heat-shrink media list tube sizes, other media tape widths.
        let widths = family_widths(profile, &t.tape.media);
        egui::ComboBox::from_id_salt("tape-width")
            .selected_text(format!("{} mm", t.tape.width_mm))
            .show_ui(ui, |ui| {
                for w in &widths {
                    ui.selectable_value(&mut width, *w, format!("{w} mm"));
                }
            })
            .response
            .labelled_by(label);
        if width != t.tape.width_mm {
            let tape = TapeSpec {
                width_mm: width,
                ..t.tape.clone()
            };
            form.immediate.push(if form.state.scale_on_width_change {
                Command::ConvertToTape { tape }
            } else {
                set_tape(tape)
            });
        }
        ui.end_row();
        ui.label("");
        ui.checkbox(&mut form.state.scale_on_width_change, "Scale layout")
            .on_hover_text("Scales frames and font sizes with the printable height");
        ui.end_row();

        let label = row_label(ui, "Media");
        let mut media = t.tape.media.clone();
        egui::ComboBox::from_id_salt("tape-media")
            .selected_text(media.to_string())
            .width(150.0)
            .show_ui(ui, |ui| {
                for m in MEDIA {
                    let text = m.to_string();
                    ui.selectable_value(&mut media, m, text);
                }
            })
            .response
            .labelled_by(label);
        if media != t.tape.media {
            // A change between tape and tube families keeps the closest
            // width the new family offers.
            let widths = family_widths(profile, &media);
            let width = widths
                .iter()
                .copied()
                .min_by(|a, b| {
                    (a - t.tape.width_mm)
                        .abs()
                        .total_cmp(&(b - t.tape.width_mm).abs())
                })
                .unwrap_or(t.tape.width_mm);
            let tape = TapeSpec {
                media,
                width_mm: width,
                ..t.tape.clone()
            };
            form.immediate.push(
                if width != t.tape.width_mm && form.state.scale_on_width_change {
                    Command::ConvertToTape { tape }
                } else {
                    set_tape(tape)
                },
            );
        }
        ui.end_row();

        let label = row_label(ui, "Tape colour");
        if let Some(c) = color_combo(ui, "tape-color", label, &t.tape.tape_color) {
            form.immediate.push(set_tape(TapeSpec {
                tape_color: c,
                ..t.tape.clone()
            }));
        }
        ui.end_row();
        let label = row_label(ui, "Text colour");
        if let Some(c) = color_combo(ui, "text-color", label, &t.tape.text_color) {
            form.immediate.push(set_tape(TapeSpec {
                text_color: c,
                ..t.tape.clone()
            }));
        }
        ui.end_row();
    });

    theme::section_heading(ui, "Enforce at print");
    let mut req = t.requirements;
    ui.checkbox(&mut req.enforce_media, "Media");
    ui.checkbox(&mut req.enforce_tape_color, "Tape colour");
    ui.checkbox(&mut req.enforce_text_color, "Text colour");
    if req != t.requirements {
        form.immediate
            .push(Command::SetRequirements { requirements: req });
    }

    theme::section_heading(ui, "Length");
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
                    mm: round_mm(t.label_length_mm()),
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
