//! Coordinate mapping between template millimetres, preview pixels and
//! screen points. Every conversion of the canvas goes through this module.

use eframe::egui::{Pos2, Rect, Vec2, pos2, vec2};
use stripsmith_model::{
    Axis, Bounds, DeviceProfile, LabelSheetMedia, Media, Padding, PageMedia, PaperSpec, Template,
    mm_to_dots,
};
use stripsmith_render::{RenderError, SheetLayout};

/// Screen points per inch egui assumes at a zoom factor of 1.
const POINTS_PER_INCH: f64 = 96.0;
const MM_PER_INCH: f64 = 25.4;

/// Layout of the preview image of a label or page, in layout pixels: the
/// pixels of `stripsmith_render::preview` at scale 1.
///
/// On tape the image spans the nominal tape width (at least the printable
/// pins) across, the printable pins sit centred in it, and one pixel is
/// one dot across the tape. Along the tape the preview keeps physical
/// proportions, so a pixel is `25.4 / dpi_y` mm in both directions.
///
/// A page shows the whole sheet, one pixel per printer dot; its printable
/// area lies inside the four margins. A label sheet shows one label the same
/// way, inside the label margins. Preview textures cover parts of
/// this image at their own scale ([`crate::preview`]).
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
    /// left margin of a page or sheet label.
    pub leading_mm: f64,
    /// Margin after the content along x.
    pub trailing_mm: f64,
    /// Width of the label or page in mm, before rounding to pixels: the
    /// length of tape.
    pub length_mm: f64,
}

impl LabelLayout {
    /// Returns the layout of `template`'s preview at the length its stored
    /// tree gives without layout, or `None` when that length depends on
    /// layout, the media is not Brother tape or the profile has no pin
    /// table entry for its cassette.
    pub fn new(template: &Template, profile: &DeviceProfile) -> Option<Self> {
        Self::with_length(template, profile, template.label_length()?)
    }

    /// Returns the layout of the preview of `template`: a page or one label
    /// of a label sheet from its media, tape with `profile` at `length_mm`
    /// (see [`LabelLayout::with_length`]). `None` for tape without a profile
    /// or pin table entry, for label media, and for a label sheet whose
    /// labels have no usable area.
    pub fn of(
        template: &Template,
        profile: Option<&DeviceProfile>,
        length_mm: f64,
    ) -> Option<Self> {
        match &template.media {
            Media::Page(page) => Some(Self::page(page)),
            Media::LabelSheet(sheet) => Self::sheet_label(sheet).ok(),
            Media::Tape(_) | Media::Label(_) => Self::with_length(template, profile?, length_mm),
        }
    }

    /// Returns the layout of a page preview, sized like
    /// `stripsmith_render::preview` sizes it at scale 1.
    pub fn page(page: &PageMedia) -> Self {
        let paper = &page.paper;
        let dots = |mm: f64| mm_to_dots(mm, paper.resolution).round().max(1.0);
        let size_px = vec2(dots(paper.width) as f32, dots(paper.height) as f32);
        Self::on_paper(paper, |axis| paper.outer(axis), &page.margins, size_px)
    }

    /// Returns the layout of the preview of one label of `sheet`, with the
    /// size in dots the renderer gives it ([`SheetLayout::label`]). Fails for
    /// labels without usable area, which the renderer refuses.
    pub fn sheet_label(sheet: &LabelSheetMedia) -> Result<Self, RenderError> {
        let paper = &sheet.paper;
        let (width, height) = SheetLayout::new(sheet, paper.resolution)?
            .label()
            .size_dots();
        Ok(Self::on_paper(
            paper,
            |axis| sheet.label_size(axis),
            &sheet.label_margins,
            vec2(width as f32, height as f32),
        ))
    }

    /// Returns the layout of an area of `size_mm` on `paper` inside
    /// `margins`, whose preview is `size_px` pixels large.
    fn on_paper(
        paper: &PaperSpec,
        size_mm: impl Fn(Axis) -> f64,
        margins: &Padding,
        size_px: Vec2,
    ) -> Self {
        let px_per_mm = mm_to_dots(1.0, paper.resolution);
        let inner = size_mm(Axis::Y) - margins.across(Axis::Y);
        let top_px = (margins.top * px_per_mm) as f32;
        Self {
            width_px: size_px.x,
            height_px: size_px.y,
            top_px,
            // The size in pixels is rounded: the printable area ends with it.
            printable_px: ((inner.max(0.0) * px_per_mm) as f32).min((size_px.y - top_px).max(0.0)),
            px_per_mm,
            leading_mm: margins.left,
            trailing_mm: margins.right,
            length_mm: size_mm(Axis::X),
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
        // The width in pixels is rounded: content ends with the image.
        let trail_px = ((l.length_mm - l.trailing_mm) * l.px_per_mm) as f32;
        let trail = self.origin.x + trail_px.min(l.width_px) * self.scale;
        (lead, trail)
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
                p.paper = p.paper.turned();
            }
            let label = renderer
                .render(
                    &t,
                    &Default::default(),
                    stripsmith_render::RenderTarget::Page { dpi: 300 },
                    &stripsmith_render::MemoryResources::default(),
                )
                .unwrap();
            let img = label.preview(&stripsmith_render::PreviewOptions {
                scale: 1.0,
                ..Default::default()
            });
            let l = LabelLayout::of(&t, None, label.length_mm).unwrap();
            assert_eq!(
                (l.width_px as u32, l.height_px as u32),
                (img.width(), img.height())
            );
            let m = Mapping::centered(l, pos2(0.0, 0.0), Vec2::ZERO, 1.0);
            // Content coordinates start inside the 5 mm margins.
            let origin = m.to_screen(0.0, 0.0) - m.image_rect().min;
            assert!((origin.x - 5.0 * 96.0 / 25.4).abs() < 0.01);
            assert!((origin.y - 5.0 * 96.0 / 25.4).abs() < 0.01);
        }
    }

    /// The mapping of a label has the renderer's size, also where the label
    /// size falls between two dots, and its marks stay inside the image.
    #[test]
    fn sheet_label_layout_matches_preview_image() {
        use std::num::NonZeroU32;
        use stripsmith_model::LabelGap;

        let mut renderer = stripsmith_render::Renderer::new(stripsmith_render::RendererOptions {
            system_fonts: false,
        });
        let n = |v| NonZeroU32::new(v).unwrap();
        for (columns, rows, gap, margin) in [(3, 8, 0.0, 5.0), (7, 13, 1.3, 0.0), (2, 5, 2.54, 1.1)]
        {
            let portrait = LabelSheetMedia {
                gap: LabelGap { x: gap, y: 0.0 },
                sheet_margins: Padding::uniform(3.7),
                label_margins: Padding {
                    left: margin,
                    ..Padding::default()
                },
                ..LabelSheetMedia::new(PaperSpec::new(210.0, 297.0, 300), n(columns), n(rows))
            };
            for sheet in [portrait.turned(), portrait] {
                let label = SheetLayout::new(&sheet, 300).unwrap().label();
                let t = Template::new("t", Media::LabelSheet(sheet.clone()));
                let rendered = renderer
                    .render(
                        &t,
                        &Default::default(),
                        stripsmith_render::RenderTarget::Page { dpi: 300 },
                        &stripsmith_render::MemoryResources::default(),
                    )
                    .unwrap();
                let img = rendered.preview(&stripsmith_render::PreviewOptions {
                    scale: 1.0,
                    ..Default::default()
                });
                let l = LabelLayout::of(&t, None, rendered.length_mm).unwrap();
                let size = (l.width_px as u32, l.height_px as u32);
                assert_eq!(size, (img.width(), img.height()));
                assert_eq!((size.0 as usize, size.1 as usize), label.size_dots());

                let m = Mapping::centered(l, pos2(0.0, 0.0), Vec2::ZERO, 1.0);
                let image = m.image_rect();
                let (lead, trail) = m.margin_xs();
                assert!(image.left() <= lead && trail <= image.right());
                assert!(m.printable_rect().bottom() <= image.bottom() + 1e-3);
                let origin = m.to_screen(0.0, 0.0) - image.min;
                let left = sheet.label_margins.left * 96.0 / 25.4;
                assert!((f64::from(origin.x) - left).abs() < 0.01);
            }
        }

        let mut none = LabelSheetMedia::new(PaperSpec::new(210.0, 297.0, 300), n(3), n(8));
        none.label_margins = Padding::uniform(30.0);
        let t = Template::new("t", Media::LabelSheet(none));
        assert_eq!(LabelLayout::of(&t, None, 0.0), None);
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
