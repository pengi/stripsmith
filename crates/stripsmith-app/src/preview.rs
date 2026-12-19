//! Preview requests and the rule that chooses how a preview draws.

use image::RgbaImage;
use schemars::JsonSchema;
use serde::Deserialize;
use stripsmith_model::{Media, PageMedia, PageOutput};
use stripsmith_render::{LabelScene, Overlays, PreviewMode, RasterScale, Rasterizer};

use crate::error::{AppError, Result};
use crate::load::default_preview_scale;

/// Largest preview scale in preview pixels per printer dot; bounds the PNG
/// size a client can request.
pub const MAX_PREVIEW_SCALE: f32 = 32.0;

/// Look a client asks for.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ModeRequest {
    /// [`auto_mode`] picks by media and scale.
    #[default]
    Auto,
    /// Printer dots, as printed.
    Dots,
    /// Antialiased coverage at the preview scale.
    Smooth,
}

impl ModeRequest {
    /// Returns the look to draw `media` in at `px_per_dot`.
    pub fn resolve(self, media: &Media, px_per_dot: f64) -> PreviewMode {
        match self {
            Self::Auto => auto_mode(media, px_per_dot),
            Self::Dots => PreviewMode::Dots,
            Self::Smooth => PreviewMode::Smooth,
        }
    }
}

/// Size of a preview image.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub enum PreviewScale {
    /// [`default_preview_scale`] of the media.
    #[default]
    Default,
    /// Preview pixels per printer dot, above 0 and at most
    /// [`MAX_PREVIEW_SCALE`].
    PerDot(f32),
    /// Preview pixels per mm, above 0 and at most the pixels per mm of
    /// [`MAX_PREVIEW_SCALE`] on the media's grid.
    PerMm(f32),
}

/// Returns the look of a preview of `media` at `px_per_dot` preview (or
/// screen) pixels per printer dot: printer dots once a dot covers a
/// pixel, the smooth view below that. Vector page media print no dots and
/// show the smooth view at every scale.
pub fn auto_mode(media: &Media, px_per_dot: f64) -> PreviewMode {
    match media {
        Media::Page(PageMedia {
            output: PageOutput::Vector,
            ..
        }) => PreviewMode::Smooth,
        Media::Tape(_) | Media::Label(_) | Media::Page(_) if px_per_dot >= 1.0 => PreviewMode::Dots,
        Media::Tape(_) | Media::Label(_) | Media::Page(_) => PreviewMode::Smooth,
    }
}

/// Preview settings of [`crate::Workspace::render_preview`].
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct PreviewRequest {
    pub scale: PreviewScale,
    pub mode: ModeRequest,
    /// Outlines the printable area and marks the margins.
    pub overlays: bool,
}

/// Preview image and the look it was drawn in.
#[derive(Debug, Clone, PartialEq)]
pub struct DrawnPreview {
    pub image: RgbaImage,
    pub mode: PreviewMode,
}

/// Returns the raster scale `scale` asks for on `label`'s media.
fn resolve_scale(scale: PreviewScale, label: &LabelScene, media: &Media) -> Result<RasterScale> {
    let max = f64::from(MAX_PREVIEW_SCALE);
    let invalid_dot = |v: f32| {
        AppError::workspace(format!(
            "Invalid scale {v}, expected above 0 and at most {MAX_PREVIEW_SCALE}"
        ))
    };
    match scale {
        PreviewScale::Default => Ok(RasterScale::new(f64::from(default_preview_scale(media)))?),
        PreviewScale::PerDot(v) if v.is_finite() && v > 0.0 && v <= MAX_PREVIEW_SCALE => {
            Ok(RasterScale::new(f64::from(v))?)
        }
        PreviewScale::PerDot(v) => Err(invalid_dot(v)),
        PreviewScale::PerMm(v) => {
            let max_per_mm = max * f64::from(label.scene.grid().y) / 25.4;
            let raster = label.scene.scale_for_px_per_mm(f64::from(v));
            match raster {
                Ok(r) if r.px_per_dot() <= max => Ok(r),
                _ => Err(AppError::workspace(format!(
                    "Invalid pixels per mm {v}, expected above 0 and at most {max_per_mm:.1}"
                ))),
            }
        }
    }
}

/// Draws the preview of `label` on `media` as `request` says. Smooth
/// previews rasterize the scene at the preview scale; the print raster is
/// not built.
pub fn draw_preview(
    label: &LabelScene,
    media: &Media,
    request: PreviewRequest,
    rasterizer: &mut Rasterizer,
) -> Result<DrawnPreview> {
    let scale = resolve_scale(request.scale, label, media)?;
    let mode = request.mode.resolve(media, scale.px_per_dot());
    let overlays = Overlays {
        printable_area: request.overlays,
        margins: request.overlays,
        bounds: request.overlays,
    };
    let image = label
        .scene
        .preview_image(rasterizer, scale, mode, overlays, &label.bounds)?;
    Ok(DrawnPreview { image, mode })
}
