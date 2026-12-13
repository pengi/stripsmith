use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Seek, Write};
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};
use stripsmith_model::{DEFAULT_DPI, ElementKind, Template, device_profile};

use crate::error::{BundleError, Result};
use crate::io::{self, Entries, Limits};

/// Content of the `mimetype` ZIP entry.
pub const MIMETYPE: &str = "application/vnd.stripsmith.template+zip";
/// Value of `manifest.json` field `format`.
pub const FORMAT_NAME: &str = "stripsmith-template";
/// Highest `format_version` this crate reads and the one it writes.
///
/// - 1: the template names a printer model (`device`, a profile id).
/// - 2: the template states its resolution (`dpi`) instead.
/// - 3: element tree (`children`), `frame` kind in place of `rect`,
///   `sizing`, element geometry `bounds`.
pub const FORMAT_VERSION: u32 = 3;

const MANIFEST: &str = "manifest.json";
const TEMPLATE: &str = "template.json";
const THUMBNAIL: &str = "thumbnail.png";

/// Content of `manifest.json`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct Manifest {
    pub format: String,
    pub format_version: u32,
    pub generator: String,
    /// Bundle path of the template file. Saving rewrites it to `template.json`.
    pub main: String,
}

impl Default for Manifest {
    fn default() -> Self {
        Self {
            format: FORMAT_NAME.to_owned(),
            format_version: FORMAT_VERSION,
            generator: format!("stripsmith {}", env!("CARGO_PKG_VERSION")),
            main: TEMPLATE.to_owned(),
        }
    }
}

/// A template with its binary resources.
///
/// Map keys are bundle-relative paths with `/` separators, for example
/// `assets/logo.svg` or `fonts/Inter.ttf`.
#[derive(Debug, Clone, PartialEq)]
pub struct Bundle {
    pub manifest: Manifest,
    pub template: Template,
    pub assets: BTreeMap<String, Vec<u8>>,
    pub fonts: BTreeMap<String, Vec<u8>>,
    /// `scripts/` and unknown entries; preserved, not interpreted.
    pub extra: BTreeMap<String, Vec<u8>>,
    pub thumbnail: Option<Vec<u8>>,
}

impl Bundle {
    /// Creates a bundle with default manifest and no resources.
    pub fn new(template: Template) -> Self {
        Self {
            manifest: Manifest::default(),
            template,
            assets: BTreeMap::new(),
            fonts: BTreeMap::new(),
            extra: BTreeMap::new(),
            thumbnail: None,
        }
    }

    /// Loads a bundle from a ZIP file or a directory, detected by file type.
    pub fn load(path: impl AsRef<Path>) -> Result<Self> {
        Self::load_with_limits(path, Limits::default())
    }

    /// Loads a bundle with explicit size limits.
    pub fn load_with_limits(path: impl AsRef<Path>, limits: Limits) -> Result<Self> {
        let path = path.as_ref();
        let meta = fs::metadata(path).map_err(|e| BundleError::io(path, e))?;
        let entries = if meta.is_dir() {
            io::read_dir(path, limits)?
        } else {
            let file = fs::File::open(path).map_err(|e| BundleError::io(path, e))?;
            io::read_zip(file, limits)?
        };
        Self::from_entries(entries)
    }

    /// Reads a bundle from a ZIP stream.
    pub fn from_zip_reader<R: Read + Seek>(reader: R) -> Result<Self> {
        Self::from_zip_reader_with_limits(reader, Limits::default())
    }

    /// Reads a bundle from a ZIP stream with explicit size limits.
    pub fn from_zip_reader_with_limits<R: Read + Seek>(reader: R, limits: Limits) -> Result<Self> {
        Self::from_entries(io::read_zip(reader, limits)?)
    }

    /// Writes the bundle as ZIP to `path`. Writes a temporary file in the same
    /// directory and renames it, so a failed save leaves the old file intact.
    pub fn save(&self, path: impl AsRef<Path>) -> Result<()> {
        let path = path.as_ref();
        let dir = match path.parent() {
            Some(p) if !p.as_os_str().is_empty() => p,
            _ => Path::new("."),
        };
        let mut tmp = tempfile::NamedTempFile::new_in(dir).map_err(|e| BundleError::io(dir, e))?;
        self.write_zip(&mut tmp)?;
        tmp.flush().map_err(|e| BundleError::io(path, e))?;
        tmp.as_file()
            .sync_all()
            .map_err(|e| BundleError::io(path, e))?;
        // Temp files are created 0600; keep the target's mode or use 0644.
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = fs::metadata(path).map_or(0o644, |m| m.permissions().mode() & 0o777);
            fs::set_permissions(tmp.path(), fs::Permissions::from_mode(mode))
                .map_err(|e| BundleError::io(path, e))?;
        }
        tmp.persist(path)
            .map_err(|e| BundleError::io(path, e.error))?;
        Ok(())
    }

    /// Writes the bundle as ZIP to a stream. Output is deterministic.
    pub fn write_zip<W: Write + Seek>(&self, writer: W) -> Result<()> {
        io::write_zip(writer, &self.to_entries()?)
    }

    /// Writes the bundle in directory form below `path`.
    pub fn save_dir(&self, path: impl AsRef<Path>) -> Result<()> {
        io::write_dir(path.as_ref(), &self.to_entries()?)
    }

    /// Stores an image asset. `path` is bundle-relative and starts with `assets/`.
    pub fn add_asset(&mut self, path: impl Into<String>, data: Vec<u8>) -> Result<()> {
        let path = path.into();
        io::validate_path(&path)?;
        if !path.starts_with("assets/") {
            return Err(BundleError::InvalidAssetPath(path));
        }
        self.assets.insert(path, data);
        Ok(())
    }

    /// Removes an asset and returns its data.
    pub fn remove_asset(&mut self, path: &str) -> Option<Vec<u8>> {
        self.assets.remove(path)
    }

    /// Stores a font file as `fonts/<file_name>`. Licence checks happen in the
    /// caller.
    pub fn add_font(&mut self, file_name: &str, data: Vec<u8>) -> Result<()> {
        let ext_ok = Path::new(file_name)
            .extension()
            .and_then(|e| e.to_str())
            .is_some_and(|e| {
                ["ttf", "otf", "ttc"]
                    .iter()
                    .any(|x| e.eq_ignore_ascii_case(x))
            });
        if file_name.contains('/') || !ext_ok {
            return Err(BundleError::InvalidFontName(file_name.to_owned()));
        }
        let key = format!("fonts/{file_name}");
        io::validate_path(&key)?;
        self.fonts.insert(key, data);
        Ok(())
    }

    /// Removes a font by bundle path (`fonts/<file_name>`) and returns its data.
    pub fn remove_font(&mut self, path: &str) -> Option<Vec<u8>> {
        self.fonts.remove(path)
    }

    /// Iterates embedded fonts as (bundle path, data).
    pub fn font_data(&self) -> impl Iterator<Item = (&str, &[u8])> {
        self.fonts.iter().map(|(k, v)| (k.as_str(), v.as_slice()))
    }

    /// Returns image asset paths that the template references but the bundle
    /// lacks, sorted and deduplicated. References containing placeholders are
    /// skipped because they resolve only at render time; empty paths mean no
    /// image.
    pub fn missing_assets(&self) -> Vec<String> {
        let mut missing: Vec<String> = self
            .referenced_assets()
            .into_iter()
            .filter(|(p, dynamic)| !dynamic && !p.trim().is_empty())
            .map(|(p, _)| p)
            .filter(|p| !self.assets.contains_key(p))
            .collect();
        missing.sort();
        missing.dedup();
        missing
    }

    /// Returns asset paths that no image element references. Returns nothing
    /// when any reference contains a placeholder, because it may select any
    /// asset at render time.
    pub fn unused_assets(&self) -> Vec<String> {
        let refs = self.referenced_assets();
        if refs.iter().any(|(_, dynamic)| *dynamic) {
            return Vec::new();
        }
        self.assets
            .keys()
            .filter(|k| !refs.iter().any(|(p, _)| p == *k))
            .cloned()
            .collect()
    }

    /// Returns image asset references with a flag for placeholder syntax.
    fn referenced_assets(&self) -> Vec<(String, bool)> {
        self.template
            .walk()
            .filter_map(|n| match &n.element.kind {
                ElementKind::Image(i) => Some((
                    i.asset.clone(),
                    i.asset.contains("{{") || i.asset.contains("{%"),
                )),
                _ => None,
            })
            .collect()
    }

    fn from_entries(mut entries: Entries) -> Result<Self> {
        if let Some(m) = entries.remove("mimetype")
            && m != MIMETYPE.as_bytes()
        {
            return Err(BundleError::InvalidMimetype { expected: MIMETYPE });
        }
        let raw = entries
            .remove(MANIFEST)
            .ok_or_else(|| BundleError::MissingEntry(MANIFEST.to_owned()))?;
        let manifest_value: Value =
            serde_json::from_slice(&raw).map_err(|e| BundleError::json(MANIFEST, e))?;
        // Version and format are checked before the full parse: a newer
        // manifest may not fit the current struct.
        let version = manifest_value
            .get("format_version")
            .and_then(Value::as_u64)
            .ok_or_else(|| {
                BundleError::MissingEntry(format!("{MANIFEST} field `format_version`"))
            })?;
        if version == 0 {
            return Err(BundleError::InvalidVersion(version));
        }
        if version > u64::from(FORMAT_VERSION) {
            return Err(BundleError::UnsupportedVersion {
                found: version,
                supported: FORMAT_VERSION,
            });
        }
        let manifest: Manifest =
            serde_json::from_value(manifest_value).map_err(|e| BundleError::json(MANIFEST, e))?;
        if manifest.format != FORMAT_NAME {
            return Err(BundleError::UnknownFormat(manifest.format));
        }
        io::validate_path(&manifest.main)?;
        let raw = entries
            .remove(&manifest.main)
            .ok_or_else(|| BundleError::MissingEntry(manifest.main.clone()))?;
        let value: Value =
            serde_json::from_slice(&raw).map_err(|e| BundleError::json(&manifest.main, e))?;
        let value = migrate(value, manifest.format_version)?;
        let template: Template =
            serde_json::from_value(value).map_err(|e| BundleError::json(&manifest.main, e))?;

        let mut bundle = Self::new(template);
        bundle.manifest = manifest;
        for (name, data) in entries {
            if name == THUMBNAIL {
                bundle.thumbnail = Some(data);
            } else if name.starts_with("assets/") {
                bundle.assets.insert(name, data);
            } else if name.starts_with("fonts/") {
                bundle.fonts.insert(name, data);
            } else {
                bundle.extra.insert(name, data);
            }
        }
        Ok(bundle)
    }

    fn to_entries(&self) -> Result<Entries> {
        let mut manifest = self.manifest.clone();
        manifest.format = FORMAT_NAME.to_owned();
        manifest.format_version = FORMAT_VERSION;
        manifest.main = TEMPLATE.to_owned();
        let mut entries = Entries::new();
        entries.insert(MANIFEST.to_owned(), to_pretty(MANIFEST, &manifest)?);
        entries.insert(TEMPLATE.to_owned(), to_pretty(TEMPLATE, &self.template)?);
        let groups = [&self.assets, &self.fonts, &self.extra];
        for (name, data) in groups.into_iter().flatten() {
            io::validate_path(name)?;
            if name == "mimetype" || entries.insert(name.clone(), data.clone()).is_some() {
                return Err(BundleError::DuplicateEntry(name.clone()));
            }
        }
        if let Some(t) = &self.thumbnail
            && entries.insert(THUMBNAIL.to_owned(), t.clone()).is_some()
        {
            return Err(BundleError::DuplicateEntry(THUMBNAIL.to_owned()));
        }
        Ok(entries)
    }
}

fn to_pretty(entry: &str, value: &impl Serialize) -> Result<Vec<u8>> {
    let mut out = serde_json::to_vec_pretty(value).map_err(|e| BundleError::json(entry, e))?;
    out.push(b'\n');
    Ok(out)
}

/// Upgrades a template JSON value from format version `from` to the current
/// version, one version step at a time.
pub fn migrate(mut value: Value, from: u32) -> Result<Value> {
    match from {
        0 => return Err(BundleError::InvalidVersion(0)),
        n if n > FORMAT_VERSION => {
            return Err(BundleError::UnsupportedVersion {
                found: u64::from(n),
                supported: FORMAT_VERSION,
            });
        }
        _ => {}
    }
    if from < 2 {
        device_to_dpi(&mut value);
    }
    // Version 2 → 3: a flat element list is a valid tree. The element
    // renames below apply to every version, because files saved during the
    // development of version 3 already carry version 3 with the old names.
    for_each_element(&mut value, &mut |e| {
        frame_to_bounds(e);
        rect_and_group_to_frame(e);
    });
    Ok(value)
}

/// Calls `f` on every element object of a template value, in `elements`
/// and, recursively, in each element's `children`.
fn for_each_element(template: &mut Value, f: &mut impl FnMut(&mut Map<String, Value>)) {
    fn walk(list: Option<&mut Value>, f: &mut impl FnMut(&mut Map<String, Value>)) {
        let Some(Value::Array(items)) = list else {
            return;
        };
        for item in items {
            if let Value::Object(e) = item {
                f(e);
                walk(e.get_mut("children"), f);
            }
        }
    }
    walk(template.get_mut("elements"), f);
}

/// Renames the element geometry key `frame` to `bounds`, unless `bounds`
/// is already present.
fn frame_to_bounds(e: &mut Map<String, Value>) {
    if !e.contains_key("bounds")
        && let Some(bounds) = e.remove("frame")
    {
        e.insert("bounds".to_owned(), bounds);
    }
}

/// Version 1 → 2: replaces the printer model `device` with the normal-mode
/// resolution of that model. An absent or unknown model gets
/// [`DEFAULT_DPI`], the resolution of every model version 1 supported.
fn device_to_dpi(value: &mut Value) {
    let Value::Object(obj) = value else {
        return;
    };
    let dpi = obj
        .remove("device")
        .as_ref()
        .and_then(Value::as_str)
        .and_then(device_profile)
        .map_or(DEFAULT_DPI, |p| p.dpi());
    obj.entry("dpi").or_insert_with(|| Value::from(dpi));
}

/// Merges the kinds `rect` and `group` into `frame`, keeping ids. A rect
/// keeps its look: its default outline of 0.3 mm becomes explicit, since a
/// frame's default is none, and its rotation, which never changed how a
/// rect drew and which a frame does not allow, becomes `r0`.
fn rect_and_group_to_frame(e: &mut Map<String, Value>) {
    let Some(Value::Object(kind)) = e.get_mut("kind") else {
        return;
    };
    let rect = match kind.get("type").and_then(Value::as_str) {
        Some("group") => false,
        Some("rect") => true,
        _ => return,
    };
    kind.insert("type".to_owned(), Value::from("frame"));
    if !rect {
        return;
    }
    kind.entry("stroke_mm").or_insert_with(|| Value::from(0.3));
    if let Some(Value::Object(bounds)) = e.get_mut("bounds")
        && bounds.get("rotation").is_some_and(|r| r != "r0")
    {
        bounds.insert("rotation".to_owned(), Value::from("r0"));
    }
}

/// Loads a bare `.json` template file without a bundle around it. A bare
/// file carries no format version: a `device` field marks version 1.
pub fn load_template_json(path: impl AsRef<Path>) -> Result<Template> {
    let path = path.as_ref();
    let raw = fs::read(path).map_err(|e| BundleError::io(path, e))?;
    let name = path.display().to_string();
    let value: Value = serde_json::from_slice(&raw).map_err(|e| BundleError::json(&name, e))?;
    let version = if value.get("device").is_some() {
        1
    } else {
        FORMAT_VERSION
    };
    let value = migrate(value, version)?;
    serde_json::from_value(value).map_err(|e| BundleError::json(&name, e))
}
