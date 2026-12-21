//! Tape products by order code (e.g. `TZe-241`): a built-in list of
//! P-touch tapes (`data/tapes.csv`, widths by media ID from
//! `data/media.csv`) plus user entries. Whether a device prints a product
//! follows from its profile (supported family and width), not from the
//! list.

use std::fmt;
use std::sync::LazyLock;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::media_table::media_by_id;
use crate::tape::{Cassette, Color, Material, MaterialType, TapeFamily, widths_match};

/// Built-in tape list.
const TAPES_CSV: &str = include_str!("../data/tapes.csv");

/// Parsed [`TAPES_CSV`]; device profiles read it for their catalogue.
static BUILTIN: LazyLock<Vec<TapeProduct>> = LazyLock::new(|| {
    // A test parses the same data, so this never fails at run time.
    parse_products_csv(TAPES_CSV).expect("built-in tape list parses")
});

/// Product line within a media kind that the printer cannot tell apart:
/// the status block reports these as laminated tape (manual p. 27).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ProductVariant {
    /// Laminated tape with strong adhesive (TZe-S).
    StrongAdhesive,
    /// Laminated security tape (TZe-SE).
    Security,
}

impl fmt::Display for ProductVariant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(match self {
            ProductVariant::StrongAdhesive => "strong adhesive",
            ProductVariant::Security => "security",
        })
    }
}

/// One cassette product: order code and the tape it holds.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct TapeProduct {
    /// Order code as printed on the cassette, e.g. `TZe-241`.
    pub code: String,
    /// Geometry family; follows from `media`.
    pub family: TapeFamily,
    /// Nominal width in mm.
    pub width_mm: f64,
    pub media: MaterialType,
    pub tape_color: Color,
    pub text_color: Color,
    /// Product line within the media kind, if any.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub variant: Option<ProductVariant>,
    /// Tape length of the cassette in m.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub length_m: Option<f64>,
}

impl TapeProduct {
    /// Returns a product without variant and length; the family follows
    /// from `media`.
    pub fn new(
        code: &str,
        width_mm: f64,
        media: MaterialType,
        tape_color: Color,
        text_color: Color,
    ) -> Self {
        Self {
            code: code.to_owned(),
            family: media.family(),
            width_mm,
            media,
            tape_color,
            text_color,
            variant: None,
            length_m: None,
        }
    }

    /// Returns the tape the product holds.
    pub fn spec(&self) -> Cassette {
        Cassette {
            size: self.width_mm,
            material: Material {
                r#type: self.media.clone(),
                color: self.tape_color.clone(),
                text_color: self.text_color.clone(),
            },
        }
    }

    /// Returns whether the product holds `tape`: same width, media and
    /// colours. The variant is not part of a tape spec.
    pub fn matches(&self, tape: &Cassette) -> bool {
        let m = &tape.material;
        widths_match(self.width_mm, tape.size)
            && self.media == m.r#type
            && self.tape_color == m.color
            && self.text_color == m.text_color
    }

    /// Returns whether every whitespace-separated word of `text` occurs in
    /// the code or the description, ignoring case and word order
    /// (`12 yellow`, `s631`). Text without words matches.
    pub fn contains(&self, text: &str) -> bool {
        // The description starts with the code, so it covers both.
        let haystack = self.to_string().to_lowercase();
        text.split_whitespace()
            .all(|word| haystack.contains(&word.to_lowercase()))
    }
}

impl fmt::Display for TapeProduct {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.code, self.spec())?;
        if let Some(v) = self.variant {
            write!(f, ", {v}")?;
        }
        if let Some(m) = self.length_m {
            write!(f, ", {m} m")?;
        }
        Ok(())
    }
}

/// Maps a `type` of the tape list to media kind and variant.
fn media_of_type(kind: &str) -> Option<(MaterialType, Option<ProductVariant>)> {
    Some(match kind {
        "Laminated" => (MaterialType::Laminated, None),
        // Laminated TZe tapes: the status block reports laminated (01h).
        "Strong Adhesive" => (
            MaterialType::Laminated,
            Some(ProductVariant::StrongAdhesive),
        ),
        "Security" => (MaterialType::Laminated, Some(ProductVariant::Security)),
        "Flexible ID" => (MaterialType::FlexibleId, None),
        "Non-laminated" => (MaterialType::NonLaminated, None),
        "Fabric" => (MaterialType::Fabric, None),
        // Satin ribbon (TZe-R): not laminated, no half cut.
        "Ribbon" => (MaterialType::Satin, None),
        // HS 2:1 tubes (HSe-2x1); 3:1 tubes (HSe-2x1E) use the next entry.
        "Heat Shrink Tube" => (MaterialType::HeatShrink, None),
        "Heat Shrink Tube 3:1" => (MaterialType::HeatShrink3To1, None),
        _ => return None,
    })
}

/// Parses a tape list: `#` comment lines, a header line, then
/// `code,media_id,text_color,tape_color,type,length_m` rows. The width
/// comes from the media table row of `media_id`, whose series must match
/// the geometry family of `type`.
pub fn parse_products_csv(text: &str) -> Result<Vec<TapeProduct>, String> {
    const HEADER: &str = "code,media_id,text_color,tape_color,type,length_m";
    let mut lines = text
        .lines()
        .enumerate()
        .map(|(i, l)| (i + 1, l.trim()))
        .filter(|(_, l)| !l.is_empty() && !l.starts_with('#'));
    match lines.next() {
        Some((_, h)) if h == HEADER => {}
        _ => return Err(format!("[data error]: Missing header `{HEADER}`")),
    }
    let mut out = Vec::new();
    for (n, line) in lines {
        let f: Vec<&str> = line.split(',').map(str::trim).collect();
        let [code, media_id, text, tape, kind, length] = f[..] else {
            return Err(format!(
                "[data error]: Invalid line {n}: expected 6 fields, got {}",
                f.len()
            ));
        };
        let (media, variant) = media_of_type(kind)
            .ok_or_else(|| format!("[data error]: Unknown type `{kind}` on line {n}"))?;
        let entry = media_id
            .parse::<u16>()
            .ok()
            .and_then(media_by_id)
            .ok_or_else(|| format!("[data error]: Unknown media_id `{media_id}` on line {n}"))?;
        if entry.series.family() != Some(media.family()) {
            return Err(format!(
                "[data error]: Invalid media_id `{media_id}` for type `{kind}` on line {n}: {} media",
                entry.series
            ));
        }
        if code.is_empty() {
            return Err(format!("[data error]: Missing code on line {n}"));
        }
        let length = length
            .parse::<f64>()
            .ok()
            .filter(|x| x.is_finite() && *x > 0.0)
            .ok_or_else(|| format!("[data error]: Invalid length `{length}` on line {n}"))?;
        let mut p = TapeProduct::new(
            code,
            entry.nominal_mm,
            media,
            Color::from_name(tape),
            Color::from_name(text),
        );
        p.variant = variant;
        p.length_m = Some(length);
        out.push(p);
    }
    Ok(out)
}

/// Returns the built-in products (`data/tapes.csv`).
pub fn builtin_products() -> Vec<TapeProduct> {
    BUILTIN.clone()
}

/// Product list with lookups by code and by tape.
#[derive(Debug, Clone, PartialEq, Default, Serialize, Deserialize, JsonSchema)]
pub struct ProductCatalogue {
    pub products: Vec<TapeProduct>,
}

impl ProductCatalogue {
    /// Returns the catalogue of built-in products.
    pub fn builtin() -> Self {
        Self {
            products: builtin_products(),
        }
    }

    /// Adds `extra` products. An entry whose code equals an existing one,
    /// ignoring case, replaces it in place.
    pub fn merge(&mut self, extra: impl IntoIterator<Item = TapeProduct>) {
        for p in extra {
            match self
                .products
                .iter_mut()
                .find(|q| q.code.eq_ignore_ascii_case(&p.code))
            {
                Some(slot) => *slot = p,
                None => self.products.push(p),
            }
        }
    }

    /// Returns the product with `code`, ignoring case.
    pub fn find(&self, code: &str) -> Option<&TapeProduct> {
        self.products
            .iter()
            .find(|p| p.code.eq_ignore_ascii_case(code.trim()))
    }

    /// Returns the products that hold `tape`.
    pub fn matching<'a>(&'a self, tape: &'a Cassette) -> impl Iterator<Item = &'a TapeProduct> {
        self.products.iter().filter(move |p| p.matches(tape))
    }

    /// Returns the products that match every word of `text` (see
    /// [`TapeProduct::contains`]).
    pub fn search<'a>(&'a self, text: &'a str) -> impl Iterator<Item = &'a TapeProduct> {
        self.products.iter().filter(move |p| p.contains(text))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::profile::pt_p750w;

    #[test]
    fn builtins_parse_and_fit_the_p750w() {
        let p = pt_p750w();
        let all = parse_products_csv(TAPES_CSV).unwrap();
        assert_eq!(all.len(), 139);
        let mut codes = std::collections::HashSet::new();
        for product in &all {
            // 36 mm tape and 31 mm 3:1 tube need a wider print head.
            let wide = product.width_mm >= 31.0;
            assert_eq!(p.supports_tape(&product.spec()), !wide, "{product}");
            assert_eq!(product.family, product.media.family());
            assert!(codes.insert(product.code.to_lowercase()), "{product}");
        }
        // The profile's catalogue holds each distinct supported tape once.
        assert!(p.catalogue.iter().all(|t| p.supports_tape(t)));
        assert!(
            all.iter()
                .filter(|x| p.supports_tape(&x.spec()))
                .all(|x| p.catalogue.contains(&x.spec()))
        );
    }

    /// 36 mm TZe products appear in P900-family catalogues only; HS 3:1
    /// products appear where the status media types list 0x17.
    #[test]
    fn products_follow_device_profiles() {
        let all = builtin_products();
        let tze36 = all
            .iter()
            .filter(|x| x.width_mm == 36.0)
            .collect::<Vec<_>>();
        assert_eq!(tze36.len(), 13);
        let hs3 = all
            .iter()
            .filter(|x| x.media == MaterialType::HeatShrink3To1)
            .collect::<Vec<_>>();
        assert_eq!(hs3.len(), 10);
        for profile in crate::profile::device_profiles() {
            let p900 = profile.family == crate::profile::PrinterFamily::P900;
            for x in &tze36 {
                assert_eq!(
                    profile.catalogue.contains(&x.spec()),
                    p900,
                    "{} {x}",
                    profile.id
                );
            }
            for x in &hs3 {
                let in_widths = profile.tube_widths.iter().any(|t| {
                    t.family == TapeFamily::HeatShrink3To1 && t.geometry.width_mm == x.width_mm
                });
                if in_widths && x.width_mm < 31.0 {
                    assert!(profile.catalogue.contains(&x.spec()), "{} {x}", profile.id);
                }
                if !in_widths {
                    assert!(!profile.catalogue.contains(&x.spec()), "{} {x}", profile.id);
                }
            }
        }
    }

    #[test]
    fn new_products_resolve() {
        let c = ProductCatalogue::builtin();
        let p = c.find("TZe-261").unwrap();
        assert_eq!((p.width_mm, p.length_m), (36.0, Some(8.0)));
        assert_eq!(p.tape_color, Color::White);
        let s = c.find("TZe-S961").unwrap();
        assert_eq!(s.variant, Some(ProductVariant::StrongAdhesive));
        assert_eq!(c.find("TZe-FX661").unwrap().media, MaterialType::FlexibleId);
        let h = c.find("HSe-651E").unwrap();
        assert_eq!(
            (
                h.width_mm,
                h.media.clone(),
                h.tape_color.clone(),
                h.length_m
            ),
            (21.0, MaterialType::HeatShrink3To1, Color::Yellow, Some(1.5))
        );
        assert_eq!(c.find("HSe-261E").unwrap().width_mm, 31.0);
        assert_eq!(c.find("HSe-211E").unwrap().width_mm, 5.2);
        // 2:1 and 3:1 tubes of the same colour are distinct tapes.
        assert_eq!(c.find("HSe-231").unwrap().media, MaterialType::HeatShrink);
    }

    /// The user's cassettes (plan.md "Tape catalogue and heat-shrink
    /// support") resolve to the specs on their labels.
    #[test]
    fn user_cassettes_resolve() {
        let c = ProductCatalogue::builtin();
        let tube = |w| Cassette {
            size: w,
            material: Material {
                r#type: MaterialType::HeatShrink,
                color: Color::White,
                text_color: Color::Black,
            },
        };
        for (code, spec) in [
            (
                "TZe-221",
                Cassette::laminated(9.0, Color::White, Color::Black),
            ),
            (
                "TZe-621",
                Cassette::laminated(9.0, Color::Yellow, Color::Black),
            ),
            (
                "TZe-241",
                Cassette::laminated(18.0, Color::White, Color::Black),
            ),
            (
                "TZe-251",
                Cassette::laminated(24.0, Color::White, Color::Black),
            ),
            ("HSe-231", tube(11.7)),
            ("HSe-241", tube(17.7)),
        ] {
            let p = c.find(code).unwrap_or_else(|| panic!("{code}"));
            assert_eq!(p.spec(), spec, "{code}");
            assert_eq!(p.variant, None, "{code}");
        }
    }

    #[test]
    fn types_and_colours() {
        let c = ProductCatalogue::builtin();
        let s = c.find("TZe-SE4").unwrap();
        assert_eq!(
            (&s.media, s.variant),
            (&MaterialType::Laminated, Some(ProductVariant::Security))
        );
        assert_eq!(c.find("TZe-R231").unwrap().media, MaterialType::Satin);
        assert_eq!(c.find("TZe-FA3").unwrap().media, MaterialType::Fabric);
        assert_eq!(
            c.find("TZe-N231").unwrap().media,
            MaterialType::NonLaminated
        );
        assert_eq!(c.find("HSe-251").unwrap().length_m, Some(1.5));
        assert_eq!(
            c.find("TZe-RN34").unwrap().tape_color,
            Color::Other("navy blue".into())
        );
        assert_eq!(c.find("TZe-MQG35").unwrap().tape_color, Color::LimeGreen);
        assert!(
            c.products
                .iter()
                .any(|p| p.media == MaterialType::FlexibleId)
        );
        assert!(
            c.products
                .iter()
                .any(|p| p.variant == Some(ProductVariant::StrongAdhesive))
        );
    }

    #[test]
    fn rejects_bad_lists() {
        let h = "code,media_id,text_color,tape_color,type,length_m\n";
        assert!(
            parse_products_csv("x\n")
                .unwrap_err()
                .starts_with("[data error]: Missing header")
        );
        assert_eq!(
            parse_products_csv(&format!("{h}A,258,Black,White,Paper,8")).unwrap_err(),
            "[data error]: Unknown type `Paper` on line 2"
        );
        assert_eq!(
            parse_products_csv(&format!("{h}A,x,Black,White,Laminated,8")).unwrap_err(),
            "[data error]: Unknown media_id `x` on line 2"
        );
        assert_eq!(
            parse_products_csv(&format!("{h}A,999,Black,White,Laminated,8")).unwrap_err(),
            "[data error]: Unknown media_id `999` on line 2"
        );
        assert_eq!(
            parse_products_csv(&format!("{h}A,421,Black,White,Laminated,8")).unwrap_err(),
            "[data error]: Invalid media_id `421` for type `Laminated` on line 2: hs3 media"
        );
        assert_eq!(
            parse_products_csv(&format!("{h}A,258,Black,White,Laminated,x")).unwrap_err(),
            "[data error]: Invalid length `x` on line 2"
        );
        assert!(
            parse_products_csv(&format!("{h}A,258,Black"))
                .unwrap_err()
                .contains("expected 6 fields")
        );
    }

    /// Pins products of each media ID kind: widths resolve from the media
    /// table as the former `width_mm` column held them.
    #[test]
    fn widths_resolve_by_media_id() {
        let c = ProductCatalogue::builtin();
        let w = |code: &str| {
            let p = c.find(code).unwrap();
            (p.width_mm, p.media.clone(), p.length_m)
        };
        assert_eq!(c.products.len(), 139);
        assert_eq!(w("TZe-251"), (24.0, MaterialType::Laminated, Some(8.0)));
        assert_eq!(w("TZe-221"), (9.0, MaterialType::Laminated, Some(8.0)));
        assert_eq!(w("HSe-211"), (5.8, MaterialType::HeatShrink, Some(1.5)));
        assert_eq!(w("HSe-221"), (8.8, MaterialType::HeatShrink, Some(1.5)));
        assert_eq!(w("HSe-251"), (23.6, MaterialType::HeatShrink, Some(1.5)));
        let first = &c.products[0];
        assert_eq!(first.code, "TZe-161");
        assert_eq!(
            (first.tape_color.clone(), first.text_color.clone()),
            (Color::Clear, Color::Black)
        );
    }

    #[test]
    fn search_matches_every_word() {
        let c = ProductCatalogue::builtin();
        let codes = |text| c.search(text).map(|p| p.code.as_str()).collect::<Vec<_>>();
        for text in ["12 yellow", "Yellow 12", "  tze-631  "] {
            assert!(codes(text).contains(&"TZe-631"), "{text}");
        }
        assert_eq!(codes("s631"), ["TZe-S631"]);
        assert!(!codes("12 purple").contains(&"TZe-631"));
        assert_eq!(c.search("").count(), c.products.len());
        assert_eq!(c.search(" \t").count(), c.products.len());
    }

    #[test]
    fn lookups() {
        let mut c = ProductCatalogue::builtin();
        let n = c.products.len();
        assert_eq!(c.find("tze-621").unwrap().tape_color, Color::Yellow);
        assert_eq!(c.find(" HSE-241 ").unwrap().width_mm, 17.7);
        assert!(c.find("TZe-999").is_none());
        let yellow = Cassette::laminated(9.0, Color::Yellow, Color::Black);
        let codes: Vec<_> = c.matching(&yellow).map(|p| p.code.as_str()).collect();
        assert!(codes.contains(&"TZe-621"), "{codes:?}");
        assert!(codes.iter().all(|c| c.starts_with("TZe-")));
        assert_eq!(c.search("heat-shrink 2:1").count(), 5);
        assert_eq!(c.search("heat-shrink 3:1").count(), 10);
        assert_eq!(c.search("hse-2").count(), 10);

        c.merge([
            TapeProduct::new(
                "tze-621",
                9.0,
                MaterialType::Laminated,
                Color::Red,
                Color::Black,
            ),
            TapeProduct::new(
                "X-1",
                12.0,
                MaterialType::Laminated,
                Color::Clear,
                Color::Black,
            ),
        ]);
        assert_eq!(c.products.len(), n + 1);
        assert_eq!(c.find("TZe-621").unwrap().tape_color, Color::Red);
        assert!(c.matching(&yellow).all(|p| p.code != "tze-621"));
    }
}
