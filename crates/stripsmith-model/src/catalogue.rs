//! Choices of the tape selector: the media kinds, widths and colour pairs a
//! product list offers, and the tape spec that follows when the user picks
//! one of them. Product variants (strong adhesive, security) share the spec
//! of their plain twin, so they add codes to a colour pair, not choices.
//!
//! The lists always hold the value of the current spec, flagged
//! `in_catalogue: false` when no product has it, so a template whose tape
//! is not in the catalogue opens unchanged.

use crate::product::TapeProduct;
use crate::profile::{DeviceProfile, format_mm};
use crate::tape::{Cassette, Color, MaterialType, TapeFamily, widths_match};

/// Distances closer than this count as a tie when picking the closest
/// width; tube widths such as 5.8 and 8.8 mm do not subtract exactly.
const TIE_MM: f64 = 1e-9;

/// One media kind of the type list.
#[derive(Debug, Clone, PartialEq)]
pub struct TypeChoice {
    pub media: MaterialType,
    /// Products of the media kind, variants included.
    pub products: usize,
    /// Narrowest and widest catalogue width, mm; `None` outside the
    /// catalogue.
    pub width_range_mm: Option<(f64, f64)>,
    pub in_catalogue: bool,
}

/// One width of the width list of a media kind.
#[derive(Debug, Clone, PartialEq)]
pub struct WidthChoice {
    pub width_mm: f64,
    /// Distinct colour pairs the catalogue offers at this width.
    pub colours: usize,
    /// Why the device cannot print the width, `None` when it can.
    pub unprintable: Option<String>,
    pub in_catalogue: bool,
}

/// One colour pair of the colour list of a media kind and width.
#[derive(Debug, Clone, PartialEq)]
pub struct ColourChoice {
    pub text_color: Color,
    pub tape_color: Color,
    /// Codes of the products with the pair, variants included, in
    /// catalogue order.
    pub codes: Vec<String>,
    pub in_catalogue: bool,
}

/// Product list and the device that prints it.
#[derive(Debug, Clone, Copy)]
pub struct TapeChoices<'a> {
    /// Products in catalogue order; the type and colour lists follow it.
    pub products: &'a [TapeProduct],
    /// Device that prints the tape; `None` marks every width unprintable.
    pub profile: Option<&'a DeviceProfile>,
    /// Names what `profile` stands for in unprintable reasons: a printer
    /// model, or the printers of the template's resolution.
    pub target: &'a str,
}

impl<'a> TapeChoices<'a> {
    /// Returns the choices of `products` on `profile`.
    pub fn new(
        products: &'a [TapeProduct],
        profile: Option<&'a DeviceProfile>,
        target: &'a str,
    ) -> Self {
        Self {
            products,
            profile,
            target,
        }
    }

    /// Returns the media kinds in catalogue order, then the media of
    /// `current` when no product has it.
    pub fn types(&self, current: &Cassette) -> Vec<TypeChoice> {
        let mut out: Vec<TypeChoice> = Vec::new();
        for p in self.products {
            match out.iter_mut().find(|t| t.media == p.media) {
                Some(t) => {
                    t.products += 1;
                    if let Some((lo, hi)) = &mut t.width_range_mm {
                        *lo = lo.min(p.width_mm);
                        *hi = hi.max(p.width_mm);
                    }
                }
                None => out.push(TypeChoice {
                    media: p.media.clone(),
                    products: 1,
                    width_range_mm: Some((p.width_mm, p.width_mm)),
                    in_catalogue: true,
                }),
            }
        }
        if !out.iter().any(|t| t.media == current.material.r#type) {
            out.push(TypeChoice {
                media: current.material.r#type.clone(),
                products: 0,
                width_range_mm: None,
                in_catalogue: false,
            });
        }
        out
    }

    /// Returns the widths of the media of `current`, narrow to wide,
    /// including the width of `current` when no product has it.
    pub fn widths(&self, current: &Cassette) -> Vec<WidthChoice> {
        let mut widths = self.catalogue_widths(&current.material.r#type);
        if !widths.iter().any(|w| widths_match(*w, current.size)) {
            widths.push(current.size);
            widths.sort_by(f64::total_cmp);
        }
        widths
            .into_iter()
            .map(|width_mm| {
                let colours = self.pairs(&current.material.r#type, width_mm).len();
                let spec = Cassette {
                    size: width_mm,
                    ..current.clone()
                };
                WidthChoice {
                    width_mm,
                    colours,
                    unprintable: unprintable_reason(self.profile, self.target, &spec),
                    in_catalogue: colours > 0,
                }
            })
            .collect()
    }

    /// Returns the colour pairs of the media and width of `current` in
    /// catalogue order, then the pair of `current` when no product of
    /// that media and width has it.
    pub fn colours(&self, current: &Cassette) -> Vec<ColourChoice> {
        let m = &current.material;
        let mut out = self.pairs(&m.r#type, current.size);
        if !out
            .iter()
            .any(|c| c.text_color == m.text_color && c.tape_color == m.color)
        {
            out.push(ColourChoice {
                text_color: m.text_color.clone(),
                tape_color: m.color.clone(),
                codes: Vec::new(),
                in_catalogue: false,
            });
        }
        out
    }

    /// Returns the products that hold `spec`, in catalogue order.
    pub fn matching(&self, spec: &Cassette) -> Vec<&'a TapeProduct> {
        self.products.iter().filter(|p| p.matches(spec)).collect()
    }

    /// Returns the colour pair offered first for a media kind and width:
    /// black on white when offered, else the first pair in catalogue
    /// order; `None` when no product has the media and width.
    pub fn default_colours(&self, media: &MaterialType, width_mm: f64) -> Option<(Color, Color)> {
        let pairs = self.pairs(media, width_mm);
        pairs
            .iter()
            .find(|c| c.text_color == Color::Black && c.tape_color == Color::White)
            .or_else(|| pairs.first())
            .map(|c| (c.text_color.clone(), c.tape_color.clone()))
    }

    /// Returns `spec` on media `media`: the catalogue width of `media`
    /// closest to the current width (ties go to the narrower one, so a
    /// scaled layout shrinks rather than overflows), with the current
    /// colours when offered there, else the default colours. A media kind
    /// without products keeps width and colours; the current media returns
    /// `spec` unchanged.
    pub fn with_type(&self, spec: &Cassette, media: &MaterialType) -> Cassette {
        if *media == spec.material.r#type {
            return spec.clone();
        }
        let mut moved = spec.clone();
        moved.material.r#type = media.clone();
        match self.closest_width(media, spec.size) {
            Some(size) => self.fit_colours(Cassette { size, ..moved }),
            None => moved,
        }
    }

    /// Returns `spec` at width `width_mm`, with the current colours when
    /// the media offers them at that width, else the default colours. The
    /// current width returns `spec` unchanged.
    pub fn with_width(&self, spec: &Cassette, width_mm: f64) -> Cassette {
        if widths_match(width_mm, spec.size) {
            return spec.clone();
        }
        self.fit_colours(Cassette {
            size: width_mm,
            ..spec.clone()
        })
    }

    /// Returns `spec` with the default colours of its media and width when
    /// those do not offer its colours; unchanged when no product has the
    /// media and width.
    fn fit_colours(&self, mut spec: Cassette) -> Cassette {
        let m = &spec.material;
        let offered = self
            .of_width(&m.r#type, spec.size)
            .any(|p| p.text_color == m.text_color && p.tape_color == m.color);
        if !offered && let Some((text_color, color)) = self.default_colours(&m.r#type, spec.size) {
            spec.material.text_color = text_color;
            spec.material.color = color;
        }
        spec
    }

    /// Returns the catalogue width of `media` closest to `width_mm`, the
    /// narrower one on a tie.
    fn closest_width(&self, media: &MaterialType, width_mm: f64) -> Option<f64> {
        let mut best: Option<(f64, f64)> = None;
        // Ascending order: a later width wins only when strictly closer.
        for w in self.catalogue_widths(media) {
            let d = (w - width_mm).abs();
            if best.is_none_or(|(_, bd)| d < bd - TIE_MM) {
                best = Some((w, d));
            }
        }
        best.map(|(w, _)| w)
    }

    /// Returns the distinct catalogue widths of `media`, ascending.
    fn catalogue_widths(&self, media: &MaterialType) -> Vec<f64> {
        let mut out: Vec<f64> = Vec::new();
        for p in self.products.iter().filter(|p| p.media == *media) {
            if !out.iter().any(|w| widths_match(*w, p.width_mm)) {
                out.push(p.width_mm);
            }
        }
        out.sort_by(f64::total_cmp);
        out
    }

    /// Returns the colour pairs the catalogue offers for a media kind and
    /// width, in catalogue order.
    fn pairs(&self, media: &MaterialType, width_mm: f64) -> Vec<ColourChoice> {
        let mut out: Vec<ColourChoice> = Vec::new();
        for p in self.of_width(media, width_mm) {
            match out
                .iter_mut()
                .find(|c| c.text_color == p.text_color && c.tape_color == p.tape_color)
            {
                Some(c) => c.codes.push(p.code.clone()),
                None => out.push(ColourChoice {
                    text_color: p.text_color.clone(),
                    tape_color: p.tape_color.clone(),
                    codes: vec![p.code.clone()],
                    in_catalogue: true,
                }),
            }
        }
        out
    }

    fn of_width<'b>(
        &self,
        media: &'b MaterialType,
        width_mm: f64,
    ) -> impl Iterator<Item = &'a TapeProduct> + use<'a, 'b> {
        self.products
            .iter()
            .filter(move |p| p.media == *media && widths_match(p.width_mm, width_mm))
    }
}

/// Returns `spec` with text colour `text` and tape colour `tape`.
pub fn with_colours(spec: &Cassette, text: Color, tape: Color) -> Cassette {
    let mut out = spec.clone();
    out.material.text_color = text;
    out.material.color = tape;
    out
}

/// Returns why the device cannot print `tape`, `None` when it can.
/// `target` names what `profile` stands for: a printer model, or the
/// printers of the template's resolution.
pub fn unprintable_reason(
    profile: Option<&DeviceProfile>,
    target: &str,
    tape: &Cassette,
) -> Option<String> {
    let Some(profile) = profile else {
        return Some("Unknown device".to_owned());
    };
    if profile.supports_tape(tape) {
        return None;
    }
    Some(match tape.family() {
        TapeFamily::Tape => format!("{} mm tape not supported by {target}", format_mm(tape.size)),
        family => format!(
            "{} mm {family} not supported by {target}",
            format_mm(tape.size)
        ),
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::product::builtin_products;
    use crate::profile::pt_p750w;
    use crate::tape::Material;

    fn spec(media: MaterialType, width_mm: f64, text: Color, tape: Color) -> Cassette {
        Cassette {
            size: width_mm,
            material: Material {
                r#type: media,
                color: tape,
                text_color: text,
            },
        }
    }

    fn lam(width_mm: f64, text: Color, tape: Color) -> Cassette {
        spec(MaterialType::Laminated, width_mm, text, tape)
    }

    fn product(
        code: &str,
        media: MaterialType,
        width_mm: f64,
        text: Color,
        tape: Color,
    ) -> TapeProduct {
        TapeProduct::new(code, width_mm, media, tape, text)
    }

    #[test]
    fn types_follow_catalogue_order() {
        let all = builtin_products();
        let c = TapeChoices::new(&all, None, "x");
        let types = c.types(&Cassette::default());
        assert_eq!(types[0].media, MaterialType::Laminated);
        assert!(types.iter().all(|t| t.in_catalogue));
        let fabric = types
            .iter()
            .find(|t| t.media == MaterialType::Fabric)
            .unwrap();
        assert_eq!(
            (fabric.products, fabric.width_range_mm),
            (2, Some((12.0, 18.0)))
        );
        // Variants are laminated products, not types.
        let lam = &types[0];
        assert!(lam.products > 50);
        assert_eq!(lam.width_range_mm, Some((6.0, 36.0)));
        assert_eq!(types.iter().map(|t| t.products).sum::<usize>(), all.len());
    }

    #[test]
    fn widths_carry_counts_and_reasons() {
        let all = builtin_products();
        let p = pt_p750w();
        let c = TapeChoices::new(&all, Some(&p), "PT-P750W");
        let widths = c.widths(&Cassette::default());
        let mm: Vec<f64> = widths.iter().map(|w| w.width_mm).collect();
        assert_eq!(mm, [6.0, 9.0, 12.0, 18.0, 24.0, 36.0]);
        assert!(widths.iter().all(|w| w.in_catalogue && w.colours > 0));
        assert_eq!(widths[0].colours, 4);
        assert!(widths[..5].iter().all(|w| w.unprintable.is_none()));
        assert_eq!(
            widths[5].unprintable.as_deref(),
            Some("36 mm tape not supported by PT-P750W")
        );

        let unknown = TapeChoices::new(&all, None, "x");
        assert!(
            unknown
                .widths(&Cassette::default())
                .iter()
                .all(|w| w.unprintable.as_deref() == Some("Unknown device"))
        );
    }

    #[test]
    fn unprintable_tubes_name_their_family() {
        let p = pt_p750w();
        let tube = spec(
            MaterialType::HeatShrink3To1,
            31.0,
            Color::Black,
            Color::White,
        );
        assert_eq!(
            unprintable_reason(Some(&p), "PT-P750W", &tube).as_deref(),
            Some("31 mm heat-shrink tube 3:1 not supported by PT-P750W")
        );
    }

    #[test]
    fn type_change_keeps_offered_colours() {
        let all = builtin_products();
        let c = TapeChoices::new(&all, None, "x");
        let yellow = lam(12.0, Color::Black, Color::Yellow);
        assert_eq!(
            c.with_type(&yellow, &MaterialType::FlexibleId),
            spec(MaterialType::FlexibleId, 12.0, Color::Black, Color::Yellow)
        );
    }

    #[test]
    fn type_change_falls_back_to_default_colours() {
        let all = builtin_products();
        let c = TapeChoices::new(&all, None, "x");
        // HS 2:1 offers black on white only; 11.7 mm is closest to 12 mm.
        assert_eq!(
            c.with_type(
                &lam(12.0, Color::Black, Color::Yellow),
                &MaterialType::HeatShrink
            ),
            spec(MaterialType::HeatShrink, 11.7, Color::Black, Color::White)
        );
        // Fabric lacks black on white: the first pair in catalogue order.
        assert_eq!(
            c.with_type(&Cassette::default(), &MaterialType::Fabric),
            spec(MaterialType::Fabric, 12.0, Color::Blue, Color::White)
        );
        assert_eq!(
            c.default_colours(&MaterialType::Fabric, 18.0),
            Some((Color::Blue, Color::White))
        );
        assert_eq!(c.default_colours(&MaterialType::Fabric, 24.0), None);
    }

    #[test]
    fn type_change_takes_closest_width_narrower_on_tie() {
        let nl = MaterialType::NonLaminated;
        let all = vec![
            product("A-12", nl.clone(), 12.0, Color::Black, Color::White),
            product("A-9", nl.clone(), 9.0, Color::Black, Color::White),
            product(
                "B-6",
                MaterialType::Laminated,
                6.0,
                Color::Black,
                Color::White,
            ),
        ];
        let c = TapeChoices::new(&all, None, "x");
        let width = |w| c.with_type(&lam(w, Color::Black, Color::White), &nl).size;
        assert_eq!(width(10.5), 9.0);
        assert_eq!(width(10.6), 12.0);
        assert_eq!(width(36.0), 12.0);
        assert_eq!(width(3.5), 9.0);
        // Tube widths whose distances do not subtract exactly still tie.
        let hs = MaterialType::HeatShrink;
        let tubes = vec![
            product("T-8", hs.clone(), 8.8, Color::Black, Color::White),
            product("T-5", hs.clone(), 5.8, Color::Black, Color::White),
        ];
        let c = TapeChoices::new(&tubes, None, "x");
        assert_eq!(
            c.with_type(&lam(7.3, Color::Black, Color::White), &hs).size,
            5.8
        );
    }

    #[test]
    fn width_change_keeps_or_replaces_colours() {
        let all = builtin_products();
        let c = TapeChoices::new(&all, None, "x");
        let yellow = lam(12.0, Color::Black, Color::Yellow);
        assert_eq!(
            c.with_width(&yellow, 9.0),
            lam(9.0, Color::Black, Color::Yellow)
        );
        // No blue 6 mm laminated tape.
        let blue = lam(12.0, Color::Black, Color::Blue);
        assert_eq!(
            c.with_width(&blue, 6.0),
            lam(6.0, Color::Black, Color::White)
        );
        let fabric = spec(MaterialType::Fabric, 12.0, Color::Black, Color::White);
        assert_eq!(
            c.with_width(&fabric, 18.0),
            spec(MaterialType::Fabric, 18.0, Color::Blue, Color::White)
        );
    }

    #[test]
    fn colour_change_sets_pair() {
        assert_eq!(
            with_colours(&Cassette::default(), Color::White, Color::Blue),
            lam(12.0, Color::White, Color::Blue)
        );
    }

    #[test]
    fn variants_share_one_colour_row() {
        let all = builtin_products();
        let c = TapeChoices::new(&all, None, "x");
        let yellow = lam(12.0, Color::Black, Color::Yellow);
        let rows = c.colours(&yellow);
        let row: Vec<_> = rows
            .iter()
            .filter(|r| r.text_color == Color::Black && r.tape_color == Color::Yellow)
            .collect();
        assert_eq!(row.len(), 1);
        assert_eq!(row[0].codes, ["TZe-631", "TZe-631S", "TZe-S631"]);
        assert!(rows.iter().all(|r| r.in_catalogue));
        let codes: Vec<_> = c
            .matching(&yellow)
            .iter()
            .map(|p| p.code.as_str())
            .collect();
        assert_eq!(codes, ["TZe-631", "TZe-631S", "TZe-S631"]);
    }

    #[test]
    fn off_catalogue_spec_stays_listed() {
        let all = builtin_products();
        let p = pt_p750w();
        let c = TapeChoices::new(&all, Some(&p), "PT-P750W");
        // 3.5 mm: in the profile, in no product.
        let odd = lam(3.5, Color::Red, Color::Pink);
        let widths = c.widths(&odd);
        assert_eq!(widths[0].width_mm, 3.5);
        assert!(!widths[0].in_catalogue);
        assert_eq!(
            (widths[0].colours, widths[0].unprintable.as_deref()),
            (0, None)
        );
        assert!(widths[1..].iter().all(|w| w.in_catalogue));
        let colours = c.colours(&odd);
        assert_eq!(colours.len(), 1);
        assert!(!colours[0].in_catalogue && colours[0].codes.is_empty());
        assert!(c.matching(&odd).is_empty());
        // Re-picking the current values changes nothing.
        assert_eq!(c.with_type(&odd, &MaterialType::Laminated), odd);
        assert_eq!(c.with_width(&odd, 3.5), odd);

        // A pair missing at a catalogue width is listed last.
        let pink = lam(12.0, Color::Red, Color::Pink);
        let colours = c.colours(&pink);
        let last = colours.last().unwrap();
        assert_eq!(
            (&last.text_color, &last.tape_color, last.in_catalogue),
            (&Color::Red, &Color::Pink, false)
        );
        assert!(colours[..colours.len() - 1].iter().all(|r| r.in_catalogue));

        let paper = MaterialType::Paper;
        let types = c.types(&spec(paper.clone(), 12.0, Color::Black, Color::White));
        let last = types.last().unwrap();
        assert_eq!(
            (
                &last.media,
                last.products,
                last.width_range_mm,
                last.in_catalogue
            ),
            (&paper, 0, None, false)
        );
    }

    #[test]
    fn type_without_products_keeps_width_and_colours() {
        let all = builtin_products();
        let c = TapeChoices::new(&all, None, "x");
        let paper = MaterialType::Paper;
        let odd = lam(10.0, Color::Red, Color::Pink);
        assert_eq!(
            c.with_type(&odd, &paper),
            spec(paper.clone(), 10.0, Color::Red, Color::Pink)
        );
        // Back to a catalogue type: closest width, default colours.
        assert_eq!(
            c.with_type(
                &spec(paper, 10.0, Color::Red, Color::Pink),
                &MaterialType::Laminated
            ),
            lam(9.0, Color::Black, Color::White)
        );
    }
}
