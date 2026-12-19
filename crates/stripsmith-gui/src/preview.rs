//! Look and placement of label previews on screen.
//!
//! Previews are rasterized by the preview worker
//! ([`crate::preview_worker`]) at the size they show, never at printer
//! resolution for a whole page. Positions are in layout pixels: the
//! pixels of the preview image at scale 1 (see
//! [`crate::mapping::LabelLayout`]), one pixel per printer dot across the
//! tape or page. A preview texture covers a rectangle of layout pixels and
//! is painted there, at its own view, until a newer one replaces it.

use eframe::egui::{Color32, Painter, Pos2, Rect, TextureHandle, TextureOptions, Vec2, pos2};
use stripsmith_app::auto_mode;
use stripsmith_model::Media;
use stripsmith_render::PreviewMode;

/// Part of the visible preview added on each side of a canvas raster, so
/// small pans show content at once.
pub const VIEW_MARGIN: f32 = 0.25;

/// How a preview draws: printer dots or the smooth view.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Look {
    /// One block per printer dot, as printed: rasterized at the design
    /// grid and scaled up without filtering.
    Dots,
    /// Grey coverage at `scale` preview pixels per printer dot (below
    /// one, or any for vector pages), filtered linearly.
    Smooth { scale: f64 },
}

impl Look {
    /// Returns the look of a preview of `media` shown at `px_per_dot`
    /// physical screen pixels per printer dot: printer dots once a dot
    /// covers a screen pixel, the smooth view below that. Vector page
    /// media print no dots and show the smooth view at every zoom.
    pub fn for_screen(media: &Media, px_per_dot: f64) -> Self {
        match auto_mode(media, px_per_dot) {
            PreviewMode::Dots => Self::Dots,
            PreviewMode::Smooth => Self::Smooth { scale: px_per_dot },
        }
    }

    /// Returns the preview pixels per printer dot the raster has.
    pub fn scale(self) -> f64 {
        match self {
            Self::Dots => 1.0,
            Self::Smooth { scale } => scale,
        }
    }

    /// Returns how the render crate colours the raster.
    pub fn mode(self) -> PreviewMode {
        match self {
            Self::Dots => PreviewMode::Dots,
            Self::Smooth { .. } => PreviewMode::Smooth,
        }
    }

    /// Returns the texture filter: nearest keeps dots crisp when scaled
    /// up; linear smooths a raster drawn near screen resolution.
    pub fn filter(self) -> TextureOptions {
        match self {
            Self::Dots => TextureOptions::NEAREST,
            Self::Smooth { .. } => TextureOptions::LINEAR,
        }
    }
}

/// Part of a preview to rasterize.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Region {
    /// Rectangle of layout pixels in `look`, clipped to the image.
    Window { look: Look, window: Rect },
    /// The whole preview fitted into `size` physical pixels, the look
    /// chosen by [`Look::for_screen`] for that size.
    Fit { size: Vec2 },
}

/// Rasterized part of a preview with its place in layout pixels.
#[derive(Clone)]
pub struct PreviewImage {
    pub texture: TextureHandle,
    /// Rectangle of layout pixels the texture covers.
    pub window: Rect,
    pub look: Look,
    /// Time to rasterize and colour it, ms.
    pub ms: f32,
}

impl std::fmt::Debug for PreviewImage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("PreviewImage")
            .field("window", &self.window)
            .field("look", &self.look)
            .finish_non_exhaustive()
    }
}

impl PreviewImage {
    /// Returns the screen rectangle of the texture for a preview whose
    /// layout pixel (0, 0) lies at `origin`, `points_per_px` points per
    /// layout pixel.
    pub fn screen_rect(&self, origin: Pos2, points_per_px: f32) -> Rect {
        Rect::from_min_max(
            origin + self.window.min.to_vec2() * points_per_px,
            origin + self.window.max.to_vec2() * points_per_px,
        )
    }

    /// Paints the texture at its place.
    pub fn paint(&self, painter: &Painter, origin: Pos2, points_per_px: f32, tint: Color32) {
        let mut rect = self.screen_rect(origin, points_per_px);
        if let Look::Smooth { .. } = self.look {
            // A smooth texture holds one texel per physical pixel; a
            // fractional offset would blend every texel with its neighbour.
            let ppp = painter.pixels_per_point();
            let min = rect.min.to_vec2() * ppp;
            rect = rect.translate((min.round() - min) / ppp);
        }
        painter.image(
            self.texture.id(),
            rect,
            Rect::from_min_max(Pos2::ZERO, pos2(1.0, 1.0)),
            tint,
        );
    }

    /// Returns the texture coordinates of `screen`, a rectangle painted
    /// at the same place, for drawing that part of the texture elsewhere.
    pub fn uv_of(&self, screen: Rect, origin: Pos2, points_per_px: f32) -> Rect {
        let r = self.screen_rect(origin, points_per_px);
        let size = r.size();
        Rect::from_min_max(
            pos2(
                (screen.min.x - r.min.x) / size.x,
                (screen.min.y - r.min.y) / size.y,
            ),
            pos2(
                (screen.max.x - r.min.x) / size.x,
                (screen.max.y - r.min.y) / size.y,
            ),
        )
    }
}

/// Returns the window to rasterize for `visible` layout pixels in
/// `look`: grown by [`VIEW_MARGIN`] on each side, then shrunk around its
/// centre so the texture stays within `max_side` pixels per side.
pub fn window_around(visible: Rect, look: Look, max_side: usize) -> Rect {
    let grown = visible.expand2(visible.size() * VIEW_MARGIN);
    let max_layout = (max_side as f64 / look.scale()) as f32;
    let size = grown.size().min(Vec2::splat(max_layout));
    Rect::from_center_size(grown.center(), size)
}

/// Returns the colour of the media under the ink, for areas no texture
/// covers yet; `None` for clear tape, which shows the canvas behind it.
pub fn media_fill(media: &Media) -> Option<Color32> {
    stripsmith_render::color_rgb(&media.material().color)
        .map(|[r, g, b]| Color32::from_rgb(r, g, b))
}

#[cfg(test)]
mod tests {
    use super::*;
    use stripsmith_model::{Padding, PageMedia, PageOutput};

    #[test]
    fn dots_once_a_dot_covers_a_pixel() {
        let media = Media::default();
        assert_eq!(Look::for_screen(&media, 1.0), Look::Dots);
        assert_eq!(Look::for_screen(&media, 7.5).scale(), 1.0);
        assert_eq!(Look::for_screen(&media, 0.4), Look::Smooth { scale: 0.4 });
    }

    #[test]
    fn vector_pages_stay_smooth() {
        let mut page = PageMedia::new(210.0, 297.0, Padding::uniform(5.0), 300);
        for scale in [0.4, 1.0, 48.0] {
            let media = Media::Page(page.clone());
            assert_eq!(Look::for_screen(&media, scale), Look::Smooth { scale });
        }
        page.paper.output = PageOutput::Raster;
        let media = Media::Page(page);
        assert_eq!(Look::for_screen(&media, 1.0), Look::Dots);
        assert_eq!(Look::for_screen(&media, 0.4), Look::Smooth { scale: 0.4 });
    }

    #[test]
    fn window_grows_and_respects_texture_limit() {
        let visible = Rect::from_min_size(pos2(100.0, 50.0), Vec2::new(400.0, 200.0));
        let w = window_around(visible, Look::Dots, 8192);
        assert_eq!(w, Rect::from_min_max(pos2(0.0, 0.0), pos2(600.0, 300.0)));
        let w = window_around(visible, Look::Smooth { scale: 0.5 }, 400);
        assert_eq!(w.size(), Vec2::new(600.0, 300.0));
        let w = window_around(visible, Look::Dots, 500);
        assert_eq!(w.size(), Vec2::new(500.0, 300.0));
        assert_eq!(w.center(), visible.center());
    }
}
