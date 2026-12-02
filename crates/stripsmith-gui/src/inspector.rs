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
use serde_json::{Map, Value, json};
use stripsmith_model::{
    AlignH, Color, Command, DeviceProfile, Element, ElementKind, FontSize, Frame, LabelLength,
    Margins, MediaKind, Rotation, TapeSpec, Template,
};

use crate::state::{Editor, round_mm};
use crate::theme;

/// Width of the inspector panel, points.
pub const WIDTH: f32 = 284.0;

const MEDIA: [MediaKind; 7] = [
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
    /// Width changes scale the layout (`convert_to_tape`) instead of only
    /// setting the tape (`set_tape`).
    pub scale_on_width_change: bool,
}

impl Default for InspectorState {
    fn default() -> Self {
        Self {
            pending: Vec::new(),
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
struct Form<'a> {
    state: &'a mut InspectorState,
    /// Commands of discrete edits (combo boxes, checkboxes), applied after
    /// the pass, each as its own undo step.
    immediate: Vec<Command>,
}

impl Form<'_> {
    #[allow(clippy::too_many_arguments)]
    fn number(
        &mut self,
        ui: &mut Ui,
        key: impl Hash + std::fmt::Debug,
        model: f64,
        range: RangeInclusive<f64>,
        speed: f64,
        suffix: &str,
        make: impl FnOnce(f64) -> Command,
    ) -> egui::Response {
        let id = Id::unique(("inspector", key));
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

    fn text(
        &mut self,
        ui: &mut Ui,
        key: impl Hash + std::fmt::Debug,
        model: &str,
        multiline: bool,
        make: impl FnOnce(String) -> Command,
    ) -> egui::Response {
        let id = Id::unique(("inspector", key));
        let mut s = match self.state.buffered(id) {
            Some(Buffered::Text(s)) => s.clone(),
            _ => model.to_owned(),
        };
        let edit = if multiline {
            TextEdit::multiline(&mut s).desired_rows(3)
        } else {
            TextEdit::singleline(&mut s)
        };
        let r = ui.add(edit.desired_width(f32::INFINITY));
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
    let mut form = Form {
        state: &mut editor.inspector,
        immediate: Vec::new(),
    };
    let mut delete = false;
    ScrollArea::vertical()
        .auto_shrink([false, false])
        .show(ui, |ui| match selection.as_slice() {
            [] => template_section(ui, &mut form, &template, profile.as_ref()),
            [id] => match template.element(id) {
                Some(e) => {
                    delete = element_section(ui, &mut form, e);
                }
                None => {
                    ui.label("No element selected");
                }
            },
            ids => {
                theme::section_heading(ui, "Selection");
                ui.label(format!("{} elements selected", ids.len()));
                ui.add_space(6.0);
                delete = ui.button(format!("{}  Delete", icon::TRASH)).clicked();
            }
        });
    let immediate = form.immediate;
    let finished = editor.inspector.take_finished();
    for cmd in finished.into_iter().chain(immediate) {
        editor.apply(vec![cmd]);
    }
    if delete {
        editor.delete_selection();
    }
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
fn row_label(ui: &mut Ui, text: &str) -> Id {
    let p = theme::current(ui);
    ui.label(RichText::new(text).color(p.text_weak)).id
}

fn grid(id: &str) -> Grid {
    Grid::new(id)
        .num_columns(2)
        .spacing([10.0, 8.0])
        .min_col_width(72.0)
}

/// Returns whether the user asked to delete the element.
fn element_section(ui: &mut Ui, form: &mut Form<'_>, e: &Element) -> bool {
    let p = theme::current(ui);
    ui.horizontal(|ui| {
        ui.label(RichText::new(kind_icon(&e.kind)).size(18.0).color(p.accent));
        ui.label(RichText::new(kind_name(&e.kind)).strong());
        ui.label(RichText::new(&e.id).color(p.text_weak).small());
    });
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

    if let ElementKind::Text(t) = &e.kind {
        let update = |props: Map<String, Value>| Command::UpdateElement {
            id: id.clone(),
            properties: props,
        };
        let one = |k: &str, v: Value| {
            let mut m = Map::new();
            m.insert(k.to_owned(), v);
            m
        };
        let label = theme::section_heading(ui, "Text");
        form.text(ui, ("content", &id), &t.content, true, |s| {
            update(one("content", Value::String(s)))
        })
        .labelled_by(label);
        ui.add_space(4.0);
        grid("text-grid").show(ui, |ui| {
            let label = row_label(ui, "Size");
            let fit = matches!(t.size, FontSize::FitFrame { .. });
            let mut fit_sel = fit;
            egui::ComboBox::from_id_salt(("size-mode", &id))
                .selected_text(if fit { "Fit frame" } else { "Fixed" })
                .show_ui(ui, |ui| {
                    ui.selectable_value(&mut fit_sel, true, "Fit frame");
                    ui.selectable_value(&mut fit_sel, false, "Fixed");
                })
                .response
                .labelled_by(label);
            if fit_sel != fit {
                let size = match t.size {
                    FontSize::FitFrame { max_pt } => json!({"mode": "points", "pt": max_pt}),
                    FontSize::Points { pt } => json!({"mode": "fit_frame", "max_pt": pt}),
                };
                form.immediate.push(update(one("size", size)));
            }
            ui.end_row();
            let (label, pt) = match t.size {
                FontSize::FitFrame { max_pt } => ("Max size", max_pt),
                FontSize::Points { pt } => ("Font size", pt),
            };
            let label = row_label(ui, label);
            form.number(ui, ("pt", &id), pt, 1.0..=400.0, 0.2, " pt", |v| {
                let size = match t.size {
                    FontSize::FitFrame { .. } => json!({"mode": "fit_frame", "max_pt": v}),
                    FontSize::Points { .. } => json!({"mode": "points", "pt": v}),
                };
                update(one("size", size))
            })
            .labelled_by(label);
            ui.end_row();
            row_label(ui, "Align");
            ui.horizontal(|ui| {
                for (a, ic, name, tip) in [
                    (AlignH::Left, icon::TEXT_ALIGN_LEFT, "left", "Align left"),
                    (
                        AlignH::Center,
                        icon::TEXT_ALIGN_CENTER,
                        "center",
                        "Align centre",
                    ),
                    (
                        AlignH::Right,
                        icon::TEXT_ALIGN_RIGHT,
                        "right",
                        "Align right",
                    ),
                ] {
                    if ui
                        .add(theme::IconButton::new(ic, tip).selected(t.align_h == a))
                        .clicked()
                        && t.align_h != a
                    {
                        form.immediate
                            .push(update(one("align_h", Value::String(name.to_owned()))));
                    }
                }
            });
            ui.end_row();
        });
    } else {
        ui.add_space(8.0);
        ui.label(
            RichText::new(format!(
                "Properties of {} elements are not editable yet.",
                e.kind.type_name()
            ))
            .color(p.text_weak),
        );
    }

    ui.add_space(12.0);
    ui.button(format!("{}  Delete element", icon::TRASH))
        .clicked()
}

fn rotation_text(r: Rotation) -> &'static str {
    match r {
        Rotation::R0 => "0°",
        Rotation::R90 => "90°",
        Rotation::R180 => "180°",
        Rotation::R270 => "270°",
    }
}

/// Paints a small colour swatch; a checker pattern stands for clear tape.
fn swatch(ui: &mut Ui, color: &Color) {
    let p = theme::current(ui);
    let (rect, _) = ui.allocate_exact_size(egui::vec2(16.0, 16.0), egui::Sense::hover());
    let r = egui::CornerRadius::same(4);
    match stripsmith_render::color_rgb(color) {
        Some([red, g, b]) => {
            ui.painter()
                .rect_filled(rect, r, egui::Color32::from_rgb(red, g, b));
        }
        None => {
            ui.painter().rect_filled(rect, r, egui::Color32::WHITE);
            for (dx, dy) in [(0.0, 0.0), (8.0, 8.0)] {
                ui.painter().rect_filled(
                    egui::Rect::from_min_size(rect.min + egui::vec2(dx, dy), egui::vec2(8.0, 8.0)),
                    egui::CornerRadius::ZERO,
                    egui::Color32::from_gray(200),
                );
            }
        }
    }
    ui.painter().rect_stroke(
        rect,
        r,
        egui::Stroke::new(1.0, p.border),
        egui::StrokeKind::Inside,
    );
}

fn color_combo(ui: &mut Ui, salt: &str, label: Id, current: &Color) -> Option<Color> {
    let mut sel = current.clone();
    ui.horizontal(|ui| {
        swatch(ui, current);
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
) {
    let p = theme::current(ui);
    ui.horizontal(|ui| {
        ui.label(RichText::new(icon::TAG).size(18.0).color(p.accent));
        ui.label(RichText::new("Template").strong());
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
        row_label(ui, "Device");
        ui.label(profile.map_or(t.device.as_str(), |p| p.name.as_str()));
        ui.end_row();
    });

    theme::section_heading(ui, "Target tape");
    let set_tape = |tape: TapeSpec| Command::SetTape { tape };
    grid("tape-grid").show(ui, |ui| {
        let label = row_label(ui, "Width");
        let mut width = t.tape.width_mm;
        egui::ComboBox::from_id_salt("tape-width")
            .selected_text(format!("{} mm", t.tape.width_mm))
            .show_ui(ui, |ui| {
                for w in profile.map(|p| p.tape_widths.as_slice()).unwrap_or(&[]) {
                    ui.selectable_value(&mut width, w.width_mm, format!("{} mm", w.width_mm));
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
            form.immediate.push(set_tape(TapeSpec {
                media,
                ..t.tape.clone()
            }));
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

    if !t.fields.is_empty() {
        theme::section_heading(ui, "Fields");
        for f in &t.fields {
            ui.horizontal(|ui| {
                ui.label(RichText::new(format!("{{{{ {} }}}}", f.name)).monospace());
                if let Some(d) = &f.default {
                    ui.label(RichText::new(d).color(p.text_weak));
                }
            });
        }
    }
}
