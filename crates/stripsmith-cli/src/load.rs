//! Loads templates with their resources and builds the renderer.

use std::path::Path;

use stripsmith_bundle::{Bundle, load_template_json};
use stripsmith_model::{DeviceProfile, Template, device_profile};
use stripsmith_render::{MemoryResources, Renderer, RendererOptions};

use crate::error::CliError;

pub struct Loaded {
    pub template: Template,
    pub resources: MemoryResources,
    pub missing_assets: Vec<String>,
}

/// Loads a `.json` template, a `.strip` ZIP or a bundle directory.
pub fn load_template(path: &Path, font_dirs: &[std::path::PathBuf]) -> Result<Loaded, CliError> {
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
) -> Result<std::collections::BTreeMap<String, Vec<u8>>, CliError> {
    let mut fonts = std::collections::BTreeMap::new();
    for dir in dirs {
        let entries = std::fs::read_dir(dir).map_err(|e| CliError::io(dir, e))?;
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
            let data = std::fs::read(&p).map_err(|e| CliError::io(&p, e))?;
            if let Some(name) = p.file_name() {
                fonts.insert(name.to_string_lossy().into_owned(), data);
            }
        }
    }
    Ok(fonts)
}

/// Returns the profile named by `--device`, else by the template.
pub fn profile_for(template: &Template, device: Option<&str>) -> Result<DeviceProfile, CliError> {
    let id = device.unwrap_or(&template.device);
    device_profile(id).ok_or_else(|| CliError::usage(format!("Unknown device `{id}`")))
}

pub fn renderer(no_system_fonts: bool) -> Renderer {
    Renderer::new(RendererOptions {
        system_fonts: !no_system_fonts,
    })
}
