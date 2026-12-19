//! Loads templates with their resources and builds the renderer.

use std::path::Path;

use std::collections::BTreeMap;
use stripsmith_bundle::{Bundle, load_template_json};

use stripsmith_model::{
    Axis, Cassette, Color, DeviceProfile, ElementKind, LabelLength, Media, PaperSpec, TapeMedia,
    Template, device_profile, mm_to_dots, resolutions, validate,
};
use stripsmith_render::{MemoryResources, RenderTarget, Renderer, RendererOptions};

use crate::error::AppError;
use crate::issue::Issue;
use crate::page_print::validate_page;

/// Template read from disk with its resources.
#[derive(Debug, Clone)]
pub struct Loaded {
    pub template: Template,
    pub resources: MemoryResources,
    pub missing_assets: Vec<String>,
}

/// Loads a `.json` template, a `.strip` ZIP or a bundle directory.
pub fn load_template(path: &Path, font_dirs: &[std::path::PathBuf]) -> Result<Loaded, AppError> {
    let is_json = path.is_file()
        && path
            .extension()
            .is_some_and(|e| e.eq_ignore_ascii_case("json"));
    let (template, assets, bundle_fonts, missing_assets) = if is_json {
        (
            load_template_json(path)?,
            Default::default(),
            Default::default(),
            Vec::new(),
        )
    } else {
        let b = Bundle::load(path)?;
        let missing = b.missing_assets();
        (b.template, b.assets, b.fonts, missing)
    };
    // Bundle fonts come last so they win over `--font-dir` files of equal name.
    let mut fonts = read_font_dirs(font_dirs)?;
    fonts.extend(bundle_fonts);
    Ok(Loaded {
        template,
        resources: MemoryResources { assets, fonts },
        missing_assets,
    })
}

/// Reads font files of the directories into a map keyed by file name.
pub fn read_font_dirs(
    dirs: &[std::path::PathBuf],
) -> Result<std::collections::BTreeMap<String, Vec<u8>>, AppError> {
    let mut fonts = std::collections::BTreeMap::new();
    for dir in dirs {
        let entries = std::fs::read_dir(dir).map_err(|e| AppError::io(dir, e))?;
        let mut paths: Vec<_> = entries
            .filter_map(Result::ok)
            .map(|e| e.path())
            .filter(|p| {
                p.is_file()
                    && p.extension().is_some_and(|e| {
                        ["ttf", "otf", "ttc"]
                            .iter()
                            .any(|x| e.eq_ignore_ascii_case(x))
                    })
            })
            .collect();
        paths.sort();
        for p in paths {
            let data = std::fs::read(&p).map_err(|e| AppError::io(&p, e))?;
            if let Some(name) = p.file_name() {
                fonts.insert(name.to_string_lossy().into_owned(), data);
            }
        }
    }
    Ok(fonts)
}

/// Returns the profile named by `--device`, else the template's reference
/// profile ([`Template::reference_profile`]).
pub fn profile_for(template: &Template, device: Option<&str>) -> Result<DeviceProfile, AppError> {
    match device {
        Some(id) => {
            device_profile(id).ok_or_else(|| AppError::usage(format!("Unknown device `{id}`")))
        }
        None => template_profile(template).map_err(AppError::usage),
    }
}

/// Returns the template's reference profile, or the headline of the error
/// for a resolution no profile has.
pub fn template_profile(template: &Template) -> Result<DeviceProfile, String> {
    template.reference_profile().ok_or_else(|| {
        let expected: Vec<String> = resolutions().iter().map(u32::to_string).collect();
        format!(
            "Unsupported resolution {} dpi, expected {}",
            template.media.resolution(),
            expected.join(" or ")
        )
    })
}

/// Printer a template is checked and previewed against without contacting
/// one: the tape profile of tape and label media, or a page printer at the
/// resolution of the page or label sheet itself.
#[derive(Debug, Clone, PartialEq)]
pub enum DesignTarget {
    Tape(Box<DeviceProfile>),
    Page { dpi: u32 },
}

impl DesignTarget {
    /// Returns the render target.
    pub fn render_target(&self) -> RenderTarget<'_> {
        match self {
            Self::Tape(p) => RenderTarget::Tape(p),
            Self::Page { dpi } => RenderTarget::Page { dpi: *dpi },
        }
    }

    /// Returns the model validation issues of `template` against the
    /// target and, on tape, the `loaded` cassette.
    pub fn validate(&self, template: &Template, loaded: Option<&Cassette>) -> Vec<Issue> {
        match self {
            Self::Tape(p) => validate(template, p, loaded)
                .into_iter()
                .map(Issue::from_validation)
                .collect(),
            Self::Page { .. } => validate_page(template),
        }
    }
}

/// Returns the design target of `template`: pages and label sheets are
/// designed at their resolution (`device` refuses them), other media
/// against [`profile_for`].
pub fn design_target(template: &Template, device: Option<&str>) -> Result<DesignTarget, AppError> {
    match (template.media.paper(), device) {
        (Some(_), Some(id)) => Err(AppError::usage(format!(
            "Unsupported device `{id}` for {} media",
            template.media.type_name()
        ))),
        (Some(paper), None) => Ok(DesignTarget::Page {
            dpi: paper.resolution,
        }),
        (None, _) => profile_for(template, device).map(|p| DesignTarget::Tape(Box::new(p))),
    }
}

/// Returns the design target of `template` without `--device`, or the
/// headline of the error (see [`template_profile`]).
pub fn template_target(template: &Template) -> Result<DesignTarget, String> {
    match template.media.paper() {
        Some(paper) => Ok(DesignTarget::Page {
            dpi: paper.resolution,
        }),
        None => template_profile(template).map(|p| DesignTarget::Tape(Box::new(p))),
    }
}

/// Long side, in pixels, of the preview of a page, of a whole label sheet, or
/// of one label of a label sheet, at the default scale.
pub const PAGE_PREVIEW_LONG_SIDE: f64 = 2000.0;

/// Tape preview pixels per printer dot at the default scale.
pub const TAPE_PREVIEW_SCALE: f32 = 4.0;

/// Returns the preview scale (pixels per dot) front ends use when the user
/// gives none: [`TAPE_PREVIEW_SCALE`] for tape and labels; for a page or
/// one label of a label sheet, the scale that renders its long side at
/// [`PAGE_PREVIEW_LONG_SIDE`] pixels at its resolution, at most 1 (A4 at
/// 300 dpi: about 0.57).
pub fn default_preview_scale(media: &Media) -> f32 {
    let long_side = match media {
        Media::Page(p) => p.paper.width.max(p.paper.height),
        Media::LabelSheet(s) => s.label_size(Axis::X).max(s.label_size(Axis::Y)),
        Media::Tape(_) | Media::Label(_) => return TAPE_PREVIEW_SCALE,
    };
    long_side_scale(long_side, media.resolution())
}

/// Returns the preview scale (pixels per dot) of a whole sheet of `paper`
/// when the user gives none, as [`default_preview_scale`] for a page.
pub fn default_sheet_preview_scale(paper: &PaperSpec) -> f32 {
    long_side_scale(paper.width.max(paper.height), paper.resolution)
}

/// Returns the scale that renders `long_side` mm at `dpi` as
/// [`PAGE_PREVIEW_LONG_SIDE`] pixels, at most 1.
fn long_side_scale(long_side: f64, dpi: u32) -> f32 {
    let long_dots = mm_to_dots(long_side, dpi);
    if long_dots > 0.0 {
        (PAGE_PREVIEW_LONG_SIDE / long_dots).min(1.0) as f32
    } else {
        1.0
    }
}

/// Returns a renderer; `no_system_fonts` skips installed fonts.
pub fn renderer(no_system_fonts: bool) -> Renderer {
    Renderer::new(RendererOptions {
        system_fonts: !no_system_fonts,
    })
}

/// Returns an empty template on laminated black-on-white Brother tape of
/// `size` mm at `resolution` (see [`crate::config::default_dpi`]). Fails
/// for a size no profile of the resolution takes.
pub fn new_template(
    name: impl Into<String>,
    size: f64,
    resolution: u32,
) -> Result<Template, AppError> {
    let cassette = Cassette::laminated(size, Color::White, Color::Black);
    let mut tape = TapeMedia::brother(cassette, resolution)?;
    // An empty label at the margins alone is below the device minimum.
    tape.length = LabelLength::Auto { min: 20.0 };
    Ok(Template::new(name, Media::Tape(tape)))
}

/// Returns image asset paths that the template references but `assets`
/// lacks, sorted and deduplicated. References with placeholders resolve only
/// at render time and are skipped; empty paths mean no image.
pub fn missing_assets(template: &Template, assets: &BTreeMap<String, Vec<u8>>) -> Vec<String> {
    let mut missing: Vec<String> = template
        .walk()
        .filter_map(|n| match n.element.kind() {
            ElementKind::Image(i) => Some(i.asset.as_str()),
            _ => None,
        })
        .filter(|a| !a.trim().is_empty() && !a.contains("{{") && !a.contains("{%"))
        .filter(|a| !assets.contains_key(a.strip_prefix("./").unwrap_or(a)))
        .map(str::to_owned)
        .collect();
    missing.sort();
    missing.dedup();
    missing
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use stripsmith_model::{Padding, PageMedia, PageSize};

    #[test]
    fn page_preview_scale_bounds_the_long_side() {
        let a4 = Media::page(PageSize::from_pwg("iso_a4_210x297mm").unwrap());
        let s = default_preview_scale(&a4);
        // 3508 dots at 300 dpi.
        assert!((s * 3508.0 - 2000.0).abs() < 1.0, "{s}");
        let small = Media::Page(PageMedia::new(50.0, 30.0, Padding::default(), 300));
        assert_eq!(default_preview_scale(&small), 1.0);
        let tape = new_template("t", 12.0, 180).unwrap().media;
        assert_eq!(default_preview_scale(&tape), TAPE_PREVIEW_SCALE);
        // Two labels of 148.5 mm on the long side: 1754 dots fit, the whole
        // sheet would not.
        let sheet: Media = serde_json::from_value(json!(
            {"type": "label_sheet", "width": 210, "height": 297, "columns": 2, "rows": 2}
        ))
        .unwrap();
        assert_eq!(default_preview_scale(&sheet), 1.0);
        assert_eq!(
            default_sheet_preview_scale(sheet.paper().unwrap()),
            default_preview_scale(&a4)
        );
    }

    #[test]
    fn label_sheet_is_designed_at_its_resolution() {
        let mut t = new_template("t", 12.0, 180).unwrap();
        t.media = serde_json::from_value(json!(
            {"type": "label_sheet", "width": 210, "height": 297, "columns": 3, "rows": 8}
        ))
        .unwrap();
        let target = design_target(&t, None).unwrap();
        assert_eq!(target, DesignTarget::Page { dpi: 300 });
        assert_eq!(template_target(&t).unwrap(), target);
        assert_eq!(
            design_target(&t, Some("brother-pt-p750w"))
                .unwrap_err()
                .to_string(),
            "[usage error]: Unsupported device `brother-pt-p750w` for label_sheet media"
        );
        assert!(target.validate(&t, None).is_empty());
    }

    #[test]
    fn page_media_needs_no_tape_profile() {
        let mut t = new_template("t", 12.0, 180).unwrap();
        t.media = Media::page(PageSize::from_pwg("iso_a4_210x297mm").unwrap());
        assert_eq!(
            design_target(&t, None).unwrap(),
            DesignTarget::Page { dpi: 300 }
        );
        assert_eq!(
            template_target(&t).unwrap(),
            DesignTarget::Page { dpi: 300 }
        );
        assert_eq!(
            design_target(&t, Some("brother-pt-p750w"))
                .unwrap_err()
                .to_string(),
            "[usage error]: Unsupported device `brother-pt-p750w` for page media"
        );
        assert!(
            DesignTarget::Page { dpi: 300 }
                .validate(&t, None)
                .is_empty()
        );
    }
}
