use std::collections::BTreeMap;
use std::fs;
use std::io::{Read, Seek, Write};
use std::path::Path;

use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, DateTime, ZipArchive, ZipWriter};

use crate::bundle::MIMETYPE;
use crate::error::{BundleError, Result};

/// Size limits applied while reading a bundle.
///
/// Sizes are checked against the sizes a ZIP entry declares and against the
/// bytes actually decompressed, so a forged header cannot bypass them.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    pub max_entries: usize,
    pub max_entry_bytes: u64,
    pub max_total_bytes: u64,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_entries: 4096,
            max_entry_bytes: 128 * 1024 * 1024,
            max_total_bytes: 256 * 1024 * 1024,
        }
    }
}

/// Flat map from bundle-relative path to file content.
pub(crate) type Entries = BTreeMap<String, Vec<u8>>;

/// Accumulates entries and enforces [`Limits`].
struct Collector {
    limits: Limits,
    entries: Entries,
    total: u64,
}

impl Collector {
    fn new(limits: Limits) -> Self {
        Self {
            limits,
            entries: Entries::new(),
            total: 0,
        }
    }

    /// Reads at most the remaining budget plus one byte, so an oversized
    /// stream is detected without buffering it.
    fn add(&mut self, name: String, declared: Option<u64>, reader: &mut impl Read) -> Result<()> {
        if self.entries.len() >= self.limits.max_entries {
            return Err(BundleError::LimitExceeded {
                what: "entry count",
                limit: self.limits.max_entries as u64,
            });
        }
        let remaining = self.limits.max_total_bytes.saturating_sub(self.total);
        let entry_err = || BundleError::LimitExceeded {
            what: "entry size",
            limit: self.limits.max_entry_bytes,
        };
        let total_err = || BundleError::LimitExceeded {
            what: "total size",
            limit: self.limits.max_total_bytes,
        };
        if let Some(d) = declared {
            if d > self.limits.max_entry_bytes {
                return Err(entry_err());
            }
            if d > remaining {
                return Err(total_err());
            }
        }
        let cap = self.limits.max_entry_bytes.min(remaining);
        let mut data = Vec::new();
        reader
            .take(cap + 1)
            .read_to_end(&mut data)
            .map_err(|e| BundleError::io(&name, e))?;
        let len = data.len() as u64;
        if len > self.limits.max_entry_bytes {
            return Err(entry_err());
        }
        if len > remaining {
            return Err(total_err());
        }
        self.total += len;
        if self.entries.insert(name.clone(), data).is_some() {
            return Err(BundleError::DuplicateEntry(name));
        }
        Ok(())
    }
}

/// Validates a bundle-relative path: relative, `/`-separated, no empty, `.`
/// or `..` components, no backslash, NUL or `:` (drive letters, streams).
pub(crate) fn validate_path(path: &str) -> Result<()> {
    let bad = path.is_empty()
        || path.starts_with('/')
        || path.ends_with('/')
        || path.contains(['\\', '\0', ':'])
        || path.split('/').any(|c| matches!(c, "" | "." | ".."));
    if bad {
        return Err(BundleError::InvalidPath(path.to_owned()));
    }
    Ok(())
}

pub(crate) fn read_zip<R: Read + Seek>(reader: R, limits: Limits) -> Result<Entries> {
    let mut archive = ZipArchive::new(reader)?;
    if archive.len() > limits.max_entries {
        return Err(BundleError::LimitExceeded {
            what: "entry count",
            limit: limits.max_entries as u64,
        });
    }
    let mut collector = Collector::new(limits);
    for i in 0..archive.len() {
        let mut file = archive.by_index(i)?;
        let name = file.name()?.into_owned();
        if file.is_dir() {
            // Directory entries carry no data; their names still get checked.
            validate_path(name.trim_end_matches('/'))?;
            continue;
        }
        validate_path(&name)?;
        if file.is_symlink() {
            return Err(BundleError::Symlink(name));
        }
        let declared = file.size();
        collector.add(name, Some(declared), &mut file)?;
    }
    Ok(collector.entries)
}

pub(crate) fn read_dir(root: &Path, limits: Limits) -> Result<Entries> {
    let mut collector = Collector::new(limits);
    walk(root, "", &mut collector)?;
    Ok(collector.entries)
}

fn walk(dir: &Path, prefix: &str, collector: &mut Collector) -> Result<()> {
    let mut children = Vec::new();
    for entry in fs::read_dir(dir).map_err(|e| BundleError::io(dir, e))? {
        children.push(entry.map_err(|e| BundleError::io(dir, e))?);
    }
    // Sorted so error reporting does not depend on directory order.
    children.sort_by_key(|e| e.file_name());
    for child in children {
        let name = child
            .file_name()
            .into_string()
            .map_err(|n| BundleError::InvalidPath(n.to_string_lossy().into_owned()))?;
        // Placeholder that keeps otherwise empty directories in version control.
        if name == ".gitkeep" {
            continue;
        }
        let rel = format!("{prefix}{name}");
        validate_path(&rel)?;
        let path = child.path();
        let meta = fs::symlink_metadata(&path).map_err(|e| BundleError::io(&path, e))?;
        let ty = meta.file_type();
        if ty.is_symlink() {
            return Err(BundleError::Symlink(rel));
        } else if ty.is_dir() {
            walk(&path, &format!("{rel}/"), collector)?;
        } else if ty.is_file() {
            let mut file = fs::File::open(&path).map_err(|e| BundleError::io(&path, e))?;
            collector.add(rel, Some(meta.len()), &mut file)?;
        } else {
            return Err(BundleError::NotRegularFile(rel));
        }
    }
    Ok(())
}

/// Writes entries with fixed timestamps and permissions in sorted order, so
/// equal bundles produce equal bytes. `mimetype` goes first and is stored so
/// tools can identify the file by magic bytes at a fixed offset.
pub(crate) fn write_zip<W: Write + Seek>(writer: W, entries: &Entries) -> Result<()> {
    // `DateTime::default()` is 1980-01-01 00:00:00, the ZIP epoch.
    let epoch = DateTime::default();
    let base = SimpleFileOptions::default()
        .last_modified_time(epoch)
        .unix_permissions(0o644);
    let mut zip = ZipWriter::new(writer);
    zip.start_file(
        "mimetype",
        base.compression_method(CompressionMethod::Stored),
    )?;
    zip.write_all(MIMETYPE.as_bytes())
        .map_err(|e| BundleError::io("mimetype", e))?;
    let deflated = base.compression_method(CompressionMethod::Deflated);
    for (name, data) in entries {
        zip.start_file(name, deflated)?;
        zip.write_all(data).map_err(|e| BundleError::io(name, e))?;
    }
    zip.finish()?;
    Ok(())
}

/// Writes entries below `root`, creating directories as needed. Files under
/// `assets/`, `fonts/`, `scripts/` and `thumbnail.png` that the bundle no
/// longer contains are removed so a reload does not resurrect them.
pub(crate) fn write_dir(root: &Path, entries: &Entries) -> Result<()> {
    fs::create_dir_all(root).map_err(|e| BundleError::io(root, e))?;
    for (name, data) in entries {
        validate_path(name)?;
        let path = root.join(name);
        if let Some(parent) = path.parent() {
            fs::create_dir_all(parent).map_err(|e| BundleError::io(parent, e))?;
        }
        if let Ok(meta) = fs::symlink_metadata(&path)
            && meta.file_type().is_symlink()
        {
            return Err(BundleError::Symlink(name.clone()));
        }
        fs::write(&path, data).map_err(|e| BundleError::io(&path, e))?;
    }
    for top in ["assets", "fonts", "scripts"] {
        prune(&root.join(top), top, entries)?;
    }
    if !entries.contains_key("thumbnail.png") {
        let path = root.join("thumbnail.png");
        if fs::symlink_metadata(&path).is_ok_and(|m| m.file_type().is_file()) {
            fs::remove_file(&path).map_err(|e| BundleError::io(&path, e))?;
        }
    }
    Ok(())
}

fn prune(dir: &Path, rel: &str, entries: &Entries) -> Result<()> {
    let Ok(read) = fs::read_dir(dir) else {
        return Ok(());
    };
    for child in read {
        let child = child.map_err(|e| BundleError::io(dir, e))?;
        if child.file_name() == ".gitkeep" {
            continue;
        }
        let path = child.path();
        let child_rel = format!("{rel}/{}", child.file_name().to_string_lossy());
        let ty = child.file_type().map_err(|e| BundleError::io(&path, e))?;
        if ty.is_dir() {
            prune(&path, &child_rel, entries)?;
        } else if ty.is_file() && !entries.contains_key(&child_rel) {
            fs::remove_file(&path).map_err(|e| BundleError::io(&path, e))?;
        }
    }
    Ok(())
}
