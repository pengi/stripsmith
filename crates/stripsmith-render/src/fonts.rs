//! Font database: system and embedded faces, family resolution, catalogue.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::hash::{DefaultHasher, Hash, Hasher};
use std::sync::Arc;

use cosmic_text::fontdb::{self, Family, ID, Query, Source, Stretch, Style, Weight};
use cosmic_text::{FontSystem, SwashCache};
use stripsmith_model::FontRef;

use crate::issue::RenderIssueCode;
use crate::resources::Resources;

/// Families tried, in order, for the generic names. Covers common Linux,
/// macOS and Windows installs; the first one present wins.
const SANS_SERIF: &[&str] = &[
    "DejaVu Sans",
    "Noto Sans",
    "Liberation Sans",
    "Helvetica",
    "Arial",
    "Open Sans",
    "Roboto",
];
const SERIF: &[&str] = &[
    "DejaVu Serif",
    "Noto Serif",
    "Liberation Serif",
    "Times New Roman",
    "Times",
];
const MONOSPACE: &[&str] = &[
    "DejaVu Sans Mono",
    "Noto Sans Mono",
    "Liberation Mono",
    "Menlo",
    "Courier New",
    "Courier",
];

/// Embedding permission from the OS/2 `fsType` field of a face.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Embedding {
    /// No restriction (also faces without an OS/2 table).
    Installable,
    /// Embeddable; documents may be edited.
    Editable,
    /// Embeddable for preview and print only.
    PreviewPrint,
    /// Must not be embedded.
    Restricted,
}

impl Embedding {
    /// Returns whether the face may be copied into a bundle.
    pub fn allows_embedding(self) -> bool {
        self != Embedding::Restricted
    }
}

/// Origin of a face in the catalogue.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum FontSource {
    /// Installed font file at `path`.
    System { path: String },
    /// Font embedded in the bundle, by its file name under `fonts/`.
    Embedded { file_name: String },
}

/// One face of a family in the catalogue.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FaceInfo {
    /// CSS weight, 100 to 900.
    pub weight: u16,
    pub italic: bool,
    pub post_script_name: String,
    pub source: FontSource,
    pub embedding: Embedding,
}

/// Font family with its faces, for font selectors.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FontFamilyInfo {
    pub family: String,
    /// Faces sorted by weight, upright before italic.
    pub faces: Vec<FaceInfo>,
}

/// Whole font file of a face, for embedding into a bundle.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FontFile {
    pub file_name: String,
    pub data: Vec<u8>,
    pub embedding: Embedding,
}

/// Face chosen for a [`FontRef`], with what differed from the request.
#[derive(Debug, Clone)]
pub(crate) struct ResolvedFont {
    /// Exact family name as stored in the database.
    pub family: String,
    pub face: ID,
    pub notes: Vec<(RenderIssueCode, String)>,
}

struct EmbeddedFont {
    ids: Vec<ID>,
    /// System faces with the same family, weight and style, removed from
    /// the database while this font is loaded so the embedded face wins.
    hidden: Vec<fontdb::FaceInfo>,
}

/// Font system plus embedded-font bookkeeping.
pub(crate) struct FontStore {
    pub system: FontSystem,
    pub swash: SwashCache,
    embedded: HashMap<u64, EmbeddedFont>,
    embedded_ids: HashMap<ID, String>,
    metrics: HashMap<ID, (f32, f32)>,
    embedding: HashMap<ID, Embedding>,
}

fn content_key(data: &[u8]) -> u64 {
    let mut h = DefaultHasher::new();
    data.hash(&mut h);
    h.finish()
}

fn locale() -> String {
    // LANG looks like `de_DE.UTF-8`; cosmic-text expects `de-DE`.
    std::env::var("LANG")
        .ok()
        .and_then(|l| l.split('.').next().map(|s| s.replace('_', "-")))
        .filter(|l| !l.is_empty() && l != "C" && l != "POSIX")
        .unwrap_or_else(|| "en-US".to_owned())
}

fn style_of(italic: bool) -> Style {
    if italic { Style::Italic } else { Style::Normal }
}

fn generic_list(name: &str) -> Option<&'static [&'static str]> {
    match name.trim().to_ascii_lowercase().as_str() {
        "sans-serif" | "sans" => Some(SANS_SERIF),
        "serif" => Some(SERIF),
        "monospace" | "mono" => Some(MONOSPACE),
        _ => None,
    }
}

fn primary_family(face: &fontdb::FaceInfo) -> &str {
    face.families.first().map(|f| f.0.as_str()).unwrap_or("")
}

fn has_family(face: &fontdb::FaceInfo, lower: &str) -> bool {
    face.families.iter().any(|f| f.0.to_lowercase() == lower)
}

impl FontStore {
    pub fn new(system_fonts: bool) -> Self {
        let mut db = fontdb::Database::new();
        let locale = if system_fonts {
            db.load_system_fonts();
            locale()
        } else {
            // Fixed locale keeps fallback order identical on every machine.
            "en-US".to_owned()
        };
        Self {
            system: FontSystem::new_with_locale_and_db(locale, db),
            swash: SwashCache::new(),
            embedded: HashMap::new(),
            embedded_ids: HashMap::new(),
            metrics: HashMap::new(),
            embedding: HashMap::new(),
        }
    }

    /// Makes the embedded fonts of `resources` the active ones. Fonts seen
    /// before (same bytes) stay loaded; fonts of other bundles are unloaded.
    pub fn sync(&mut self, resources: &dyn Resources) {
        let wanted: Vec<(u64, &str, &[u8])> = resources
            .fonts()
            .into_iter()
            .map(|(name, data)| (content_key(data), name, data))
            .collect();
        let keys: HashSet<u64> = wanted.iter().map(|w| w.0).collect();
        let stale: Vec<u64> = self
            .embedded
            .keys()
            .filter(|k| !keys.contains(k))
            .copied()
            .collect();
        for key in stale {
            if let Some(font) = self.embedded.remove(&key) {
                self.unload(font);
            }
        }
        for (key, name, data) in wanted {
            if self.embedded.contains_key(&key) {
                continue;
            }
            let font = self.load(name, data);
            self.embedded.insert(key, font);
        }
    }

    fn unload(&mut self, font: EmbeddedFont) {
        let db = self.system.db_mut();
        for id in &font.ids {
            db.remove_face(*id);
        }
        for info in font.hidden {
            db.push_face_info(info);
        }
        for id in &font.ids {
            self.embedded_ids.remove(id);
            self.metrics.remove(id);
            self.embedding.remove(id);
        }
    }

    fn load(&mut self, name: &str, data: &[u8]) -> EmbeddedFont {
        let db = self.system.db_mut();
        let ids: Vec<ID> = db
            .load_font_source(Source::Binary(Arc::new(data.to_vec())))
            .into_iter()
            .collect();
        let mut hidden = Vec::new();
        for id in &ids {
            let Some(face) = db.face(*id).cloned() else {
                continue;
            };
            let family = primary_family(&face).to_lowercase();
            let clashes: Vec<fontdb::FaceInfo> = db
                .faces()
                .filter(|f| {
                    !ids.contains(&f.id)
                        && !self.embedded_ids.contains_key(&f.id)
                        && has_family(f, &family)
                        && f.weight == face.weight
                        && f.style == face.style
                        && f.stretch == face.stretch
                })
                .cloned()
                .collect();
            for clash in clashes {
                db.remove_face(clash.id);
                hidden.push(clash);
            }
        }
        for id in &ids {
            self.embedded_ids.insert(*id, name.to_owned());
        }
        EmbeddedFont { ids, hidden }
    }

    /// Returns the exact database name of a family, matched ignoring case.
    /// Embedded faces are searched first.
    fn find_family(&self, name: &str) -> Option<String> {
        let lower = name.trim().to_lowercase();
        let db = self.system.db();
        let mut system = None;
        for face in db.faces() {
            if let Some(f) = face.families.iter().find(|f| f.0.to_lowercase() == lower) {
                if self.embedded_ids.contains_key(&face.id) {
                    return Some(f.0.clone());
                }
                system.get_or_insert_with(|| f.0.clone());
            }
        }
        system
    }

    /// Returns the family a generic name stands for.
    fn generic_family(&self, list: &[&str]) -> Option<String> {
        if let Some(found) = list.iter().find_map(|name| self.find_family(name)) {
            return Some(found);
        }
        // No listed family installed: take an embedded family, else the
        // alphabetically first one, so the choice does not depend on the
        // order fonts were scanned in.
        let db = self.system.db();
        let embedded = db
            .faces()
            .filter(|f| self.embedded_ids.contains_key(&f.id))
            .map(|f| primary_family(f).to_owned())
            .min();
        embedded.or_else(|| db.faces().map(|f| primary_family(f).to_owned()).min())
    }

    /// Chooses the face for `font`: embedded faces first, then system faces;
    /// unknown families fall back to the generic sans-serif family.
    /// `element` names the element in the notes.
    pub fn resolve(&self, font: &FontRef, element: &str) -> Option<ResolvedFont> {
        let mut notes = Vec::new();
        let family = match generic_list(&font.family) {
            Some(list) => self.generic_family(list),
            None => match self.find_family(&font.family) {
                Some(f) => Some(f),
                None => {
                    let fallback = self.generic_family(SANS_SERIF);
                    if let Some(fb) = &fallback {
                        notes.push((
                            RenderIssueCode::UnknownFontFamily,
                            format!(
                                "Unknown font family `{}` in `{element}`, using `{fb}`",
                                font.family
                            ),
                        ));
                    }
                    fallback
                }
            },
        }?;
        let query = Query {
            families: &[Family::Name(&family)],
            weight: Weight(font.weight),
            stretch: Stretch::Normal,
            style: style_of(font.italic),
        };
        let db = self.system.db();
        let face_id = db.query(&query)?;
        let face = db.face(face_id)?;
        let italic = face.style != Style::Normal;
        if face.weight.0.abs_diff(font.weight) >= 100 || italic != font.italic {
            let style = |i: bool| if i { "italic" } else { "upright" };
            notes.push((
                RenderIssueCode::FontFaceSubstituted,
                format!(
                    "Missing face `{family}` weight {} {} in `{element}`, using weight {} {}",
                    font.weight,
                    style(font.italic),
                    face.weight.0,
                    style(italic)
                ),
            ));
        }
        Some(ResolvedFont {
            family,
            face: face_id,
            notes,
        })
    }

    /// Returns ascent and descent of a face in em, both positive.
    pub fn em_metrics(&mut self, id: ID) -> (f32, f32) {
        if let Some(m) = self.metrics.get(&id) {
            return *m;
        }
        let m = self
            .system
            .db()
            .with_face_data(id, |data, index| {
                let face = ttf_parser::Face::parse(data, index).ok()?;
                let upem = f32::from(face.units_per_em());
                Some((
                    f32::from(face.ascender()) / upem,
                    -f32::from(face.descender()) / upem,
                ))
            })
            .flatten()
            // Typical Latin proportions when the font has no usable tables.
            .unwrap_or((0.8, 0.2));
        self.metrics.insert(id, m);
        m
    }

    fn embedding_of(&mut self, id: ID) -> Embedding {
        if let Some(e) = self.embedding.get(&id) {
            return *e;
        }
        let e = self
            .system
            .db()
            .with_face_data(id, |data, index| {
                ttf_parser::Face::parse(data, index)
                    .ok()
                    .and_then(|f| f.permissions())
            })
            .flatten()
            .map_or(Embedding::Installable, |p| match p {
                ttf_parser::Permissions::Installable => Embedding::Installable,
                ttf_parser::Permissions::Restricted => Embedding::Restricted,
                ttf_parser::Permissions::PreviewAndPrint => Embedding::PreviewPrint,
                ttf_parser::Permissions::Editable => Embedding::Editable,
            });
        self.embedding.insert(id, e);
        e
    }

    fn source_of(&self, face: &fontdb::FaceInfo) -> FontSource {
        if let Some(name) = self.embedded_ids.get(&face.id) {
            return FontSource::Embedded {
                file_name: name.clone(),
            };
        }
        let path = match &face.source {
            Source::File(p) | Source::SharedFile(p, _) => p.display().to_string(),
            Source::Binary(_) => String::new(),
        };
        FontSource::System { path }
    }

    /// Lists all families with their faces, sorted by name ignoring case.
    pub fn families(&mut self) -> Vec<FontFamilyInfo> {
        let faces: Vec<(ID, String, u16, bool, String, FontSource)> = self
            .system
            .db()
            .faces()
            .map(|f| {
                (
                    f.id,
                    primary_family(f).to_owned(),
                    f.weight.0,
                    f.style != Style::Normal,
                    f.post_script_name.clone(),
                    self.source_of(f),
                )
            })
            .collect();
        let mut out: BTreeMap<String, FontFamilyInfo> = BTreeMap::new();
        for (id, family, weight, italic, post_script_name, source) in faces {
            let embedding = self.embedding_of(id);
            out.entry(family.to_lowercase())
                .or_insert_with(|| FontFamilyInfo {
                    family: family.clone(),
                    faces: Vec::new(),
                })
                .faces
                .push(FaceInfo {
                    weight,
                    italic,
                    post_script_name,
                    source,
                    embedding,
                });
        }
        let mut out: Vec<FontFamilyInfo> = out.into_values().collect();
        for fam in &mut out {
            fam.faces.sort_by(|a, b| {
                (a.weight, a.italic, &a.post_script_name).cmp(&(
                    b.weight,
                    b.italic,
                    &b.post_script_name,
                ))
            });
        }
        out
    }

    /// Returns the whole file of the face `font` resolves to. Generic and
    /// unknown families give `None`: embedding them would not pin the face.
    pub fn font_file(&mut self, font: &FontRef) -> Option<FontFile> {
        if generic_list(&font.family).is_some() {
            return None;
        }
        let resolved = self.resolve(font, "")?;
        if resolved
            .notes
            .iter()
            .any(|(code, _)| *code == RenderIssueCode::UnknownFontFamily)
        {
            return None;
        }
        let embedding = self.embedding_of(resolved.face);
        let face = self.system.db().face(resolved.face)?;
        let (file_name, data) = match &face.source {
            Source::File(path) => (
                path.file_name()?.to_string_lossy().into_owned(),
                std::fs::read(path).ok()?,
            ),
            Source::SharedFile(path, data) => (
                path.file_name()?.to_string_lossy().into_owned(),
                (**data).as_ref().to_vec(),
            ),
            Source::Binary(data) => {
                let name = self
                    .embedded_ids
                    .get(&face.id)
                    .cloned()
                    .unwrap_or_else(|| format!("{}.ttf", face.post_script_name));
                (name, (**data).as_ref().to_vec())
            }
        };
        Some(FontFile {
            file_name,
            data,
            embedding,
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::resources::MemoryResources;
    use crate::test_util::fixture_resources;

    #[test]
    fn embedded_fonts_load_once_and_unload() {
        let mut store = FontStore::new(false);
        let res = fixture_resources();
        store.sync(&res);
        let n = store.system.db().len();
        assert_eq!(n, 2);
        store.sync(&res);
        assert_eq!(store.system.db().len(), 2);
        assert_eq!(store.embedded.len(), 2);
        store.sync(&MemoryResources::default());
        assert_eq!(store.system.db().len(), 0);
    }

    #[test]
    fn resolves_generic_and_named_families() {
        let mut store = FontStore::new(false);
        store.sync(&fixture_resources());
        let bold = FontRef {
            family: "sans-serif".into(),
            weight: 700,
            italic: false,
        };
        let r = store.resolve(&bold, "text-1").unwrap();
        assert_eq!(r.family, "DejaVu Sans");
        assert_eq!(store.system.db().face(r.face).unwrap().weight.0, 700);
        assert!(r.notes.is_empty());

        let italic = FontRef {
            family: "dejavu sans".into(),
            weight: 400,
            italic: true,
        };
        let r = store.resolve(&italic, "text-1").unwrap();
        assert_eq!(r.family, "DejaVu Sans");
        assert_eq!(r.notes[0].0, RenderIssueCode::FontFaceSubstituted);

        let unknown = FontRef {
            family: "No Such Font".into(),
            ..FontRef::default()
        };
        let r = store.resolve(&unknown, "text-1").unwrap();
        assert_eq!(r.family, "DejaVu Sans");
        assert_eq!(
            r.notes[0].1,
            "Unknown font family `No Such Font` in `text-1`, using `DejaVu Sans`"
        );
    }

    #[test]
    fn catalogue_and_font_file() {
        let mut store = FontStore::new(false);
        store.sync(&fixture_resources());
        let fams = store.families();
        assert_eq!(fams.len(), 1);
        assert_eq!(fams[0].family, "DejaVu Sans");
        assert_eq!(fams[0].faces.len(), 2);
        assert_eq!(fams[0].faces[1].weight, 700);
        assert!(matches!(
            &fams[0].faces[0].source,
            FontSource::Embedded { file_name } if file_name == "DejaVuSans.ttf"
        ));
        assert!(fams[0].faces[0].embedding.allows_embedding());

        let file = store
            .font_file(&FontRef {
                family: "DejaVu Sans".into(),
                weight: 700,
                italic: false,
            })
            .unwrap();
        assert_eq!(file.file_name, "DejaVuSans-Bold.ttf");
        assert_eq!(file.data.len(), 708_920);
        assert!(store.font_file(&FontRef::default()).is_none());
    }

    #[test]
    fn empty_database_resolves_nothing() {
        let store = FontStore::new(false);
        assert!(store.resolve(&FontRef::default(), "").is_none());
    }
}
