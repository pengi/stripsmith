//! Toasts: transient results of actions and error messages, stacked in
//! the bottom-right corner of the canvas above every other layer.
//!
//! Rules:
//! - At most [`MAX_VISIBLE`] toasts show, the newest at the bottom. A push
//!   beyond that drops the oldest ok, info or warning toast; errors are
//!   never dropped and wait, hidden, until a slot frees.
//! - Ok and info toasts last [`SHORT_LIFETIME`], warnings
//!   [`LONG_LIFETIME`]; errors stay until dismissed. A toast's clock starts
//!   when it first shows and stops while the pointer is over the stack, so
//!   no toast moves under the pointer.
//! - A push equal to the newest toast restarts that toast's clock instead
//!   of stacking a duplicate.
//! - The stack is an [`Order::Tooltip`] area: above the `Foreground` layer
//!   of `egui::Modal`, so toasts show and take clicks while a modal dialog
//!   is open.

use std::time::Duration;

use eframe::egui::{
    self, Align, Align2, Color32, CornerRadius, FontId, Frame, Id, Layout, Margin, Order, Rect,
    RichText, Sense, Stroke, Ui, Vec2, WidgetInfo, vec2,
};
use egui_phosphor::regular as icon;
use stripsmith_app::{AppError, Failure};

use crate::theme;

/// Most toasts shown at once.
pub const MAX_VISIBLE: usize = 4;
/// Lifetime of ok and info toasts, in seconds.
pub const SHORT_LIFETIME: f64 = 4.0;
/// Lifetime of warning toasts, in seconds.
pub const LONG_LIFETIME: f64 = 8.0;
/// Width of a toast, in points; long text (absolute paths) wraps.
pub const WIDTH: f32 = 360.0;
/// Distance of the stack from the canvas corner, in points.
const INSET: f32 = 12.0;
/// Accessible label and hover text of the dismiss button.
pub const DISMISS: &str = "Dismiss";

/// Severity of a toast.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Level {
    Ok,
    Info,
    Warning,
    Error,
}

impl Level {
    /// Returns the lifetime in seconds; `None` stays until dismissed.
    pub fn lifetime(self) -> Option<f64> {
        match self {
            Self::Ok | Self::Info => Some(SHORT_LIFETIME),
            Self::Warning => Some(LONG_LIFETIME),
            Self::Error => None,
        }
    }
}

/// Link below a toast's text.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Link {
    /// Link text, icons included.
    pub label: String,
    pub url: String,
    /// Hover text of the link.
    pub hover: String,
}

impl Link {
    /// Returns the link that opens a prefilled GitHub issue requesting
    /// support for an unsupported printer model.
    pub fn issue(url: impl Into<String>) -> Self {
        Self {
            label: format!("{}  Request support for this model", icon::GITHUB_LOGO),
            url: url.into(),
            hover: "Opens a prefilled GitHub issue in the browser".to_owned(),
        }
    }
}

/// One message of the stack.
#[derive(Debug, Clone, PartialEq)]
pub struct Toast {
    id: u64,
    pub level: Level,
    pub text: String,
    pub link: Option<Link>,
    /// Seconds the toast has shown with its clock running.
    elapsed: f64,
    /// Time of the last tick with the clock running; `None` while hidden
    /// or paused, so a gap between frames does not count.
    running_since: Option<f64>,
}

impl Toast {
    /// Returns the seconds left before the toast expires, `None` for
    /// toasts that stay until dismissed.
    pub fn remaining(&self) -> Option<f64> {
        self.level.lifetime().map(|l| l - self.elapsed)
    }
}

/// Toast built away from the stack, e.g. by a background task, and pushed
/// when the UI collects the result.
#[derive(Debug, Clone, PartialEq)]
pub struct Message {
    pub level: Level,
    pub text: String,
    pub link: Option<Link>,
}

impl Message {
    pub fn new(level: Level, text: impl Into<String>) -> Self {
        Self {
            level,
            text: text.into(),
            link: None,
        }
    }

    /// Returns one warning with `lines`, one per line; `None` without
    /// lines.
    pub fn warnings<T: ToString>(lines: impl IntoIterator<Item = T>) -> Option<Self> {
        let lines: Vec<String> = lines.into_iter().map(|l| l.to_string()).collect();
        (!lines.is_empty()).then(|| Self::new(Level::Warning, lines.join("\n")))
    }

    /// Returns the error toast of `e`, with the support request link of an
    /// unsupported model.
    pub fn error(e: &AppError) -> Self {
        Self {
            level: Level::Error,
            text: e.to_string(),
            link: e.issue_url().map(Link::issue),
        }
    }

    /// Returns the toasts of `f`: one warning with its notes, if any, then
    /// the error.
    pub fn failure(f: &Failure) -> Vec<Self> {
        Self::warnings(&f.notes)
            .into_iter()
            .chain([Self::error(&f.error)])
            .collect()
    }
}

/// The toast stack.
#[derive(Debug, Default)]
pub struct Toasts {
    items: Vec<Toast>,
    next_id: u64,
    /// The pointer was over the stack in the last frame.
    hovered: bool,
    /// Size of the stack when it last showed; egui keeps the area size
    /// while the stack is empty, so this does too.
    last_size: Option<Vec2>,
}

impl Toasts {
    /// Adds a toast with `text`.
    pub fn push(&mut self, level: Level, text: impl Into<String>) {
        self.push_with_link(level, text, None);
    }

    /// Adds a toast with `text` and an optional `link` below it.
    pub fn push_with_link(&mut self, level: Level, text: impl Into<String>, link: Option<Link>) {
        let text = text.into();
        if let Some(last) = self.items.last_mut()
            && last.level == level
            && last.text == text
            && last.link == link
        {
            last.elapsed = 0.0;
            last.running_since = None;
            return;
        }
        self.items.push(Toast {
            id: self.next_id,
            level,
            text,
            link,
            elapsed: 0.0,
            running_since: None,
        });
        self.next_id += 1;
        // The newest toast always shows, so only older transient ones go.
        while self.items.len() > MAX_VISIBLE {
            let newest = self.items.len() - 1;
            match self.items[..newest]
                .iter()
                .position(|t| t.level != Level::Error)
            {
                Some(i) => {
                    self.items.remove(i);
                }
                None => break,
            }
        }
    }

    /// Adds the toasts of `messages`, in order.
    pub fn extend(&mut self, messages: impl IntoIterator<Item = Message>) {
        for m in messages {
            self.push_with_link(m.level, m.text, m.link);
        }
    }

    /// Returns all toasts, the oldest first.
    pub fn iter(&self) -> impl Iterator<Item = &Toast> {
        self.items.iter()
    }

    /// Returns the toasts that show, the oldest first.
    pub fn visible(&self) -> &[Toast] {
        &self.items[self.items.len().saturating_sub(MAX_VISIBLE)..]
    }

    /// Returns the texts of the toasts of `level`, the oldest first.
    pub fn texts(&self, level: Level) -> Vec<&str> {
        self.items
            .iter()
            .filter(|t| t.level == level)
            .map(|t| t.text.as_str())
            .collect()
    }

    /// Returns the texts of the error toasts, the oldest first.
    pub fn errors(&self) -> Vec<&str> {
        self.texts(Level::Error)
    }

    pub fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    pub fn len(&self) -> usize {
        self.items.len()
    }

    /// Removes every toast.
    pub fn clear(&mut self) {
        self.items.clear();
    }

    fn dismiss(&mut self, id: u64) {
        self.items.retain(|t| t.id != id);
    }

    /// Advances the clocks of the visible transient toasts to `now`
    /// (seconds), unless `paused`, and removes expired toasts. Returns the
    /// seconds until the next expiry, `None` when no clock runs.
    pub fn tick(&mut self, now: f64, paused: bool) -> Option<f64> {
        let first_visible = self.items.len().saturating_sub(MAX_VISIBLE);
        for (i, t) in self.items.iter_mut().enumerate() {
            if paused || i < first_visible || t.level.lifetime().is_none() {
                t.running_since = None;
                continue;
            }
            if let Some(since) = t.running_since {
                t.elapsed += (now - since).max(0.0);
            }
            t.running_since = Some(now);
        }
        self.items
            .retain(|t| t.remaining().is_none_or(|left| left > 0.0));
        // Removals can reveal hidden toasts; their clocks start next tick.
        self.items
            .iter()
            .filter(|t| t.running_since.is_some())
            .filter_map(Toast::remaining)
            .min_by(f64::total_cmp)
    }

    /// Advances the clocks, then shows the stack in the bottom-right
    /// corner of `canvas`. Call once per frame, after the panels.
    pub fn show(&mut self, ctx: &egui::Context, canvas: Rect) {
        let now = ctx.input(|i| i.time);
        if let Some(next) = self.tick(now, self.hovered) {
            ctx.request_repaint_after(Duration::from_secs_f64(next.max(0.0)));
        }
        if self.items.is_empty() {
            self.hovered = false;
            return;
        }
        let mut dismiss = None;
        let response = egui::Area::new(Id::unique("toasts"))
            .order(Order::Tooltip)
            .pivot(Align2::RIGHT_BOTTOM)
            .fixed_pos(canvas.right_bottom() - vec2(INSET, INSET))
            .constrain_to(canvas)
            .show(ctx, |ui| {
                ui.spacing_mut().item_spacing.y = 6.0;
                for t in self.visible() {
                    if toast(ui, t) {
                        dismiss = Some(t.id);
                    }
                }
                ui.rect_contains_pointer(ui.min_rect())
            });
        self.hovered = response.inner;
        let size = response.response.rect.size();
        // The pivot places the area by last frame's size; a new size needs
        // another pass, or the stack sits off the corner until the next
        // input.
        if self.last_size.is_some_and(|s| s != size) {
            ctx.request_discard("toast stack resized");
        }
        self.last_size = Some(size);
        if let Some(id) = dismiss {
            self.dismiss(id);
            ctx.request_repaint();
        }
    }
}

/// Shows one toast. Returns whether its dismiss button was clicked.
fn toast(ui: &mut Ui, t: &Toast) -> bool {
    let p = theme::current(ui);
    let (glyph, glyph_color, fill, text_color) = match t.level {
        Level::Ok => (icon::CHECK_CIRCLE, p.ok, p.surface, p.text),
        Level::Info => (icon::INFO, p.accent, p.surface, p.text),
        Level::Warning => (icon::WARNING, p.warn, p.warn_fill, p.text),
        Level::Error => (
            icon::WARNING_CIRCLE,
            p.error_text,
            p.error_fill,
            p.error_text,
        ),
    };
    let shadow = ui.visuals().popup_shadow;
    let mut clicked = false;
    ui.push_id(t.id, |ui| {
        Frame::new()
            .fill(fill)
            .stroke(Stroke::new(1.0, p.border))
            .corner_radius(CornerRadius::same(theme::RADIUS))
            .shadow(shadow)
            .inner_margin(Margin::symmetric(10, 8))
            .show(ui, |ui| {
                let inner = WIDTH - 20.0;
                ui.set_width(inner);
                ui.horizontal_top(|ui| {
                    ui.spacing_mut().item_spacing.x = 8.0;
                    ui.label(RichText::new(glyph).size(16.0).color(glyph_color));
                    let close = 20.0;
                    let text_width = inner - ui.min_rect().width() - close - 16.0;
                    let column = Layout::top_down(Align::Min);
                    ui.allocate_ui_with_layout(vec2(text_width, 0.0), column, |ui| {
                        ui.set_width(text_width);
                        ui.add(egui::Label::new(RichText::new(&t.text).color(text_color)).wrap());
                        if let Some(link) = &t.link {
                            ui.add(egui::Hyperlink::from_label_and_url(&link.label, &link.url))
                                .on_hover_text(&link.hover);
                        }
                    });
                    clicked = dismiss_button(ui, close, text_color);
                });
            });
    });
    clicked
}

/// Shows the X that dismisses a toast; its accessible label is
/// [`DISMISS`]. Returns whether it was clicked.
fn dismiss_button(ui: &mut Ui, size: f32, color: Color32) -> bool {
    let p = theme::current(ui);
    let (rect, response) = ui.allocate_exact_size(Vec2::splat(size), Sense::click());
    response.widget_info(|| WidgetInfo::labeled(egui::Role::Button, true, DISMISS));
    if ui.is_rect_visible(rect) {
        let fill = if response.is_pointer_button_down_on() {
            p.pressed
        } else if response.hovered() {
            p.hover
        } else {
            Color32::TRANSPARENT
        };
        ui.painter()
            .rect_filled(rect, CornerRadius::same(theme::RADIUS), fill);
        ui.painter().text(
            rect.center(),
            Align2::CENTER_CENTER,
            icon::X,
            FontId::proportional(14.0),
            color,
        );
    }
    response.on_hover_text(DISMISS).clicked()
}

#[cfg(test)]
mod tests {
    use super::*;

    fn levels(t: &Toasts) -> Vec<(Level, &str)> {
        t.iter().map(|t| (t.level, t.text.as_str())).collect()
    }

    #[test]
    fn transient_toasts_expire_after_their_lifetime() {
        let mut t = Toasts::default();
        t.push(Level::Ok, "saved");
        t.push(Level::Warning, "warn");
        t.push(Level::Error, "[io error]: Cannot read `a`");
        assert_eq!(t.tick(100.0, false), Some(SHORT_LIFETIME));
        assert_eq!(t.tick(103.0, false), Some(1.0));
        assert_eq!(t.tick(104.0, false), Some(4.0));
        assert_eq!(
            levels(&t),
            [
                (Level::Warning, "warn"),
                (Level::Error, "[io error]: Cannot read `a`")
            ]
        );
        assert_eq!(t.tick(108.0, false), None);
        assert_eq!(t.errors(), ["[io error]: Cannot read `a`"]);
        // Errors stay.
        assert_eq!(t.tick(10_000.0, false), None);
        assert_eq!(t.len(), 1);
    }

    #[test]
    fn clock_starts_at_first_tick() {
        let mut t = Toasts::default();
        t.tick(0.0, false);
        // Pushed long after the last frame: the gap does not count.
        t.push(Level::Info, "copied");
        assert_eq!(t.tick(500.0, false), Some(SHORT_LIFETIME));
        assert_eq!(t.tick(503.5, false), Some(0.5));
    }

    #[test]
    fn hover_pauses_clock() {
        let mut t = Toasts::default();
        t.push(Level::Ok, "saved");
        t.tick(0.0, false);
        t.tick(3.0, false);
        // Hovered from 3 to 60: no time counts, no repaint is due.
        assert_eq!(t.tick(3.5, true), None);
        assert_eq!(t.tick(60.0, true), None);
        assert_eq!(t.len(), 1);
        // The clock resumes at the first tick without hover.
        assert_eq!(t.tick(61.0, false), Some(1.0));
        assert_eq!(t.tick(61.9, false).map(|s| (s * 10.0).round()), Some(1.0));
        t.tick(62.5, false);
        assert!(t.is_empty());
    }

    #[test]
    fn duplicate_restarts_newest_instead_of_stacking() {
        let mut t = Toasts::default();
        t.push(Level::Ok, "saved");
        t.tick(0.0, false);
        assert_eq!(t.tick(3.0, false), Some(1.0));
        t.push(Level::Ok, "saved");
        assert_eq!(t.len(), 1);
        assert_eq!(t.tick(3.5, false), Some(SHORT_LIFETIME));
        // Only the newest toast counts as a duplicate.
        t.push(Level::Error, "e");
        t.push(Level::Ok, "saved");
        assert_eq!(
            levels(&t),
            [
                (Level::Ok, "saved"),
                (Level::Error, "e"),
                (Level::Ok, "saved")
            ]
        );
        // Another level or link is another message.
        t.push(Level::Warning, "saved");
        t.push_with_link(Level::Warning, "saved", Some(Link::issue("https://x")));
        assert_eq!(t.len(), 4);
    }

    #[test]
    fn overflow_drops_oldest_transient_and_keeps_errors() {
        let mut t = Toasts::default();
        t.push(Level::Error, "e1");
        t.push(Level::Ok, "o1");
        t.push(Level::Error, "e2");
        t.push(Level::Info, "i1");
        t.push(Level::Warning, "w1");
        assert_eq!(
            levels(&t),
            [
                (Level::Error, "e1"),
                (Level::Error, "e2"),
                (Level::Info, "i1"),
                (Level::Warning, "w1")
            ]
        );
        for e in ["e3", "e4", "e5"] {
            t.push(Level::Error, e);
        }
        // Errors wait above the visible four.
        assert_eq!(t.errors(), ["e1", "e2", "e3", "e4", "e5"]);
        let visible: Vec<_> = t.visible().iter().map(|t| t.text.as_str()).collect();
        assert_eq!(visible, ["e2", "e3", "e4", "e5"]);
        // The newest shows even when every older toast is an error.
        t.push(Level::Ok, "o2");
        let visible: Vec<_> = t.visible().iter().map(|t| t.text.as_str()).collect();
        assert_eq!(visible, ["e3", "e4", "e5", "o2"]);
    }

    #[test]
    fn hidden_toast_clock_starts_when_it_shows() {
        let mut t = Toasts::default();
        for e in ["e1", "e2", "e3", "e4"] {
            t.push(Level::Error, e);
        }
        t.push(Level::Ok, "o1");
        t.push(Level::Ok, "o2");
        // "o1" dropped: overflow removes older transient toasts first.
        assert_eq!(t.texts(Level::Ok), ["o2"]);
        t.tick(0.0, false);
        // Four errors and "o2" exceed four: "e1" waits hidden.
        assert_eq!(t.visible()[0].text, "e2");
        t.tick(SHORT_LIFETIME, false);
        assert_eq!(t.texts(Level::Ok), Vec::<&str>::new());
        assert_eq!(t.visible().len(), 4);
    }

    #[test]
    fn failure_is_one_warning_then_the_error_with_link() {
        use stripsmith_app::{Note, UnsupportedModel, Warning};
        let f = Failure {
            error: AppError::UnsupportedModel(UnsupportedModel {
                status_code: Some(0x7A),
                make_and_model: None,
            }),
            notes: vec![
                Note::Warning(Warning::new("printer", "Printer reports toner low")),
                Note::Warning(Warning::new("tape", "Cannot detect tape width")),
            ],
        };
        let m = Message::failure(&f);
        assert_eq!(m.len(), 2, "{m:?}");
        assert_eq!(m[0].level, Level::Warning);
        assert_eq!(
            m[0].text,
            "[printer warning]: Printer reports toner low\n\
             [tape warning]: Cannot detect tape width"
        );
        assert_eq!(m[1].level, Level::Error);
        assert_eq!(m[1].text, f.error.to_string());
        assert_eq!(m[1].link, f.error.issue_url().map(Link::issue));

        let plain: Failure = AppError::usage("Missing printer").into();
        assert_eq!(Message::failure(&plain), [Message::error(&plain.error)]);
        assert_eq!(Message::warnings(Vec::<String>::new()), None);
    }
}
