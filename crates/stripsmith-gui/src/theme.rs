//! Design tokens, their application to egui styles, and the icon button
//! widget shared by toolbars and the tool palette.

use crate::ui_font;
use eframe::egui::{
    self, Color32, CornerRadius, FontFamily, FontId, Margin, Response, Sense, Shadow, Stroke,
    TextStyle, Theme, ThemePreference, Ui, Vec2, Visuals, Widget, WidgetInfo,
};

/// Corner radius of buttons, fields and frames, in points.
pub const RADIUS: u8 = 6;
/// Edge length of toolbar and palette icon buttons, in points.
pub const ICON_BUTTON: f32 = 30.0;
/// Glyph size of icons inside icon buttons, in points.
pub const ICON_SIZE: f32 = 18.0;
/// Stroke width of the outline that marks a control whose value differs
/// from the selected printer, in points.
pub const ALERT_OUTLINE: f32 = 1.5;
/// Height of the top toolbar, in points.
pub const TOOLBAR_HEIGHT: f32 = 44.0;
/// Height of the status bar, in points.
pub const STATUS_HEIGHT: f32 = 26.0;
/// Inner margin of side panels, in points.
pub const PANEL_MARGIN: i8 = 12;

/// Colour tokens of one theme.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Palette {
    pub accent: Color32,
    /// Accent at low opacity: selected button background.
    pub accent_weak: Color32,
    /// Text and icons on accent fills.
    pub on_accent: Color32,
    /// Toolbars, palette, inspector, status bar.
    pub panel: Color32,
    /// Fields and popups.
    pub surface: Color32,
    /// Background behind the tape.
    pub canvas: Color32,
    pub border: Color32,
    pub text: Color32,
    pub text_weak: Color32,
    pub hover: Color32,
    pub pressed: Color32,
    pub error_fill: Color32,
    pub error_text: Color32,
    pub warn: Color32,
    /// Positive state: tape matches, printer ready, endpoint running.
    pub ok: Color32,
    /// Background of warning notes.
    pub warn_fill: Color32,
    /// Thin outlines of unselected element bounds on the canvas.
    pub bounds_outline: Color32,
    /// Outline of elements with an error issue on the canvas; drawn on
    /// the tape, so it stays saturated in both themes.
    pub error_outline: Color32,
    /// Printable-area and margin guides on the canvas.
    pub guide: Color32,
    /// Snap guide lines during drags; distinct from the accent so guides
    /// read apart from selection outlines.
    pub snap: Color32,
}

/// Returns the palette of `theme`.
pub fn palette(theme: Theme) -> Palette {
    match theme {
        Theme::Light => Palette {
            accent: Color32::from_rgb(37, 99, 235),
            accent_weak: Color32::from_rgba_unmultiplied(37, 99, 235, 36),
            on_accent: Color32::WHITE,
            panel: Color32::from_rgb(247, 247, 248),
            surface: Color32::WHITE,
            canvas: Color32::from_rgb(230, 231, 235),
            border: Color32::from_rgb(220, 221, 226),
            text: Color32::from_rgb(29, 29, 32),
            text_weak: Color32::from_rgb(104, 106, 115),
            hover: Color32::from_rgb(234, 235, 239),
            pressed: Color32::from_rgb(222, 224, 230),
            error_fill: Color32::from_rgb(253, 236, 236),
            error_text: Color32::from_rgb(176, 32, 32),
            warn: Color32::from_rgb(180, 110, 0),
            ok: Color32::from_rgb(22, 140, 70),
            warn_fill: Color32::from_rgb(254, 245, 225),
            bounds_outline: Color32::from_rgba_unmultiplied(70, 90, 130, 110),
            error_outline: Color32::from_rgb(220, 38, 38),
            guide: Color32::from_rgba_unmultiplied(37, 99, 235, 120),
            snap: Color32::from_rgb(219, 39, 119),
        },
        Theme::Dark => Palette {
            accent: Color32::from_rgb(96, 145, 255),
            accent_weak: Color32::from_rgba_unmultiplied(96, 145, 255, 46),
            on_accent: Color32::from_rgb(12, 18, 32),
            panel: Color32::from_rgb(35, 35, 39),
            surface: Color32::from_rgb(27, 27, 30),
            canvas: Color32::from_rgb(20, 20, 23),
            border: Color32::from_rgb(52, 52, 58),
            text: Color32::from_rgb(230, 230, 234),
            text_weak: Color32::from_rgb(154, 154, 163),
            hover: Color32::from_rgb(48, 48, 54),
            pressed: Color32::from_rgb(58, 58, 66),
            error_fill: Color32::from_rgb(64, 28, 30),
            error_text: Color32::from_rgb(255, 150, 150),
            warn: Color32::from_rgb(240, 180, 70),
            ok: Color32::from_rgb(90, 210, 130),
            warn_fill: Color32::from_rgb(58, 44, 20),
            bounds_outline: Color32::from_rgba_unmultiplied(170, 185, 215, 110),
            error_outline: Color32::from_rgb(239, 68, 68),
            guide: Color32::from_rgba_unmultiplied(96, 145, 255, 140),
            snap: Color32::from_rgb(244, 114, 182),
        },
    }
}

/// Returns the palette of the theme `ui` currently shows.
pub fn current(ui: &Ui) -> Palette {
    palette(ui.ctx().theme())
}

/// Installs the icon font and the styles of both themes, and selects
/// `preference`.
pub fn install(ctx: &egui::Context, preference: ThemePreference) {
    ctx.set_fonts(fonts());
    for theme in [Theme::Light, Theme::Dark] {
        ctx.style_mut_of(theme, |style| apply(style, theme));
    }
    ctx.set_theme(preference);
}

/// Inter 4.1 (SIL OFL 1.1, `assets/fonts/OFL-Inter.txt`): the UI font, the
/// static TTFs of `extras/ttf` in the release archive `Inter-4.1.zip`.
const INTER_REGULAR: &[u8] = include_bytes!("../assets/fonts/Inter-Regular.ttf");
const INTER_SEMIBOLD: &[u8] = include_bytes!("../assets/fonts/Inter-SemiBold.ttf");
/// Family name of the semibold UI face, for headings.
const SEMIBOLD: &str = "semibold";

/// Returns the font family of headings and titles.
pub fn semibold() -> FontFamily {
    FontFamily::Name(SEMIBOLD.into())
}

/// Returns Inter for every family, with the Phosphor icon font behind it,
/// so icons mix into ordinary labels (see [`ui_font`]).
/// Monospace text uses Inter as well; the UI bundles no monospace face.
fn fonts() -> egui::FontDefinitions {
    // egui-phosphor 0.14 builds against an older egui; only its font bytes
    // and glyph constants are used, so the egui versions need not match.
    let mut fonts = egui::FontDefinitions::empty();
    for (name, bytes) in [("inter", INTER_REGULAR), ("inter-semibold", INTER_SEMIBOLD)] {
        // Inter's own PUA glyphs would shadow the icons behind it.
        let data = match ui_font::without_private_use(bytes) {
            Some(patched) => egui::FontData::from_owned(patched),
            None => egui::FontData::from_static(bytes),
        };
        fonts.font_data.insert(name.to_owned(), data.into());
    }
    fonts.font_data.insert(
        "phosphor".to_owned(),
        egui::FontData::from_static(egui_phosphor::Variant::Regular.font_bytes()).into(),
    );
    let regular = vec!["inter".to_owned(), "phosphor".to_owned()];
    fonts
        .families
        .insert(FontFamily::Proportional, regular.clone());
    fonts.families.insert(FontFamily::Monospace, regular);
    fonts.families.insert(
        semibold(),
        vec!["inter-semibold".to_owned(), "phosphor".to_owned()],
    );
    fonts
}

fn apply(style: &mut egui::Style, theme: Theme) {
    let p = palette(theme);
    style.text_styles = [
        (
            TextStyle::Small,
            FontId::new(11.0, FontFamily::Proportional),
        ),
        (TextStyle::Body, FontId::new(13.5, FontFamily::Proportional)),
        (
            TextStyle::Button,
            FontId::new(13.5, FontFamily::Proportional),
        ),
        (TextStyle::Heading, FontId::new(15.5, semibold())),
        (
            TextStyle::Monospace,
            FontId::new(12.5, FontFamily::Monospace),
        ),
    ]
    .into();

    let s = &mut style.spacing;
    s.item_spacing = Vec2::new(8.0, 6.0);
    s.button_padding = Vec2::new(8.0, 4.0);
    s.interact_size = Vec2::new(40.0, 24.0);
    s.combo_height = 300.0;
    s.window_margin = Margin::same(14);
    s.menu_margin = Margin::same(6);

    let mut v = match theme {
        Theme::Light => Visuals::light(),
        Theme::Dark => Visuals::dark(),
    };
    let radius = CornerRadius::same(RADIUS);
    v.panel_fill = p.panel;
    v.window_fill = p.surface;
    v.window_stroke = Stroke::new(1.0, p.border);
    v.window_corner_radius = CornerRadius::same(RADIUS + 4);
    v.menu_corner_radius = radius;
    v.window_shadow = Shadow {
        offset: [0, 6],
        blur: 24,
        spread: 0,
        color: Color32::from_black_alpha(if theme == Theme::Dark { 120 } else { 40 }),
    };
    v.popup_shadow = Shadow {
        offset: [0, 3],
        blur: 12,
        spread: 0,
        color: Color32::from_black_alpha(if theme == Theme::Dark { 100 } else { 30 }),
    };
    v.extreme_bg_color = p.surface;
    v.text_edit_bg_color = Some(p.surface);
    v.faint_bg_color = p.hover;
    v.hyperlink_color = p.accent;
    v.error_fg_color = p.error_text;
    v.warn_fg_color = p.warn;
    v.selection.bg_fill = p.accent_weak.gamma_multiply(2.5);
    v.selection.stroke = Stroke::new(1.0, p.accent);
    v.override_text_color = None;

    let w = &mut v.widgets;
    w.noninteractive.bg_fill = p.panel;
    w.noninteractive.weak_bg_fill = p.panel;
    w.noninteractive.bg_stroke = Stroke::new(1.0, p.border);
    w.noninteractive.fg_stroke = Stroke::new(1.0, p.text);
    w.noninteractive.corner_radius = radius;

    w.inactive.bg_fill = p.surface;
    w.inactive.weak_bg_fill = p.surface;
    // Fields and checkboxes need a firmer outline than panel separators.
    w.inactive.bg_stroke = Stroke::new(1.0, p.border.lerp_to_gamma(p.text_weak, 0.4));
    w.inactive.fg_stroke = Stroke::new(1.0, p.text);
    w.inactive.corner_radius = radius;

    w.hovered.bg_fill = p.hover;
    w.hovered.weak_bg_fill = p.hover;
    w.hovered.bg_stroke = Stroke::new(1.0, p.border.lerp_to_gamma(p.text_weak, 0.4));
    w.hovered.fg_stroke = Stroke::new(1.5, p.text);
    w.hovered.corner_radius = radius;
    w.hovered.expansion = 0.0;

    w.active.bg_fill = p.pressed;
    w.active.weak_bg_fill = p.pressed;
    w.active.bg_stroke = Stroke::new(1.0, p.accent);
    w.active.fg_stroke = Stroke::new(1.5, p.text);
    w.active.corner_radius = radius;
    w.active.expansion = 0.0;

    w.open.bg_fill = p.surface;
    w.open.weak_bg_fill = p.hover;
    w.open.bg_stroke = Stroke::new(1.0, p.accent);
    w.open.fg_stroke = Stroke::new(1.0, p.text);
    w.open.corner_radius = radius;

    style.visuals = v;
}

/// Returns the style of the panel dock for `style` and its palette `p`.
///
/// The tab bar sits a shade between the panels and the canvas; the active
/// tab takes the panel colour and joins its body. Drop targets show as
/// accent-tinted areas, without the icon cross.
pub fn dock_style(style: &egui::Style, p: &Palette) -> egui_dock::Style {
    let mut s = egui_dock::Style::from_egui(style);
    s.main_surface_border_stroke = Stroke::NONE;

    let sep = &mut s.separator;
    sep.width = 1.0;
    sep.extra_interact_width = 4.0;
    // Smallest share a drag leaves a panel, points.
    sep.extra = 150.0;
    sep.color_idle = p.border;
    sep.color_hovered = p.accent;
    sep.color_dragged = p.accent;

    let bar = &mut s.tab_bar;
    bar.bg_fill = p.panel.lerp_to_gamma(p.canvas, 0.5);
    bar.height = 28.0;
    bar.hline_color = p.border;
    bar.corner_radius = CornerRadius::ZERO;
    bar.inner_margin = Margin::ZERO;

    let tab = |bg_fill: Color32, outline_color: Color32, text_color: Color32| {
        egui_dock::TabInteractionStyle {
            outline_color,
            corner_radius: CornerRadius {
                nw: RADIUS,
                ne: RADIUS,
                sw: 0,
                se: 0,
            },
            bg_fill,
            text_color,
        }
    };
    let t = &mut s.tab;
    t.active = tab(p.panel, p.border, p.text);
    t.focused = tab(p.panel, p.border, p.text);
    t.active_with_kb_focus = tab(p.panel, p.accent, p.text);
    t.focused_with_kb_focus = tab(p.panel, p.accent, p.text);
    t.inactive = tab(Color32::TRANSPARENT, Color32::TRANSPARENT, p.text_weak);
    t.inactive_with_kb_focus = tab(Color32::TRANSPARENT, p.accent, p.text_weak);
    t.hovered = tab(p.hover, Color32::TRANSPARENT, p.text);
    t.hline_below_active_tab_name = false;
    t.tab_body.bg_fill = p.panel;
    t.tab_body.stroke = Stroke::NONE;
    t.tab_body.corner_radius = CornerRadius::ZERO;
    t.tab_body.inner_margin = Margin::same(PANEL_MARGIN);

    let b = &mut s.buttons;
    b.close_tab_color = p.text_weak;
    b.close_tab_active_color = p.text;
    b.close_tab_bg_fill = p.pressed;

    let o = &mut s.overlay;
    o.overlay_type = egui_dock::OverlayType::HighlightedAreas;
    o.selection_color = p.accent.gamma_multiply(0.25);
    o.selection_stroke_width = 1.0;
    o.hovered_leaf_highlight = egui_dock::LeafHighlighting {
        color: p.accent_weak,
        corner_radius: CornerRadius::same(RADIUS),
        stroke: Stroke::new(1.0, p.accent),
        expansion: 0.0,
    };
    s
}

/// Returns the icon and tooltip of the theme toggle for `preference`.
pub fn preference_icon(preference: ThemePreference) -> (&'static str, &'static str) {
    use egui_phosphor::regular as icon;
    match preference {
        ThemePreference::System => (icon::CIRCLE_HALF, "Theme: follow system"),
        ThemePreference::Light => (icon::SUN, "Theme: light"),
        ThemePreference::Dark => (icon::MOON, "Theme: dark"),
    }
}

/// Returns the preference after `preference` in the toggle cycle
/// system, light, dark.
pub fn next_preference(preference: ThemePreference) -> ThemePreference {
    match preference {
        ThemePreference::System => ThemePreference::Light,
        ThemePreference::Light => ThemePreference::Dark,
        ThemePreference::Dark => ThemePreference::System,
    }
}

/// Square icon button with tooltip, hover, pressed and selected states.
///
/// The tooltip doubles as the accessibility label, so tests and screen
/// readers find the button by it.
#[must_use = "add it with `ui.add`"]
pub struct IconButton<'a> {
    icon: &'a str,
    tooltip: &'a str,
    selected: bool,
}

impl<'a> IconButton<'a> {
    pub fn new(icon: &'a str, tooltip: &'a str) -> Self {
        Self {
            icon,
            tooltip,
            selected: false,
        }
    }

    pub fn selected(mut self, selected: bool) -> Self {
        self.selected = selected;
        self
    }
}

impl Widget for IconButton<'_> {
    fn ui(self, ui: &mut Ui) -> Response {
        let (rect, response) = ui.allocate_exact_size(Vec2::splat(ICON_BUTTON), Sense::click());
        let enabled = ui.is_enabled();
        response.widget_info(|| {
            WidgetInfo::selected(egui::Role::Button, enabled, self.selected, self.tooltip)
        });
        if ui.is_rect_visible(rect) {
            let p = current(ui);
            let fill = if self.selected {
                p.accent_weak
            } else if response.is_pointer_button_down_on() {
                p.pressed
            } else if response.hovered() && enabled {
                p.hover
            } else {
                Color32::TRANSPARENT
            };
            let color = if !enabled {
                p.text_weak.gamma_multiply(0.45)
            } else if self.selected {
                p.accent
            } else {
                p.text
            };
            ui.painter()
                .rect_filled(rect, CornerRadius::same(RADIUS), fill);
            ui.painter().text(
                rect.center(),
                egui::Align2::CENTER_CENTER,
                self.icon,
                FontId::proportional(ICON_SIZE),
                color,
            );
        }
        response
            .on_hover_text(self.tooltip)
            .on_disabled_hover_text(self.tooltip)
    }
}

/// Paints a thin vertical separator between toolbar groups.
pub fn toolbar_separator(ui: &mut Ui) {
    let p = current(ui);
    let (rect, _) = ui.allocate_exact_size(Vec2::new(9.0, ICON_BUTTON), Sense::hover());
    let x = rect.center().x;
    ui.painter().line_segment(
        [
            egui::pos2(x, rect.top() + 6.0),
            egui::pos2(x, rect.bottom() - 6.0),
        ],
        Stroke::new(1.0, p.border),
    );
}

/// Shows a small upper-case section heading.
/// Returns the heading's id for labelling the widget below it.
pub fn section_heading(ui: &mut Ui, text: &str) -> egui::Id {
    section_heading_icon(ui, text, None)
}

/// Returns a section heading's text in its style, for headings that share
/// their line with controls.
pub fn section_heading_text(ui: &Ui, text: &str) -> egui::RichText {
    egui::RichText::new(text.to_uppercase())
        .size(11.0)
        .family(semibold())
        .color(current(ui).text_weak)
}

/// Icon after a section heading's text, e.g. a warning.
#[derive(Debug, Clone, PartialEq)]
pub struct HeadingIcon {
    pub glyph: &'static str,
    pub color: Color32,
    /// Accessible label, e.g. "Tape warning".
    pub label: String,
    /// Hover text, also the accessible description.
    pub hover: String,
}

/// Shows a section heading like [`section_heading`], with `icon` after
/// its text on the same line. The icon takes no layout room, so the
/// section keeps its place when the icon comes and goes.
pub fn section_heading_icon(ui: &mut Ui, text: &str, icon: Option<&HeadingIcon>) -> egui::Id {
    ui.add_space(4.0);
    let heading = ui.label(section_heading_text(ui, text));
    if let Some(icon) = icon {
        let galley = ui.painter().layout_no_wrap(
            icon.glyph.to_owned(),
            egui::FontId::proportional(12.5),
            icon.color,
        );
        // Centred on the line box, the glyph stands about one point above
        // the text's baseline; the shift puts its foot on it.
        let center_y = heading.rect.center().y + 1.0;
        let rect = egui::Rect::from_min_size(
            egui::pos2(heading.rect.right() + 5.0, center_y - galley.size().y / 2.0),
            galley.size(),
        );
        let response = ui.interact(rect, heading.id.with("icon"), egui::Sense::hover());
        response.widget_info(|| egui::WidgetInfo::labeled(egui::Role::Image, true, &icon.label));
        let hover = icon.hover.clone();
        ui.ctx()
            .accesskit_node_builder(response.id, |n| n.set_description(hover));
        ui.painter().galley(rect.min, galley, icon.color);
        response.on_hover_text(&icon.hover);
    }
    ui.add_space(2.0);
    heading.id
}
