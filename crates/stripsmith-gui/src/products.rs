//! Tape product picker of the template settings: the built-in catalogue
//! plus the user's `tapes.toml`, searchable, with products the template's
//! device cannot print shown disabled.

use eframe::egui::{
    self, Color32, CornerRadius, Popup, PopupCloseBehavior, RichText, ScrollArea, Sense, TextEdit,
    Ui, WidgetInfo, vec2,
};
use egui_phosphor::regular as icon;
use stripsmith_model::{
    Color, Command, DeviceProfile, TapeFamily, TapeProduct, TapeSpec, Template, widths_match,
};

use crate::theme;

/// Height of a product row, points.
const ROW_HEIGHT: f32 = 40.0;
const POPUP_WIDTH: f32 = 400.0;
const LIST_HEIGHT: f32 = 360.0;

/// Tape catalogue, loaded on first use.
#[derive(Debug, Default)]
pub struct ProductsState {
    /// Products, or the message of a failed load.
    catalogue: Option<Result<Vec<TapeProduct>, String>>,
    /// Search text of the picker.
    pub search: String,
}

impl ProductsState {
    /// Returns a state holding `products` instead of the configured
    /// catalogue; tests use it.
    pub fn with_products(products: Vec<TapeProduct>) -> Self {
        Self {
            catalogue: Some(Ok(products)),
            search: String::new(),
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
}

/// Returns why the device cannot print `product`, `None` when it can.
/// `target` names what `profile` stands for: a printer model, or the
/// printers of the template's resolution.
pub fn unprintable_reason(
    profile: Option<&DeviceProfile>,
    target: &str,
    product: &TapeProduct,
) -> Option<String> {
    let Some(profile) = profile else {
        return Some("Unknown device".to_owned());
    };
    if profile.supports_tape(&product.spec()) {
        return None;
    }
    Some(match product.family {
        TapeFamily::Tape => format!("{} mm tape not supported by {target}", product.width_mm),
        _ => format!(
            "{} mm {} not supported by {target}",
            product.width_mm, product.family
        ),
    })
}

/// Returns the command that makes `product` the target tape: with `scale`
/// and a different printable height, the layout scales with it.
pub fn tape_command(
    t: &Template,
    profile: Option<&DeviceProfile>,
    product: &TapeProduct,
    scale: bool,
) -> Command {
    spec_command(t, profile, product.spec(), scale)
}

/// Returns the command that makes `tape` the target tape: with `scale` and
/// a different printable height, the layout scales with it.
pub fn spec_command(
    t: &Template,
    profile: Option<&DeviceProfile>,
    tape: TapeSpec,
    scale: bool,
) -> Command {
    let heights = profile.map(|p| {
        (
            p.printable_height_for(&t.tape),
            p.printable_height_for(&tape),
        )
    });
    let rescale = matches!(heights, Some((Some(a), Some(b))) if !widths_match(a, b));
    if scale && rescale {
        Command::ConvertToTape { tape }
    } else {
        Command::SetTape { tape }
    }
}

/// Paints a colour swatch; a checker stands for clear tape.
pub fn swatch(ui: &mut Ui, color: &Color, size: f32) {
    let p = theme::current(ui);
    let (rect, _) = ui.allocate_exact_size(vec2(size, size), Sense::hover());
    paint_swatch(ui.painter(), rect, color, p.border);
}

fn paint_swatch(painter: &egui::Painter, rect: egui::Rect, color: &Color, border: Color32) {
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
                    egui::Rect::from_min_size(rect.min + vec2(dx, dy), half),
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

/// Returns the product line text: media and variant.
fn media_text(product: &TapeProduct) -> String {
    match product.variant {
        Some(v) => format!("{}, {v}", product.media),
        None => product.media.to_string(),
    }
}

/// Shows the product button with the codes matching the target tape;
/// its popup lists the catalogue, marking products `profile` cannot print.
/// `target` names what `profile` stands for (see [`unprintable_reason`]).
/// Returns the picked product.
pub(crate) fn product_picker(
    ui: &mut Ui,
    state: &mut ProductsState,
    tape: &TapeSpec,
    profile: Option<&DeviceProfile>,
    target: &str,
) -> Option<TapeProduct> {
    let p = theme::current(ui);
    let matching: Vec<String> = match state.products() {
        Ok(products) => products
            .iter()
            .filter(|x| x.matches(tape))
            .map(|x| x.code.clone())
            .collect(),
        Err(_) => Vec::new(),
    };
    let response = ui
        .button(format!("{}  Choose product…", icon::LIST_MAGNIFYING_GLASS))
        .on_hover_text("Pick the target tape from the tape catalogue");
    let text = if matching.is_empty() {
        "No catalogue product matches".to_owned()
    } else {
        format!("Matches {}", matching.join(", "))
    };
    ui.add(egui::Label::new(RichText::new(text).small().color(p.text_weak)).wrap());

    let popup_id = Popup::default_response_id(&response);
    let opened = response.clicked() && !Popup::is_id_open(ui.ctx(), popup_id);
    let mut picked = None;
    Popup::from_toggle_button_response(&response)
        .close_behavior(PopupCloseBehavior::CloseOnClickOutside)
        .width(POPUP_WIDTH)
        .show(|ui| {
            picked = picker_popup(ui, state, tape, profile, target, opened);
            if picked.is_some() {
                ui.close();
            }
        });
    picked
}

fn picker_popup(
    ui: &mut Ui,
    state: &mut ProductsState,
    tape: &TapeSpec,
    profile: Option<&DeviceProfile>,
    target: &str,
    opened: bool,
) -> Option<TapeProduct> {
    let p = theme::current(ui);
    ui.set_width(POPUP_WIDTH);
    let search = ui.add(
        TextEdit::singleline(&mut state.search)
            .hint_text(format!(
                "{}  Search code, width, colour",
                icon::MAGNIFYING_GLASS
            ))
            .desired_width(f32::INFINITY),
    );
    ui.ctx()
        .accesskit_node_builder(search.id, |n| n.set_label("Search tapes"));
    if opened {
        search.request_focus();
    }
    let needle = state.search.trim().to_owned();
    let products = match state.products() {
        Ok(products) => products,
        Err(e) => {
            ui.label(RichText::new(e).color(p.error_text));
            return None;
        }
    };
    let mut rows: Vec<(&TapeProduct, Option<String>)> = products
        .iter()
        .filter(|x| needle.is_empty() || x.contains(&needle))
        .map(|x| (x, unprintable_reason(profile, target, x)))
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
    ScrollArea::vertical()
        .max_height(LIST_HEIGHT)
        .auto_shrink([false, true])
        .show_rows(ui, ROW_HEIGHT, rows.len(), |ui, range| {
            ui.spacing_mut().item_spacing.y = 0.0;
            for (product, reason) in &rows[range] {
                let selected = product.matches(tape);
                if product_row(ui, product, reason.as_deref(), selected).clicked()
                    && reason.is_none()
                {
                    picked = Some((*product).clone());
                }
            }
        });
    if rows.is_empty() {
        ui.label(RichText::new("No matching product").color(p.text_weak));
    }
    picked
}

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
    let fill = if selected {
        p.accent_weak
    } else if response.hovered() && enabled {
        p.hover
    } else {
        Color32::TRANSPARENT
    };
    ui.painter()
        .rect_filled(rect, CornerRadius::same(theme::RADIUS), fill);
    let (strong, weak) = if enabled {
        (p.text, p.text_weak)
    } else {
        (
            p.text_weak.gamma_multiply(0.6),
            p.text_weak.gamma_multiply(0.6),
        )
    };
    let painter = ui.painter();
    let top = rect.top() + 4.0;
    let left = rect.left() + 8.0;
    // Tape swatch with the text colour as a bar across it.
    let sw = egui::Rect::from_min_size(egui::pos2(left, top + 2.0), vec2(28.0, 28.0));
    paint_swatch(painter, sw, &product.tape_color, p.border);
    let ink = egui::Rect::from_center_size(sw.center(), vec2(16.0, 5.0));
    if let Some([r, g, b]) = stripsmith_render::color_rgb(&product.text_color) {
        painter.rect_filled(ink, CornerRadius::same(1), Color32::from_rgb(r, g, b));
    }
    if !enabled {
        painter.rect_filled(sw, CornerRadius::same(4), p.surface.gamma_multiply(0.6));
    }
    let x = sw.right() + 10.0;
    painter.text(
        egui::pos2(x, top),
        egui::Align2::LEFT_TOP,
        &product.code,
        egui::FontId::new(13.5, theme::semibold()),
        strong,
    );
    painter.text(
        egui::pos2(x + 92.0, top),
        egui::Align2::LEFT_TOP,
        format!("{} mm", product.width_mm),
        egui::FontId::proportional(13.0),
        strong,
    );
    let colours = format!("{} on {}", product.text_color, product.tape_color);
    painter.text(
        egui::pos2(x + 150.0, top),
        egui::Align2::LEFT_TOP,
        colours,
        egui::FontId::proportional(13.0),
        strong,
    );
    let second = match reason {
        Some(r) => r.to_owned(),
        None => match product.length_m {
            Some(m) => format!("{}, {m} m", media_text(product)),
            None => media_text(product),
        },
    };
    let color = if enabled {
        weak
    } else {
        p.warn.gamma_multiply(0.8)
    };
    painter.text(
        egui::pos2(x, top + 18.0),
        egui::Align2::LEFT_TOP,
        second,
        egui::FontId::proportional(11.5),
        color,
    );
    match reason {
        Some(r) => response.on_hover_text(format!("{product}\n{r}")),
        None => response.on_hover_text(product.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use stripsmith_model::{MediaKind, PT_P750W_ID, device_profile};

    #[test]
    fn reasons_and_commands() {
        let profile = device_profile(PT_P750W_ID).unwrap();
        let wide = TapeProduct::new(
            "X-36",
            36.0,
            MediaKind::Laminated,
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
            MediaKind::Laminated,
            Color::Yellow,
            Color::Black,
        );
        assert!(unprintable_reason(Some(&profile), "x", &narrow).is_none());
        assert!(unprintable_reason(None, "x", &narrow).is_some());

        let t = stripsmith_app::new_template("t", 12.0, 180);
        assert!(matches!(
            tape_command(&t, Some(&profile), &narrow, true),
            Command::ConvertToTape { .. }
        ));
        assert!(matches!(
            tape_command(&t, Some(&profile), &narrow, false),
            Command::SetTape { .. }
        ));
        let same = TapeProduct::new("X-12", 12.0, MediaKind::Laminated, Color::Red, Color::White);
        assert!(matches!(
            tape_command(&t, Some(&profile), &same, true),
            Command::SetTape { .. }
        ));
    }
}
