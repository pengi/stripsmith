//! Loads templates with their resources and builds the renderer.

use std::path::Path;

use std::collections::BTreeMap;
use stripsmith_bundle::{Bundle, load_template_json};

use stripsmith_model::{
    Cassette, Color, DeviceProfile, ElementKind, LabelLength, Media, TapeMedia, Template,
    device_profile, resolutions,
};
use stripsmith_render::{MemoryResources, Renderer, RendererOptions};

use crate::error::AppError;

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
