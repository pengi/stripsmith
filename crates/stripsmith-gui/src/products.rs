//! Tape selector of the template settings and the "Confirm loaded tape"
//! dialog: type, width and colour dropdowns over the built-in catalogue
//! plus the user's `tapes.toml`, and a product row that opens the full
//! product search. Values the device cannot print show disabled with the
//! reason.

use std::collections::HashSet;
use std::sync::Arc;

use eframe::egui::{
    self, Align, Color32, CornerRadius, Galley, Id, Layout, Popup, PopupCloseBehavior, Rect,
    RichText, ScrollArea, Sense, TextEdit, Ui, WidgetInfo, pos2, vec2,
};
use egui_phosphor::regular as icon;
use stripsmith_model::{
    Cassette, Color, Command, DeviceProfile, MaterialType, ModelError, TapeChoices, TapeProduct,
    Template, TypeChoice, widths_match, with_colours,
};

use crate::from_printer::{self, PrinterView};
use crate::theme;

/// Height of a list row, points.
const ROW_HEIGHT: f32 = 40.0;
/// Width of the colour list and the full product search, points.
const POPUP_WIDTH: f32 = 400.0;
/// Width of the type and width lists, points.
const NARROW_POPUP_WIDTH: f32 = 300.0;
const LIST_HEIGHT: f32 = 360.0;
/// Shorter lists show no search field.
const SEARCH_MIN_ROWS: usize = 8;
/// Height of the dropdown buttons, points.
const BUTTON_HEIGHT: f32 = 26.0;
/// Space between the dropdown columns, points.
const GAP: f32 = 5.0;

/// Colours of the custom colour combos.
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

/// Tape catalogue, loaded on first use, and the selectors' UI state.
#[derive(Debug, Default)]
pub struct ProductsState {
    /// Products, or the message of a failed load.
    catalogue: Option<Result<Vec<TapeProduct>, String>>,
    /// Search text of the full product search.
    pub search: String,
    /// Search text of the open type, width or colour list; one list is
    /// open at a time.
    list_search: String,
    /// Selectors that show the custom colour combos.
    custom_colours: HashSet<Id>,
}

impl ProductsState {
    /// Returns a state holding `products` instead of the configured
    /// catalogue; tests use it.
    pub fn with_products(products: Vec<TapeProduct>) -> Self {
        Self {
            catalogue: Some(Ok(products)),
            ..Self::default()
        }
    }

    /// Returns the products, loading built-in and `tapes.toml` entries once.
    pub fn products(&mut self) -> Result<&[TapeProduct], &str> {
        let loaded = self.catalogue.get_or_insert_with(|| {
            stripsmith_app::tape_products()
                .map(|c| c.products)
                .map_err(|e| e.to_string())
        });
        match loaded {
            Ok(p) => Ok(p),
            Err(e) => Err(e),
        }
    }

    /// Returns the code of the first product, in catalogue order, that
    /// holds `tape`.
    pub fn first_match(&mut self, tape: &Cassette) -> Option<String> {
        self.products()
            .ok()?
            .iter()
            .find(|p| p.matches(tape))
            .map(|p| p.code.clone())
    }
}

/// Change made in a tape selector.
#[derive(Debug, Clone, PartialEq)]
pub struct TapePick {
    pub spec: Cassette,
    /// Code of the product picked in the full search; `None` for a change
    /// through the dropdowns or the custom colours.
    pub product: Option<String>,
}

/// Returns why the device cannot print `product`, `None` when it can.
/// `target` names what `profile` stands for: a printer model, or the
/// printers of the template's resolution.
pub fn unprintable_reason(
    profile: Option<&DeviceProfile>,
    target: &str,
    product: &TapeProduct,
) -> Option<String> {
    stripsmith_model::unprintable_reason(profile, target, &product.spec())
}

/// Returns the command that makes `tape` the target tape at the template's
/// resolution: with `scale` and a different printable height, the layout
/// scales with it ([`stripsmith_model::tape_command`]). Fails for media
/// other than Brother tape.
pub fn spec_command(t: &Template, tape: Cassette, scale: bool) -> Result<Command, ModelError> {
    stripsmith_model::tape_command(t, tape, t.media.resolution(), scale)
}

/// Returns `s` with its first letter in upper case.
fn capitalized(s: &str) -> String {
    let mut chars = s.chars();
    match chars.next() {
        Some(c) => c.to_uppercase().chain(chars).collect(),
        None => String::new(),
    }
}

/// Returns the full name of a media kind, e.g. "Heat-shrink 2:1".
fn type_name(media: &MaterialType) -> String {
    capitalized(&media.to_string())
}

/// Returns the name of a media kind that fits a narrow button.
fn type_short_name(media: &MaterialType) -> String {
    match media {
        MaterialType::Laminated => "Laminated".to_owned(),
        MaterialType::NonLaminated => "Non-lam.".to_owned(),
        MaterialType::Fabric => "Fabric".to_owned(),
        MaterialType::HeatShrink => "HS 2:1".to_owned(),
        MaterialType::HeatShrink3To1 => "HS 3:1".to_owned(),
        MaterialType::FlexibleId => "Flex ID".to_owned(),
        MaterialType::Satin => "Satin".to_owned(),
        MaterialType::Paper => "Paper".to_owned(),
        MaterialType::Other(name) => capitalized(name),
    }
}

/// Returns the name of a colour pair, e.g. "Black on Yellow".
fn pair_name(text: &Color, tape: &Color) -> String {
    format!(
        "{} on {}",
        capitalized(&text.to_string()),
        capitalized(&tape.to_string())
    )
}

fn plural(n: usize, one: &str, many: &str) -> String {
    if n == 1 {
        format!("1 {one}")
    } else {
        format!("{n} {many}")
    }
}

/// Returns whether every whitespace-separated word of `needle` occurs in
/// `haystack`, ignoring case and word order, like `TapeProduct::contains`.
fn words_match(haystack: &str, needle: &str) -> bool {
    let haystack = haystack.to_lowercase();
    needle
        .split_whitespace()
        .all(|w| haystack.contains(&w.to_lowercase()))
}

/// Paints a colour swatch; a checker stands for clear tape.
fn paint_swatch(painter: &egui::Painter, rect: Rect, color: &Color, border: Color32) {
    let r = CornerRadius::same(4);
    match stripsmith_render::color_rgb(color) {
        Some([red, g, b]) => {
            painter.rect_filled(rect, r, Color32::from_rgb(red, g, b));
        }
        None => {
            painter.rect_filled(rect, r, Color32::WHITE);
            let half = rect.size() / 2.0;
            for (dx, dy) in [(0.0, 0.0), (half.x, half.y)] {
                painter.rect_filled(
                    Rect::from_min_size(rect.min + vec2(dx, dy), half),
                    CornerRadius::ZERO,
                    Color32::from_gray(200),
                );
            }
        }
    }
    painter.rect_stroke(
        rect,
        r,
        egui::Stroke::new(1.0, border),
        egui::StrokeKind::Inside,
    );
}

/// Paints a tape swatch with the text colour as a bar across it.
fn paint_tape_swatch(
    painter: &egui::Painter,
    rect: Rect,
    tape: &Color,
    text: &Color,
    border: Color32,
) {
    paint_swatch(painter, rect, tape, border);
    let ink = Rect::from_center_size(
        rect.center(),
        vec2(rect.width() * 0.57, (rect.height() * 0.18).max(2.0)),
    );
    if let Some([r, g, b]) = stripsmith_render::color_rgb(text) {
        painter.rect_filled(ink, CornerRadius::same(1), Color32::from_rgb(r, g, b));
    }
}

/// Lays out `text` on one line, cut with an ellipsis beyond `max_width`.
fn one_line(
    painter: &egui::Painter,
    text: impl Into<String>,
    font: egui::FontId,
    color: Color32,
    max_width: f32,
) -> Arc<Galley> {
    let mut job = egui::text::LayoutJob::simple_singleline(text.into(), font, color);
    job.wrap = egui::text::TextWrapping::truncate_at_width(max_width.max(0.0));
    painter.layout_job(job)
}

/// Content of a list row or the product row.
struct RowLook {
    /// Tape and text colour of the swatch.
    swatch: Option<(Color, Color)>,
    title: String,
    /// Text after the title in the regular face.
    tail: Option<String>,
    detail: String,
    /// Why the row cannot be picked; shown in place of `detail`.
    reason: Option<String>,
    selected: bool,
}

impl RowLook {
    fn enabled(&self) -> bool {
        self.reason.is_none()
    }
}

/// Paints the swatch, title and second line of a row into `rect`,
/// leaving `title_right` and `detail_right` points free at the right edge
/// of the two lines.
fn paint_row_content(ui: &Ui, rect: Rect, look: &RowLook, title_right: f32, detail_right: f32) {
    let p = theme::current(ui);
    let enabled = look.enabled();
    let (strong, weak) = if enabled {
        (p.text, p.text_weak)
    } else {
        (
            p.text_weak.gamma_multiply(0.6),
            p.text_weak.gamma_multiply(0.6),
        )
    };
    let painter = ui.painter_at(rect);
    let top = rect.top() + 4.0;
    let mut x = rect.left() + 8.0;
    if let Some((tape, text)) = &look.swatch {
        let sw = Rect::from_min_size(pos2(x, top + 2.0), vec2(28.0, 28.0));
        paint_tape_swatch(&painter, sw, tape, text, p.border);
        if !enabled {
            painter.rect_filled(sw, CornerRadius::same(4), p.surface.gamma_multiply(0.6));
        }
        x = sw.right() + 10.0;
    }
    let max_x = rect.right() - 8.0 - title_right;
    let title = one_line(
        &painter,
        look.title.clone(),
        egui::FontId::new(13.5, theme::semibold()),
        strong,
        max_x - x,
    );
    let title_right = x + title.size().x;
    painter.galley(pos2(x, top), title, strong);
    if let Some(tail) = &look.tail {
        let tx = title_right + 10.0;
        if tx < max_x {
            let tail = one_line(
                &painter,
                tail.clone(),
                egui::FontId::proportional(12.5),
                strong,
                max_x - tx,
            );
            painter.galley(pos2(tx, top + 0.5), tail, strong);
        }
    }
    let (second, color) = match &look.reason {
        Some(r) => (r.clone(), p.warn.gamma_multiply(0.8)),
        None => (look.detail.clone(), weak),
    };
    let second = one_line(
        &painter,
        second,
        egui::FontId::proportional(11.5),
        color,
        rect.right() - 8.0 - detail_right - x,
    );
    painter.galley(pos2(x, top + 18.0), second, color);
}

/// Returns the background of a list row.
fn row_fill(ui: &Ui, response: &egui::Response, selected: bool, enabled: bool) -> Color32 {
    let p = theme::current(ui);
    if selected {
        p.accent_weak
    } else if response.hovered() && enabled {
        p.hover
    } else {
        Color32::TRANSPARENT
    }
}

/// Shows one row of a type, width or colour list.
fn list_row(ui: &mut Ui, look: &RowLook) -> egui::Response {
    let enabled = look.enabled();
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), ROW_HEIGHT), sense);
    response.widget_info(|| {
        WidgetInfo::selected(egui::Role::Button, enabled, look.selected, &look.title)
    });
    if ui.is_rect_visible(rect) {
        let fill = row_fill(ui, &response, look.selected, enabled);
        ui.painter()
            .rect_filled(rect, CornerRadius::same(theme::RADIUS), fill);
        paint_row_content(ui, rect, look, 0.0, 0.0);
    }
    match &look.reason {
        Some(r) => response.on_hover_text(format!("{}\n{r}", look.title)),
        None => response,
    }
}

/// Entry picked in a list popup.
enum ListPick {
    Row(usize),
    /// The entry after the list, e.g. "Custom colours…".
    Extra,
}

/// List of a dropdown: rows, the header above them, an entry after them.
struct List<'a> {
    width: f32,
    header: Option<String>,
    rows: Vec<RowLook>,
    /// Accessible label and hint of the search field.
    search_label: &'a str,
    extra: Option<RowLook>,
}

/// Shows the popup of a dropdown button; returns the picked entry.
fn list_popup(
    ui: &Ui,
    button: &egui::Response,
    list: &List<'_>,
    search: &mut String,
) -> Option<ListPick> {
    let popup_id = Popup::default_response_id(button);
    let opened = button.clicked() && !Popup::is_id_open(ui.ctx(), popup_id);
    if opened {
        search.clear();
    }
    let mut picked = None;
    Popup::from_toggle_button_response(button)
        .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
        .width(list.width)
        .show(|ui| {
            let p = theme::current(ui);
            ui.set_width(list.width);
            if list.rows.len() >= SEARCH_MIN_ROWS {
                let field = ui.add(
                    TextEdit::singleline(search)
                        .hint_text(format!("{}  {}", icon::MAGNIFYING_GLASS, list.search_label))
                        .desired_width(f32::INFINITY),
                );
                let label = list.search_label.to_owned();
                ui.ctx()
                    .accesskit_node_builder(field.id, |n| n.set_label(label));
                if opened {
                    field.request_focus();
                }
                ui.add_space(4.0);
            }
            if let Some(header) = &list.header {
                ui.label(RichText::new(header).small().color(p.text_weak));
            }
            let shown: Vec<usize> = list
                .rows
                .iter()
                .enumerate()
                .filter(|(_, r)| words_match(&format!("{} {}", r.title, r.detail), search))
                .map(|(i, _)| i)
                .collect();
            ui.scope(|ui| {
                // `show_rows` sizes the list with the spacing of `ui`.
                ui.spacing_mut().item_spacing.y = 0.0;
                ScrollArea::vertical()
                    .max_height(LIST_HEIGHT)
                    .auto_shrink([false, true])
                    .show_rows(ui, ROW_HEIGHT, shown.len(), |ui, range| {
                        for &i in &shown[range] {
                            let row = &list.rows[i];
                            if list_row(ui, row).clicked() && row.enabled() {
                                picked = Some(ListPick::Row(i));
                            }
                        }
                    });
            });
            if shown.is_empty() {
                ui.label(RichText::new("No match").color(p.text_weak));
            }
            if let Some(extra) = &list.extra {
                ui.separator();
                if list_row(ui, extra).clicked() {
                    picked = Some(ListPick::Extra);
                }
            }
            if picked.is_some() {
                ui.close();
            }
        });
    picked
}

/// Content of a dropdown button.
struct ButtonLook<'a> {
    /// Accessible label, e.g. "Tape type".
    label: &'a str,
    text: String,
    /// Tape and text colour of the swatch before the text.
    swatch: Option<(&'a Color, &'a Color)>,
    hover: String,
    enabled: bool,
    /// Outline colour of a value that differs from the loaded tape.
    outline: Option<Color32>,
}

/// Shows a dropdown button `width` points wide.
fn dropdown_button(ui: &mut Ui, width: f32, look: &ButtonLook<'_>) -> egui::Response {
    let p = theme::current(ui);
    let sense = if look.enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(vec2(width, BUTTON_HEIGHT), sense);
    response.widget_info(|| WidgetInfo::labeled(egui::Role::ComboBox, look.enabled, look.label));
    let value = look.text.clone();
    ui.ctx()
        .accesskit_node_builder(response.id, |n| n.set_value(value));
    if ui.is_rect_visible(rect) {
        let open = Popup::is_id_open(ui.ctx(), Popup::default_response_id(&response));
        let visuals = ui.style().interact(&response);
        let (fill, stroke) = if !look.enabled {
            (p.panel, egui::Stroke::new(1.0, p.border))
        } else if open {
            (p.surface, egui::Stroke::new(1.0, p.accent))
        } else if let Some(c) = look.outline {
            (visuals.bg_fill, egui::Stroke::new(theme::ALERT_OUTLINE, c))
        } else {
            (visuals.bg_fill, visuals.bg_stroke)
        };
        let painter = ui.painter_at(rect);
        let r = CornerRadius::same(theme::RADIUS);
        painter.rect_filled(rect, r, fill);
        painter.rect_stroke(rect, r, stroke, egui::StrokeKind::Inside);
        let color = if look.enabled { p.text } else { p.text_weak };
        let mut x = rect.left() + 6.0;
        if let Some((tape, text)) = look.swatch {
            let sw = Rect::from_center_size(pos2(x + 7.0, rect.center().y), vec2(14.0, 14.0));
            paint_tape_swatch(&painter, sw, tape, text, p.border);
            x = sw.right() + 5.0;
        }
        let font = egui::FontId::proportional(13.0);
        let full = painter
            .layout_no_wrap(look.text.clone(), font.clone(), color)
            .size()
            .x;
        // A narrow button gives the caret's room to the text.
        let caret = look.enabled && x + full <= rect.right() - 15.0;
        let max_x = rect.right() - if caret { 15.0 } else { 5.0 };
        let galley = one_line(&painter, look.text.clone(), font, color, max_x - x);
        painter.galley(
            pos2(x, rect.center().y - galley.size().y / 2.0),
            galley,
            color,
        );
        if caret {
            painter.text(
                pos2(rect.right() - 5.0, rect.center().y),
                egui::Align2::RIGHT_CENTER,
                icon::CARET_DOWN,
                egui::FontId::proportional(10.0),
                p.text_weak,
            );
        }
    }
    response
        .on_hover_text(look.hover.clone())
        .on_disabled_hover_text(look.hover.clone())
}

/// Shows a caption above a dropdown button in a column `width` wide.
fn column<R>(ui: &mut Ui, width: f32, caption: &str, add: impl FnOnce(&mut Ui) -> R) -> R {
    let p = theme::current(ui);
    ui.allocate_ui_with_layout(
        vec2(width, BUTTON_HEIGHT + 20.0),
        Layout::top_down(Align::Min),
        |ui| {
            ui.set_width(width);
            ui.spacing_mut().item_spacing.y = 3.0;
            ui.label(RichText::new(caption).color(p.text_weak));
            add(ui)
        },
    )
    .inner
}

/// Returns the second line of a type row.
fn type_detail(t: &TypeChoice) -> String {
    match t.width_range_mm {
        Some((lo, hi)) if t.in_catalogue => {
            let products = plural(t.products, "product", "products");
            if widths_match(lo, hi) {
                format!("{products}, {lo} mm")
            } else {
                format!("{products}, {lo}–{hi} mm")
            }
        }
        _ => "not in catalogue".to_owned(),
    }
}

/// Returns whether the catalogue offers `media` at `width_mm`.
fn offers_width(
    choices: &TapeChoices<'_>,
    tape: &Cassette,
    media: &MaterialType,
    width_mm: f64,
) -> bool {
    let mut spec = tape.clone();
    spec.material.r#type = media.clone();
    choices
        .widths(&spec)
        .iter()
        .any(|w| w.in_catalogue && widths_match(w.width_mm, width_mm))
}

/// Shows the type dropdown; returns the tape after a type change. With
/// `locked`, only types offering that width can be picked, and the width
/// stays.
fn type_dropdown(
    ui: &mut Ui,
    width: f32,
    choices: &TapeChoices<'_>,
    tape: &Cassette,
    locked: Option<f64>,
    search: &mut String,
    outline: Option<Color32>,
) -> Option<Cassette> {
    let types = choices.types(tape);
    let button = dropdown_button(
        ui,
        width,
        &ButtonLook {
            label: "Tape type",
            text: type_short_name(&tape.material.r#type),
            swatch: None,
            hover: type_name(&tape.material.r#type),
            enabled: true,
            outline,
        },
    );
    let rows = types
        .iter()
        .map(|t| RowLook {
            swatch: None,
            title: type_name(&t.media),
            tail: None,
            detail: type_detail(t),
            reason: locked.and_then(|w| {
                (!offers_width(choices, tape, &t.media, w)).then(|| format!("no {w} mm products"))
            }),
            selected: t.media == tape.material.r#type,
        })
        .collect();
    let list = List {
        width: NARROW_POPUP_WIDTH,
        header: None,
        rows,
        search_label: "Search types",
        extra: None,
    };
    let Some(ListPick::Row(i)) = list_popup(ui, &button, &list, search) else {
        return None;
    };
    let spec = choices.with_type(tape, &types[i].media);
    Some(match locked {
        Some(w) if !widths_match(spec.size, w) => choices.with_width(&spec, w),
        _ => spec,
    })
}

/// Shows the width dropdown; returns the tape after a width change. With
/// `locked`, the button shows that width disabled.
fn width_dropdown(
    ui: &mut Ui,
    width: f32,
    choices: &TapeChoices<'_>,
    tape: &Cassette,
    locked: Option<f64>,
    search: &mut String,
    outline: Option<Color32>,
) -> Option<Cassette> {
    let widths = choices.widths(tape);
    let text = format!("{} mm", tape.size);
    let hover = match locked {
        Some(_) => format!("{text}, reported by the printer"),
        None => text.clone(),
    };
    let button = dropdown_button(
        ui,
        width,
        &ButtonLook {
            label: "Tape width",
            text,
            swatch: None,
            hover,
            enabled: locked.is_none(),
            outline,
        },
    );
    let rows = widths
        .iter()
        .map(|w| RowLook {
            swatch: None,
            title: format!("{} mm", w.width_mm),
            tail: None,
            detail: if w.in_catalogue {
                plural(w.colours, "colour", "colours")
            } else {
                "not in catalogue".to_owned()
            },
            reason: w.unprintable.clone(),
            selected: widths_match(w.width_mm, tape.size),
        })
        .collect();
    let list = List {
        width: NARROW_POPUP_WIDTH,
        header: None,
        rows,
        search_label: "Search widths",
        extra: None,
    };
    let Some(ListPick::Row(i)) = list_popup(ui, &button, &list, search) else {
        return None;
    };
    Some(choices.with_width(tape, widths[i].width_mm))
}

/// Outcome of the colour dropdown.
enum ColourPick {
    Spec(Cassette),
    ToggleCustom,
}

/// Shows the colour dropdown; `custom` marks the custom colour combos as
/// shown.
fn colour_dropdown(
    ui: &mut Ui,
    width: f32,
    choices: &TapeChoices<'_>,
    tape: &Cassette,
    custom: bool,
    search: &mut String,
    outline: Option<Color32>,
) -> Option<ColourPick> {
    let colours = choices.colours(tape);
    let button = dropdown_button(
        ui,
        width,
        &ButtonLook {
            label: "Tape colour",
            text: capitalized(&tape.material.color.to_string()),
            swatch: Some((&tape.material.color, &tape.material.text_color)),
            hover: pair_name(&tape.material.text_color, &tape.material.color),
            enabled: true,
            outline,
        },
    );
    let offered = colours.iter().filter(|c| c.in_catalogue).count();
    let rows = colours
        .iter()
        .map(|c| RowLook {
            swatch: Some((c.tape_color.clone(), c.text_color.clone())),
            title: pair_name(&c.text_color, &c.tape_color),
            tail: None,
            detail: if c.in_catalogue {
                c.codes.join(", ")
            } else {
                "not in catalogue".to_owned()
            },
            reason: None,
            selected: c.text_color == tape.material.text_color
                && c.tape_color == tape.material.color,
        })
        .collect();
    let list = List {
        width: POPUP_WIDTH,
        header: Some(format!(
            "{} for {} {} mm",
            plural(offered, "colour", "colours"),
            type_name(&tape.material.r#type),
            tape.size
        )),
        rows,
        search_label: "Search colours",
        extra: Some(RowLook {
            swatch: None,
            title: "Custom colours…".to_owned(),
            tail: None,
            detail: "Any tape and text colour".to_owned(),
            reason: None,
            selected: custom,
        }),
    };
    match list_popup(ui, &button, &list, search)? {
        ListPick::Row(i) => {
            let c = &colours[i];
            Some(ColourPick::Spec(with_colours(
                tape,
                c.text_color.clone(),
                c.tape_color.clone(),
            )))
        }
        ListPick::Extra => Some(ColourPick::ToggleCustom),
    }
}

/// Returns the media and variant of a product, e.g. "Laminated, strong
/// adhesive".
fn media_text(product: &TapeProduct) -> String {
    match product.variant {
        Some(v) => format!("{}, {v}", type_name(&product.media)),
        None => type_name(&product.media),
    }
}

/// Returns the look of the product row: the first product holding `tape`
/// and the codes of the others, or the custom tape.
fn product_look(matching: &[&TapeProduct], tape: &Cassette) -> (RowLook, String) {
    let swatch = Some((
        tape.material.color.clone(),
        tape.material.text_color.clone(),
    ));
    let colours = pair_name(&tape.material.text_color, &tape.material.color);
    match matching.split_first() {
        Some((first, others)) => {
            let mut detail = media_text(first);
            if let Some(m) = first.length_m {
                detail.push_str(&format!(", {m} m"));
            }
            if !others.is_empty() {
                let codes: Vec<&str> = others.iter().map(|o| o.code.as_str()).collect();
                detail.push_str(&format!(" · also {}", codes.join(", ")));
            }
            let look = RowLook {
                swatch,
                title: first.code.clone(),
                tail: Some(format!("{} mm {colours}", first.width_mm)),
                detail,
                reason: None,
                selected: false,
            };
            let mut hover = first.to_string();
            for o in others {
                hover.push_str(&format!("\n{o}"));
            }
            (look, hover)
        }
        None => {
            let detail = format!(
                "{colours}, {} mm {}",
                tape.size,
                type_name(&tape.material.r#type)
            );
            let hover = format!("No catalogue product holds {tape}");
            let look = RowLook {
                swatch,
                title: "Custom tape".to_owned(),
                tail: None,
                detail,
                reason: None,
                selected: false,
            };
            (look, hover)
        }
    }
}

/// Height of the product row, points.
const CARD_HEIGHT: f32 = ROW_HEIGHT + 4.0;

/// Shows the product row as a bordered card `width` points wide.
fn product_card(ui: &mut Ui, width: f32, look: &RowLook, hover: &str) -> egui::Response {
    let p = theme::current(ui);
    let (rect, response) = ui.allocate_exact_size(vec2(width, CARD_HEIGHT), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(egui::Role::Button, true, "Tape product"));
    let value = look.title.clone();
    ui.ctx()
        .accesskit_node_builder(response.id, |n| n.set_value(value));
    if ui.is_rect_visible(rect) {
        let open = Popup::is_id_open(ui.ctx(), Popup::default_response_id(&response));
        let visuals = ui.style().interact(&response);
        let stroke = if open {
            egui::Stroke::new(1.0, p.accent)
        } else {
            visuals.bg_stroke
        };
        let fill = if response.hovered() {
            p.hover
        } else {
            p.surface
        };
        let r = CornerRadius::same(theme::RADIUS);
        ui.painter().rect_filled(rect, r, fill);
        ui.painter()
            .rect_stroke(rect, r, stroke, egui::StrokeKind::Inside);
        paint_row_content(ui, rect.shrink(2.0), look, 0.0, 16.0);
        ui.painter().text(
            pos2(rect.right() - 9.0, rect.top() + 2.0 + 4.0 + 18.0),
            egui::Align2::RIGHT_TOP,
            icon::MAGNIFYING_GLASS,
            egui::FontId::proportional(12.0),
            p.text_weak,
        );
    }
    response.on_hover_text(format!("{hover}\nClick to search the tape catalogue"))
}

/// Shows a colour combo of the custom colours; returns the new colour.
/// `name` is its accessible name; the caption beside it names the colour
/// it sets.
fn colour_combo(
    ui: &mut Ui,
    salt: Id,
    caption: &str,
    name: &str,
    current: &Color,
) -> Option<Color> {
    let p = theme::current(ui);
    let mut sel = current.clone();
    ui.horizontal(|ui| {
        ui.allocate_ui_with_layout(
            vec2(76.0, BUTTON_HEIGHT),
            Layout::left_to_right(Align::Center),
            |ui| {
                ui.set_min_width(76.0);
                ui.label(RichText::new(caption).color(p.text_weak));
            },
        );
        let (rect, _) = ui.allocate_exact_size(vec2(16.0, 16.0), Sense::hover());
        paint_swatch(ui.painter(), rect, current, p.border);
        let combo = egui::ComboBox::from_id_salt(salt)
            .selected_text(capitalized(&current.to_string()))
            .width(ui.available_width())
            .show_ui(ui, |ui| {
                for c in COLORS {
                    let text = capitalized(&c.to_string());
                    ui.selectable_value(&mut sel, c, text);
                }
            })
            .response;
        let name = name.to_owned();
        ui.ctx()
            .accesskit_node_builder(combo.id, |n| n.set_label(name));
    });
    (sel != *current).then_some(sel)
}

/// Outline colours of the dropdowns whose value differs from the tape
/// loaded in the selected printer; `None` keeps the normal border.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct Outlines {
    pub kind: Option<Color32>,
    pub width: Option<Color32>,
    pub colour: Option<Color32>,
}

/// Options of a tape selector.
pub(crate) struct SelectorOptions<'a> {
    /// What the device profile stands for (see [`unprintable_reason`]).
    pub target: &'a str,
    /// Keeps the state of selectors on one screen apart.
    pub salt: &'a str,
    /// Width the tape must keep.
    pub locked_width: Option<f64>,
    /// Shows the "Tape from printer" button beside the product row.
    pub from_printer: Option<&'a PrinterView>,
    pub outlines: Outlines,
}

/// Outcome of a tape selector pass.
#[derive(Debug, Default)]
pub(crate) struct Selection {
    /// Tape the user picked.
    pub pick: Option<TapePick>,
    /// The user clicked "Tape from printer".
    pub from_printer: bool,
}

/// Shows the tape selector: type, width and colour dropdowns with captions,
/// the product row below them (with the "Tape from printer" button when
/// asked for), and the custom colour combos when shown.
pub(crate) fn tape_selector(
    ui: &mut Ui,
    state: &mut ProductsState,
    tape: &Cassette,
    profile: Option<&DeviceProfile>,
    opts: &SelectorOptions<'_>,
) -> Selection {
    let SelectorOptions {
        target,
        salt,
        locked_width,
        from_printer,
        outlines,
    } = *opts;
    let p = theme::current(ui);
    let id = Id::unique(("tape-selector", salt));
    let load_error = state.products().err().map(str::to_owned);
    let ProductsState {
        catalogue,
        search,
        list_search,
        custom_colours,
    } = state;
    let products: &[TapeProduct] = match catalogue {
        Some(Ok(p)) => p,
        _ => &[],
    };
    let choices = TapeChoices::new(products, profile, target);
    let pair_offered = choices.colours(tape).iter().any(|c| {
        c.in_catalogue
            && c.text_color == tape.material.text_color
            && c.tape_color == tape.material.color
    });
    let custom = custom_colours.contains(&id) || !pair_offered;

    let mut spec: Option<Cassette> = None;
    let mut toggle_custom = false;
    let cell = ((ui.available_width() - 2.0 * GAP) / 3.0).floor().max(40.0);
    ui.horizontal(|ui| {
        ui.spacing_mut().item_spacing.x = GAP;
        if let Some(s) = column(ui, cell, "Type", |ui| {
            type_dropdown(
                ui,
                cell,
                &choices,
                tape,
                locked_width,
                list_search,
                outlines.kind,
            )
        }) {
            spec = Some(s);
        }
        if let Some(s) = column(ui, cell, "Width", |ui| {
            width_dropdown(
                ui,
                cell,
                &choices,
                tape,
                locked_width,
                list_search,
                outlines.width,
            )
        }) {
            spec = Some(s);
        }
        match column(ui, cell, "Colour", |ui| {
            colour_dropdown(
                ui,
                cell,
                &choices,
                tape,
                custom,
                list_search,
                outlines.colour,
            )
        }) {
            Some(ColourPick::Spec(s)) => spec = Some(s),
            Some(ColourPick::ToggleCustom) => toggle_custom = true,
            None => {}
        }
    });
    if toggle_custom && !custom_colours.remove(&id) {
        custom_colours.insert(id);
    }

    ui.add_space(4.0);
    let matching = choices.matching(tape);
    let (look, hover) = product_look(&matching, tape);
    let mut printer_clicked = false;
    let card = match from_printer {
        None => product_card(ui, ui.available_width(), &look, &hover),
        Some(view) => {
            ui.horizontal(|ui| {
                ui.spacing_mut().item_spacing.x = GAP;
                let width = (ui.available_width() - CARD_HEIGHT - GAP).max(40.0);
                let card = product_card(ui, width, &look, &hover);
                printer_clicked = from_printer::button(ui, view, CARD_HEIGHT);
                card
            })
            .inner
        }
    };
    let popup_id = Popup::default_response_id(&card);
    let opened = card.clicked() && !Popup::is_id_open(ui.ctx(), popup_id);
    let mut product = None;
    Popup::from_toggle_button_response(&card)
        .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
        .width(POPUP_WIDTH)
        .show(|ui| {
            product = picker_popup(
                ui,
                products,
                search,
                tape,
                profile,
                target,
                locked_width,
                opened,
            );
            if product.is_some() {
                ui.close();
            }
        });
    if let Some(e) = load_error {
        ui.label(RichText::new(e).small().color(p.error_text));
    }

    if custom {
        ui.add_space(4.0);
        if let Some(c) = colour_combo(
            ui,
            id.with("tape"),
            "Tape colour",
            "Custom tape colour",
            &tape.material.color,
        ) {
            let mut s = tape.clone();
            s.material.color = c;
            spec = Some(s);
        }
        if let Some(c) = colour_combo(
            ui,
            id.with("text"),
            "Text colour",
            "Custom text colour",
            &tape.material.text_color,
        ) {
            let mut s = tape.clone();
            s.material.text_color = c;
            spec = Some(s);
        }
    }

    let pick = match product {
        Some(x) => Some(TapePick {
            spec: x.spec(),
            product: Some(x.code),
        }),
        None => spec.map(|spec| TapePick {
            spec,
            product: None,
        }),
    };
    Selection {
        pick,
        from_printer: printer_clicked,
    }
}

/// Shows the full product search; returns the picked product. Products of
/// another width than `locked_width` cannot be picked.
#[allow(clippy::too_many_arguments)]
fn picker_popup(
    ui: &mut Ui,
    products: &[TapeProduct],
    search: &mut String,
    tape: &Cassette,
    profile: Option<&DeviceProfile>,
    target: &str,
    locked_width: Option<f64>,
    opened: bool,
) -> Option<TapeProduct> {
    let p = theme::current(ui);
    ui.set_width(POPUP_WIDTH);
    let field = ui.add(
        TextEdit::singleline(search)
            .hint_text(format!(
                "{}  Search code, width, colour",
                icon::MAGNIFYING_GLASS
            ))
            .desired_width(f32::INFINITY),
    );
    ui.ctx()
        .accesskit_node_builder(field.id, |n| n.set_label("Search tapes"));
    if opened {
        field.request_focus();
    }
    let needle = search.trim().to_owned();
    let mut rows: Vec<(&TapeProduct, Option<String>)> = products
        .iter()
        .filter(|x| needle.is_empty() || x.contains(&needle))
        .map(|x| {
            let reason = match locked_width {
                Some(w) if !widths_match(w, x.width_mm) => {
                    Some(format!("Printer reports {w} mm tape"))
                }
                _ => unprintable_reason(profile, target, x),
            };
            (x, reason)
        })
        .collect();
    // Printable products first, narrow to wide; the catalogue order within.
    rows.sort_by(|(a, ra), (b, rb)| {
        (ra.is_some(), a.width_mm)
            .partial_cmp(&(rb.is_some(), b.width_mm))
            .unwrap_or(std::cmp::Ordering::Equal)
    });
    let printable = rows.iter().filter(|(_, r)| r.is_none()).count();
    ui.add_space(4.0);
    ui.label(
        RichText::new(format!(
            "{} products, {printable} printable on {target}",
            rows.len(),
        ))
        .small()
        .color(p.text_weak),
    );
    let mut picked = None;
    ui.scope(|ui| {
        // `show_rows` sizes the list with the spacing of `ui`.
        ui.spacing_mut().item_spacing.y = 0.0;
        ScrollArea::vertical()
            .max_height(LIST_HEIGHT)
            .auto_shrink([false, true])
            .show_rows(ui, ROW_HEIGHT, rows.len(), |ui, range| {
                for (product, reason) in &rows[range] {
                    let selected = product.matches(tape);
                    if product_row(ui, product, reason.as_deref(), selected).clicked()
                        && reason.is_none()
                    {
                        picked = Some((*product).clone());
                    }
                }
            });
    });
    if rows.is_empty() {
        ui.label(RichText::new("No matching product").color(p.text_weak));
    }
    picked
}

/// Shows one product of the full search, with code, width and colours in
/// aligned columns.
fn product_row(
    ui: &mut Ui,
    product: &TapeProduct,
    reason: Option<&str>,
    selected: bool,
) -> egui::Response {
    let p = theme::current(ui);
    let enabled = reason.is_none();
    let sense = if enabled {
        Sense::click()
    } else {
        Sense::hover()
    };
    let (rect, response) = ui.allocate_exact_size(vec2(ui.available_width(), ROW_HEIGHT), sense);
    let code = product.code.clone();
    response.widget_info(|| WidgetInfo::selected(egui::Role::Button, enabled, selected, &code));
    if !ui.is_rect_visible(rect) {
        return response;
    }
    let fill = row_fill(ui, &response, selected, enabled);
    ui.painter()
        .rect_filled(rect, CornerRadius::same(theme::RADIUS), fill);
    let detail = match product.length_m {
        Some(m) => format!("{}, {m} m", media_text(product)),
        None => media_text(product),
    };
    let look = RowLook {
        swatch: Some((product.tape_color.clone(), product.text_color.clone())),
        title: product.code.clone(),
        tail: None,
        detail,
        reason: reason.map(str::to_owned),
        selected,
    };
    paint_row_content(ui, rect, &look, 0.0, 0.0);
    let strong = if enabled {
        p.text
    } else {
        p.text_weak.gamma_multiply(0.6)
    };
    // Fixed columns keep widths and colours aligned down the list.
    let x = rect.left() + 46.0;
    let top = rect.top() + 4.0;
    ui.painter().text(
        pos2(x + 92.0, top),
        egui::Align2::LEFT_TOP,
        format!("{} mm", product.width_mm),
        egui::FontId::proportional(13.0),
        strong,
    );
    ui.painter().text(
        pos2(x + 150.0, top),
        egui::Align2::LEFT_TOP,
        pair_name(&product.text_color, &product.tape_color),
        egui::FontId::proportional(13.0),
        strong,
    );
    match reason {
        Some(r) => response.on_hover_text(format!("{product}\n{r}")),
        None => response.on_hover_text(product.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use stripsmith_model::{MaterialType, PT_P750W_ID, device_profile};

    #[test]
    fn reasons_and_commands() {
        let profile = device_profile(PT_P750W_ID).unwrap();
        let wide = TapeProduct::new(
            "X-36",
            36.0,
            MaterialType::Laminated,
            Color::White,
            Color::Black,
        );
        assert_eq!(
            unprintable_reason(Some(&profile), "180 dpi printers", &wide).unwrap(),
            "36 mm tape not supported by 180 dpi printers"
        );
        let narrow = TapeProduct::new(
            "X-9",
            9.0,
            MaterialType::Laminated,
            Color::Yellow,
            Color::Black,
        );
        assert!(unprintable_reason(Some(&profile), "x", &narrow).is_none());
        assert!(unprintable_reason(None, "x", &narrow).is_some());

        let t = stripsmith_app::new_template("t", 12.0, 180).unwrap();
        assert!(matches!(
            spec_command(&t, narrow.spec(), true),
            Ok(Command::ConvertMedia { .. })
        ));
        assert!(matches!(
            spec_command(&t, narrow.spec(), false),
            Ok(Command::SetMedia { .. })
        ));
        let same = TapeProduct::new(
            "X-12",
            12.0,
            MaterialType::Laminated,
            Color::Red,
            Color::White,
        );
        assert!(matches!(
            spec_command(&t, same.spec(), true),
            Ok(Command::SetMedia { .. })
        ));
    }
}
