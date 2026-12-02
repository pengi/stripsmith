//! Access to bundle assets and embedded fonts.

use std::collections::BTreeMap;

/// Files a template refers to: images under `assets/` and embedded fonts.
pub trait Resources {
    /// Returns the bytes of an asset by its bundle-relative path
    /// (e.g. `assets/logo.svg`).
    fn asset(&self, path: &str) -> Option<&[u8]>;

    /// Returns the embedded font files as (file name, bytes).
    fn fonts(&self) -> Vec<(&str, &[u8])>;
}

/// In-memory [`Resources`], keyed like the bundle: asset paths and font file
/// names.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct MemoryResources {
    pub assets: BTreeMap<String, Vec<u8>>,
    pub fonts: BTreeMap<String, Vec<u8>>,
}

impl Resources for MemoryResources {
    fn asset(&self, path: &str) -> Option<&[u8]> {
        let path = path.strip_prefix("./").unwrap_or(path);
        self.assets.get(path).map(Vec::as_slice)
    }

    fn fonts(&self) -> Vec<(&str, &[u8])> {
        self.fonts
            .iter()
            .map(|(name, data)| (name.as_str(), data.as_slice()))
            .collect()
    }
}
