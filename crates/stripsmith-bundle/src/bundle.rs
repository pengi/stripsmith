use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Seek, Write};
use std::path::Path;

use serde::{Deserialize, Serialize};
use serde_json::Value;
use stripsmith_model::{ElementKind, Template};

use crate::error::{BundleError, Result};
use crate::io::{self, Entries, Limits};

/// Content of the `mimetype` ZIP entry.
pub const MIMETYPE: &str = "application/vnd.stripsmith.template+zip";
/// Value of `manifest.json` field `format`.
pub const FORMAT_NAME: &str = "stripsmith-template";
/// The `format_version` this crate reads and writes: element tree, `frame`
/// kind, size rules and auto layout, names without units. Earlier versions
/// are not read.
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
            .filter_map(|n| match n.element.kind() {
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
        if version != u64::from(FORMAT_VERSION) {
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
        let template = parse_template(&manifest.main, &raw)?;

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

/// Loads a bare `.json` template file without a bundle around it. A bare
/// file carries no format version; it parses as the current one.
pub fn load_template_json(path: impl AsRef<Path>) -> Result<Template> {
    let path = path.as_ref();
    let raw = fs::read(path).map_err(|e| BundleError::io(path, e))?;
    parse_template(&path.display().to_string(), &raw)
}

/// Parses the template JSON of file or bundle entry `name`. Fields of older
/// files carry a `label`, which is ignored; every other unknown key is an
/// error.
fn parse_template(name: &str, raw: &[u8]) -> Result<Template> {
    // Parses the bytes first: errors of a parsed `Value` have no position.
    let error = match serde_json::from_slice(raw) {
        Ok(template) => return Ok(template),
        Err(e) => BundleError::json(name, e),
    };
    let Ok(mut value) = serde_json::from_slice::<Value>(raw) else {
        return Err(error);
    };
    if !remove_field_labels(&mut value) {
        return Err(error);
    }
    serde_json::from_value(value).map_err(|e| BundleError::json(name, e))
}

/// Removes `label` from every field of a template; returns whether any
/// field had one.
fn remove_field_labels(template: &mut Value) -> bool {
    let fields = template.get_mut("fields").and_then(Value::as_array_mut);
    let mut removed = false;
    for field in fields.into_iter().flatten() {
        removed |= field
            .as_object_mut()
            .is_some_and(|f| f.remove("label").is_some());
    }
    removed
}
