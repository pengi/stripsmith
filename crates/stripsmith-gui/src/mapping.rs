//! Coordinate mapping between template millimetres, preview pixels and
//! screen points. Every conversion of the canvas goes through this module.

use eframe::egui::{Pos2, Rect, Vec2, pos2, vec2};
use stripsmith_model::{Axis, Bounds, DeviceProfile, Media, PageMedia, Template, mm_to_dots};

/// Screen points per inch egui assumes at a zoom factor of 1.
const POINTS_PER_INCH: f64 = 96.0;
const MM_PER_INCH: f64 = 25.4;

/// Layout of the preview image of a label or page, in preview pixels.
///
/// Tape mirrors `stripsmith_render::preview` at scale 1: the image spans
/// the nominal tape width (at least the printable pins) across, the
/// printable pins sit centred in it, and one pixel is one dot across the
/// tape. Along the tape the preview keeps physical proportions, so a pixel
/// is `25.4 / dpi_y` mm in both directions.
///
/// A page shows the whole sheet at [`preview_scale`]; its printable area
/// lies inside the four margins.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct LabelLayout {
    /// Image size in pixels.
    pub width_px: f32,
    pub height_px: f32,
    /// First pixel row of the printable area.
    pub top_px: f32,
    /// Height of the printable area in pixels: the head pins on tape.
    pub printable_px: f32,
    /// Preview pixels per millimetre, both axes.
    pub px_per_mm: f64,
    /// Margin before the content along x: the leading margin of tape, the
    /// left margin of a page.
    pub leading_mm: f64,
    /// Margin after the content along x.
    pub trailing_mm: f64,
    /// Width of the image in mm: the label length, the page width.
    pub length_mm: f64,
}

/// Returns the preview pixels per printer dot that front ends render
/// `media` at: 1 for tape, so dots stay sharp when zoomed; for a page,
/// [`stripsmith_app::default_preview_scale`], so an A4 sheet at 300 dpi
/// stays near 2000 px on its long side.
pub fn preview_scale(media: &Media) -> f32 {
    match media {
        Media::Page(_) => stripsmith_app::default_preview_scale(media),
        Media::Tape(_) | Media::Label(_) => 1.0,
    }
}

/// Returns the scale of a thumbnail of `media` whose long side is about
/// `long_px` pixels: 1 for tape, whose labels are small.
pub fn thumb_scale(media: &Media, long_px: f64) -> f32 {
    match media {
        Media::Page(p) => {
            let long_dots = mm_to_dots(p.width.max(p.height), p.resolution);
            if long_dots > 0.0 {
                (long_px / long_dots).min(1.0) as f32
            } else {
                1.0
            }
        }
        Media::Tape(_) | Media::Label(_) => 1.0,
    }
}

impl LabelLayout {
    /// Returns the layout of `template`'s preview at the length its stored
    /// tree gives without layout, or `None` when that length depends on
    /// layout, the media is not Brother tape or the profile has no pin
    /// table entry for its cassette.
    pub fn new(template: &Template, profile: &DeviceProfile) -> Option<Self> {
        Self::with_length(template, profile, template.label_length()?)
    }

    /// Returns the layout of the preview of `template`: a page from its
    /// media, tape with `profile` at `length_mm` (see
    /// [`LabelLayout::with_length`]). `None` for tape without a profile
    /// or pin table entry, and for label media.
    pub fn of(
        template: &Template,
        profile: Option<&DeviceProfile>,
        length_mm: f64,
    ) -> Option<Self> {
        match &template.media {
            Media::Page(page) => Some(Self::page(page, preview_scale(&template.media))),
            _ => Self::with_length(template, profile?, length_mm),
        }
    }

    /// Returns the layout of a page preview at `scale` pixels per dot,
    /// sized like `stripsmith_render::preview` sizes it.
    pub fn page(page: &PageMedia, scale: f32) -> Self {
        let dots = |mm: f64| mm_to_dots(mm, page.resolution).round().max(1.0);
        let scale = f64::from(scale);
        let px = |mm: f64| (dots(mm) * scale).round().max(1.0);
        let width = px(page.width);
        let height = px(page.height);
        let px_per_mm = mm_to_dots(1.0, page.resolution) * scale;
        let m = &page.margins;
        Self {
            width_px: width as f32,
            height_px: height as f32,
            top_px: (m.top * px_per_mm) as f32,
            printable_px: (page.inner(Axis::Y).max(0.0) * px_per_mm) as f32,
            px_per_mm,
            leading_mm: m.left,
            trailing_mm: m.right,
            length_mm: page.width,
        }
    }

    /// Returns the layout of a preview of `template` that is `length_mm`
    /// long, margins included: the length a render resolved, which hug and
    /// auto layout make depend on the data row.
    pub fn with_length(
        template: &Template,
        profile: &DeviceProfile,
        length_mm: f64,
    ) -> Option<Self> {
        let tape = template.media.brother_tape().ok()?;
        let tw = profile.tape_for(&tape.cassette())?;
        let pins = f64::from(tw.pin_count);
        let tape_dots = tape.size * f64::from(profile.dpi_y) / MM_PER_INCH;
        let height = tape_dots.round().max(pins.ceil());
        let top = ((height - pins) / 2.0).round();
        let length_dots = profile.x_mm_to_dots(length_mm).round().max(1.0);
        let sx = f64::from(profile.dpi_y) / f64::from(profile.dpi_x);
        let width = (length_dots * sx).round().max(1.0);
        Some(Self {
            width_px: width as f32,
            height_px: height as f32,
            top_px: top as f32,
            printable_px: pins as f32,
            px_per_mm: f64::from(profile.dpi_y) / MM_PER_INCH,
            leading_mm: tape.margins.leading,
            trailing_mm: tape.margins.trailing,
            length_mm,
        })
    }

    pub fn size(&self) -> Vec2 {
        vec2(self.width_px, self.height_px)
    }

    /// Returns screen points per preview pixel at `zoom` (1 = physical
    /// size on a 96 dpi screen).
    pub fn points_per_px(&self, zoom: f32) -> f32 {
        (f64::from(zoom) * POINTS_PER_INCH / MM_PER_INCH / self.px_per_mm) as f32
    }
}

/// Placement of a label preview on screen.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Mapping {
    pub layout: LabelLayout,
    /// Screen position of the preview's top-left pixel corner.
    pub origin: Pos2,
    /// Screen points per preview pixel.
    pub scale: f32,
}

impl Mapping {
    /// Places the preview centred on `center` shifted by `pan`, at `zoom`.
    pub fn centered(layout: LabelLayout, center: Pos2, pan: Vec2, zoom: f32) -> Self {
        let scale = layout.points_per_px(zoom);
        let origin = center + pan - layout.size() * scale / 2.0;
        Self {
            layout,
            origin,
            scale,
        }
    }

    /// Returns screen points per millimetre.
    pub fn points_per_mm(&self) -> f64 {
        self.layout.px_per_mm * f64::from(self.scale)
    }

    /// Returns the screen rectangle of the whole preview image.
    pub fn image_rect(&self) -> Rect {
        Rect::from_min_size(self.origin, self.layout.size() * self.scale)
    }

    /// Converts template coordinates (x from the end of the leading margin,
    /// y from the top of the printable area) to a screen position.
    pub fn to_screen(&self, x_mm: f64, y_mm: f64) -> Pos2 {
        let l = &self.layout;
        let px = (l.leading_mm + x_mm) * l.px_per_mm;
        let py = f64::from(l.top_px) + y_mm * l.px_per_mm;
        self.origin + vec2(px as f32, py as f32) * self.scale
    }

    /// Converts a screen position to template coordinates.
    pub fn to_mm(&self, pos: Pos2) -> (f64, f64) {
        let l = &self.layout;
        let rel = (pos - self.origin) / self.scale;
        let x = f64::from(rel.x) / l.px_per_mm - l.leading_mm;
        let y = (f64::from(rel.y) - f64::from(l.top_px)) / l.px_per_mm;
        (x, y)
    }

    /// Converts a screen distance to millimetres.
    pub fn to_mm_len(&self, points: f32) -> f64 {
        f64::from(points) / self.points_per_mm()
    }

    /// Returns the screen rectangle of element bounds.
    pub fn bounds_rect(&self, bounds: &Bounds) -> Rect {
        Rect::from_two_pos(
            self.to_screen(bounds.x, bounds.y),
            self.to_screen(bounds.right(), bounds.bottom()),
        )
    }

    /// Returns the screen rectangle of the printable area along the whole
    /// label length.
    pub fn printable_rect(&self) -> Rect {
        let l = &self.layout;
        let top = self.origin.y + l.top_px * self.scale;
        Rect::from_min_max(
            pos2(self.origin.x, top),
            pos2(
                self.origin.x + l.width_px * self.scale,
                top + l.printable_px * self.scale,
            ),
        )
    }

    /// Returns the screen x positions of the leading and trailing margin
    /// edges.
    pub fn margin_xs(&self) -> (f32, f32) {
        let l = &self.layout;
        let lead = self.to_screen(0.0, 0.0).x;
        let trail =
            self.origin.x + ((l.length_mm - l.trailing_mm) * l.px_per_mm) as f32 * self.scale;
        (lead, trail)
    }

    /// Returns the image texture coordinates (0..1) of element bounds,
    /// for drawing the rendered content of bounds elsewhere.
    pub fn bounds_uv(&self, bounds: &Bounds) -> Rect {
        let r = self.bounds_rect(bounds);
        let img = self.image_rect();
        let size = img.size();
        Rect::from_min_max(
            pos2(
                (r.min.x - img.min.x) / size.x,
                (r.min.y - img.min.y) / size.y,
            ),
            pos2(
                (r.max.x - img.min.x) / size.x,
                (r.max.y - img.min.y) / size.y,
            ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use stripsmith_model::{LabelLength, MaterialType, TapeMedia, pt_p750w};

    fn tape_mut(t: &mut Template) -> &mut TapeMedia {
        t.media.as_tape_mut().unwrap()
    }

    #[test]
    fn layout_matches_preview_image() {
        let profile = pt_p750w();
        let mut renderer = stripsmith_render::Renderer::new(stripsmith_render::RendererOptions {
            system_fonts: false,
        });
        for width in [3.5, 6.0, 9.0, 12.0, 18.0, 24.0] {
            let mut t = stripsmith_app::new_template("t", width, 180).unwrap();
            tape_mut(&mut t).length = LabelLength::Fixed(33.3);
            let label = renderer
                .render(
                    &t,
                    &Default::default(),
                    &profile,
                    &stripsmith_render::MemoryResources::default(),
                )
                .unwrap();
            let img = label.preview(&stripsmith_render::PreviewOptions {
                scale: 1.0,
                ..Default::default()
            });
            let l = LabelLayout::new(&t, &profile).unwrap();
            assert_eq!(l.width_px as u32, img.width(), "{width}");
            assert_eq!(l.height_px as u32, img.height(), "{width}");
        }
        // Tubes use their own pin ranges.
        for tube in &profile.tube_widths {
            let material = match tube.family {
                stripsmith_model::TapeFamily::HeatShrink3To1 => MaterialType::HeatShrink3To1,
                _ => MaterialType::HeatShrink,
            };
            let mut t = stripsmith_app::new_template("t", 12.0, 180).unwrap();
            let tape = tape_mut(&mut t);
            tape.common.material.r#type = material;
            tape.size = tube.geometry.width_mm;
            tape.length = LabelLength::Fixed(40.0);
            let label = renderer
                .render(
                    &t,
                    &Default::default(),
                    &profile,
                    &stripsmith_render::MemoryResources::default(),
                )
                .unwrap();
            let img = label.preview(&stripsmith_render::PreviewOptions {
                scale: 1.0,
                ..Default::default()
            });
            let l = LabelLayout::new(&t, &profile).unwrap();
            let name = format!("{:?} {}", tube.family, tube.geometry.width_mm);
            assert_eq!(l.width_px as u32, img.width(), "{name}");
            assert_eq!(l.height_px as u32, img.height(), "{name}");
            assert_eq!(l.printable_px as u32, tube.geometry.pin_count, "{name}");
        }
    }

    #[test]
    fn page_layout_matches_preview_image() {
        let mut renderer = stripsmith_render::Renderer::new(stripsmith_render::RendererOptions {
            system_fonts: false,
        });
        let a4 = stripsmith_model::PageSize::from_pwg("iso_a4_210x297mm").unwrap();
        for landscape in [false, true] {
            let mut t = Template::new("t", Media::page(a4));
            if landscape {
                let Media::Page(p) = &mut t.media else {
                    unreachable!()
                };
                std::mem::swap(&mut p.width, &mut p.height);
            }
            let scale = preview_scale(&t.media);
            assert!(scale < 1.0);
            let label = renderer
                .render(
                    &t,
                    &Default::default(),
                    stripsmith_render::RenderTarget::Page { dpi: 300 },
                    &stripsmith_render::MemoryResources::default(),
                )
                .unwrap();
            let img = label.preview(&stripsmith_render::PreviewOptions {
                scale,
                ..Default::default()
            });
            let l = LabelLayout::of(&t, None, label.length_mm).unwrap();
            assert_eq!(
                (l.width_px as u32, l.height_px as u32),
                (img.width(), img.height())
            );
            assert!(img.width().max(img.height()) <= 2000);
            let m = Mapping::centered(l, pos2(0.0, 0.0), Vec2::ZERO, 1.0);
            // Content coordinates start inside the 5 mm margins.
            let origin = m.to_screen(0.0, 0.0) - m.image_rect().min;
            assert!((origin.x - 5.0 * 96.0 / 25.4).abs() < 0.01);
            assert!((origin.y - 5.0 * 96.0 / 25.4).abs() < 0.01);
        }
    }

    #[test]
    fn round_trip() {
        let profile = pt_p750w();
        let t = stripsmith_app::new_template("t", 12.0, 180).unwrap();
        let l = LabelLayout::new(&t, &profile).unwrap();
        let m = Mapping::centered(l, pos2(400.0, 300.0), vec2(12.0, -7.0), 3.0);
        let p = m.to_screen(5.5, 2.25);
        let (x, y) = m.to_mm(p);
        assert!((x - 5.5).abs() < 1e-4 && (y - 2.25).abs() < 1e-4);
        // y = 0 is the first printable pin row.
        assert!((m.to_screen(0.0, 0.0).y - m.printable_rect().top()).abs() < 1e-3);
        let pt = m.points_per_mm();
        assert!((pt - 3.0 * 96.0 / 25.4).abs() < 1e-3);
    }
}
