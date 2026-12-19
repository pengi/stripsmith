//! Preview requests and the rule that chooses how a preview draws.
//! [`draw_preview`] draws one label, [`PreviewSheets`] whole label sheets.

use std::collections::BTreeMap;

use image::RgbaImage;
use schemars::JsonSchema;
use serde::Deserialize;
use stripsmith_model::{Media, PageOutput, PaperSpec};
use stripsmith_render::{
    ComposedSheet, LabelScene, Overlays, PreviewMode, RasterScale, Rasterizer, Scene,
    SheetAllocator, SheetLayout,
};

use crate::error::{AppError, Result};
use crate::load::{default_preview_scale, default_sheet_preview_scale};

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
        self.resolve_output(media.paper().map(|p| p.output), px_per_dot)
    }

    /// Resolves for paper with `output`, or tape and labels for `None`.
    fn resolve_output(self, output: Option<PageOutput>, px_per_dot: f64) -> PreviewMode {
        match self {
            Self::Auto => auto_output_mode(output, px_per_dot),
            Self::Dots => PreviewMode::Dots,
            Self::Smooth => PreviewMode::Smooth,
        }
    }
}

/// Size of a preview image.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub enum PreviewScale {
    /// [`default_preview_scale`] of the media, or
    /// [`default_sheet_preview_scale`] for a whole label sheet.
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
/// pixel, the smooth view below that. Vector media on paper print no dots
/// and show the smooth view at every scale.
pub fn auto_mode(media: &Media, px_per_dot: f64) -> PreviewMode {
    auto_output_mode(media.paper().map(|p| p.output), px_per_dot)
}

fn auto_output_mode(output: Option<PageOutput>, px_per_dot: f64) -> PreviewMode {
    match output {
        Some(PageOutput::Vector) => PreviewMode::Smooth,
        Some(PageOutput::Raster) | None if px_per_dot >= 1.0 => PreviewMode::Dots,
        Some(PageOutput::Raster) | None => PreviewMode::Smooth,
    }
}

/// Preview settings of [`crate::Workspace::render_preview`] and
/// [`crate::Workspace::render_sheet_preview`].
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct PreviewRequest {
    pub scale: PreviewScale,
    pub mode: ModeRequest,
    /// Outlines the printable area and marks the margins; on a whole label
    /// sheet, outlines every label instead.
    pub overlays: bool,
}

/// Preview image and the look it was drawn in.
#[derive(Debug, Clone, PartialEq)]
pub struct DrawnPreview {
    pub image: RgbaImage,
    pub mode: PreviewMode,
}

/// Returns the raster scale `scale` asks for on a grid of `dpi` dots per
/// inch, where `default` is the default scale.
fn resolve_scale(scale: PreviewScale, dpi: u32, default: f32) -> Result<RasterScale> {
    let max = f64::from(MAX_PREVIEW_SCALE);
    let invalid_dot = |v: f32| {
        AppError::workspace(format!(
            "Invalid scale {v}, expected above 0 and at most {MAX_PREVIEW_SCALE}"
        ))
    };
    match scale {
        PreviewScale::Default => Ok(RasterScale::new(f64::from(default))?),
        PreviewScale::PerDot(v) if v.is_finite() && v > 0.0 && v <= MAX_PREVIEW_SCALE => {
            Ok(RasterScale::new(f64::from(v))?)
        }
        PreviewScale::PerDot(v) => Err(invalid_dot(v)),
        PreviewScale::PerMm(v) => {
            let dots_per_mm = f64::from(dpi) / 25.4;
            let max_per_mm = max * dots_per_mm;
            match RasterScale::new(f64::from(v) / dots_per_mm) {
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
    let dpi = label.scene.grid().y;
    let scale = resolve_scale(request.scale, dpi, default_preview_scale(media))?;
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

/// Label sheets a data set fills, ready to draw as previews.
#[derive(Debug, Clone)]
pub struct PreviewSheets<'a> {
    paper: &'a PaperSpec,
    layout: SheetLayout,
    sheets: Vec<ComposedSheet>,
}

impl<'a> PreviewSheets<'a> {
    /// Composes `labels` labels on sheets of `media` where `allocator` puts
    /// them, on the design grid of the paper. Fails for other media than
    /// label sheets and for labels without usable area.
    pub fn new(media: &'a Media, labels: usize, allocator: &dyn SheetAllocator) -> Result<Self> {
        let sheet = media.as_label_sheet().ok_or_else(|| {
            AppError::workspace(format!(
                "Unsupported {} media for sheet preview, expected label_sheet media",
                media.type_name()
            ))
        })?;
        let layout = SheetLayout::new(sheet, sheet.paper.resolution)?;
        Ok(Self {
            paper: &sheet.paper,
            sheets: layout.compose(labels, allocator)?,
            layout,
        })
    }

    /// Returns the paper of the sheets.
    pub fn paper(&self) -> &'a PaperSpec {
        self.paper
    }

    /// Returns the sheets that hold labels, in printing order.
    pub fn sheets(&self) -> &[ComposedSheet] {
        &self.sheets
    }

    /// Draws the whole `sheet` as `request` says. `scene` builds the label
    /// of a 0-based data row at the paper's resolution; it runs once per
    /// label on this sheet, in label order.
    pub fn draw(
        &self,
        sheet: &ComposedSheet,
        mut scene: impl FnMut(usize) -> Result<Scene>,
        request: PreviewRequest,
        rasterizer: &mut Rasterizer,
    ) -> Result<DrawnPreview> {
        let scale = resolve_scale(
            request.scale,
            self.paper.resolution,
            default_sheet_preview_scale(self.paper),
        )?;
        let mode = request
            .mode
            .resolve_output(Some(self.paper.output), scale.px_per_dot());
        let scenes = sheet
            .labels
            .iter()
            .map(|placed| Ok((placed.label, scene(placed.label)?)))
            .collect::<Result<BTreeMap<usize, Scene>>>()?;
        let page = self.layout.page(sheet, |label| &scenes[&label])?;
        let mut image = page.preview(rasterizer, scale, mode)?;
        if request.overlays {
            self.layout.outline_labels(&mut image, scale);
        }
        Ok(DrawnPreview { image, mode })
    }
}
