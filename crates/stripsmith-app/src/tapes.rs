//! Tape product catalogue: the built-in P-touch tape list of the model
//! crate plus `tapes.toml` in the configuration directory.
//!
//! ```toml
//! [[tape]]
//! code = "TZe-M921"
//! width_mm = 9
//! media = "laminated"
//! tape_color = "matte_silver"
//! text_color = "black"
//! length_m = 8                 # optional
//! variant = "strong_adhesive"  # optional: strong_adhesive, security
//! ```
//!
//! Media and colours take the snake_case names of the template format
//! (`heat_shrink`, `light_blue`, `{ other = "navy blue" }`). A user entry
//! replaces the built-in entry with the same code, ignoring case.

use std::path::{Path, PathBuf};

use serde::Deserialize;
use stripsmith_model::{
    Color, MaterialType, ProductCatalogue, ProductVariant, TapeProduct, format_mm,
};

use crate::error::{AppError, Result};
use crate::state::config_dir;

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct TapesFile {
    #[serde(default)]
    tape: Vec<UserTape>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct UserTape {
    code: String,
    width_mm: f64,
    media: MaterialType,
    tape_color: Color,
    text_color: Color,
    #[serde(default)]
    length_m: Option<f64>,
    #[serde(default)]
    variant: Option<ProductVariant>,
}

/// Returns the path of `tapes.toml`.
pub fn tapes_path() -> PathBuf {
    config_dir().join("tapes.toml")
}

/// Parses the text of a `tapes.toml`; `path` names it in errors.
pub fn parse_tapes(text: &str, path: &Path) -> Result<Vec<TapeProduct>> {
    let invalid = |msg: String| AppError::Config(format!("Invalid `{}`: {msg}", path.display()));
    let file: TapesFile =
        toml::from_str(text).map_err(|e| invalid(e.message().trim().to_owned()))?;
    let mut out: Vec<TapeProduct> = Vec::with_capacity(file.tape.len());
    for (i, t) in file.tape.into_iter().enumerate() {
        let n = i + 1;
        let code = t.code.trim();
        if code.is_empty() {
            return Err(invalid(format!("Missing code in tape {n}")));
        }
        if !(t.width_mm.is_finite() && t.width_mm > 0.0 && t.width_mm < 1000.0) {
            return Err(invalid(format!(
                "Invalid width {} mm of `{code}`, expected positive",
                format_mm(t.width_mm)
            )));
        }
        if let Some(m) = t.length_m
            && !(m.is_finite() && m > 0.0)
        {
            return Err(invalid(format!(
                "Invalid length {m} m of `{code}`, expected positive"
            )));
        }
        if out.iter().any(|p| p.code.eq_ignore_ascii_case(code)) {
            return Err(invalid(format!("Duplicate tape code `{code}`")));
        }
        let mut product = TapeProduct::new(code, t.width_mm, t.media, t.tape_color, t.text_color);
        product.length_m = t.length_m;
        product.variant = t.variant;
        out.push(product);
    }
    Ok(out)
}

/// Returns the built-in products merged with `tapes.toml`; a missing file
/// leaves the built-in list.
pub fn tape_products() -> Result<ProductCatalogue> {
    let mut catalogue = ProductCatalogue::builtin();
    let path = tapes_path();
    match std::fs::read_to_string(&path) {
        Ok(text) => catalogue.merge(parse_tapes(&text, &path)?),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(AppError::io(&path, e)),
    }
    Ok(catalogue)
}

/// Returns the products whose code or description contains every word of
/// `search`, in any order (all without one).
pub fn list_tapes(search: Option<&str>) -> Result<Vec<TapeProduct>> {
    let catalogue = tape_products()?;
    Ok(match search.filter(|s| !s.trim().is_empty()) {
        Some(text) => catalogue.search(text.trim()).cloned().collect(),
        None => catalogue.products,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(text: &str) -> Result<Vec<TapeProduct>> {
        parse_tapes(text, Path::new("tapes.toml"))
    }

    #[test]
    fn parses_entries() {
        let p = parse(
            r#"
            [[tape]]
            code = "TZe-231"
            width_mm = 12
            media = "laminated"
            tape_color = "white"
            text_color = "black"

            [[tape]]
            code = "HSe-251"
            width_mm = 23.6
            media = "heat_shrink"
            tape_color = { other = "mint" }
            text_color = "black"
            length_m = 1.5
            variant = "security"
            "#,
        )
        .unwrap();
        assert_eq!(p.len(), 2);
        assert_eq!(p[0].width_mm, 12.0);
        assert_eq!(p[1].family, stripsmith_model::TapeFamily::HeatShrink2To1);
        assert_eq!(p[1].tape_color, Color::Other("mint".into()));
        assert_eq!(p[1].length_m, Some(1.5));
        assert_eq!(p[1].variant, Some(ProductVariant::Security));
        assert_eq!(p[0].length_m, None);
        assert!(parse("").unwrap().is_empty());
    }

    #[test]
    fn rejects_bad_entries() {
        let entry = |code: &str, width: &str, media: &str| {
            format!(
                "[[tape]]\ncode = \"{code}\"\nwidth_mm = {width}\nmedia = \"{media}\"\n\
                 tape_color = \"white\"\ntext_color = \"black\"\n"
            )
        };
        let err = |text: &str| parse(text).unwrap_err().to_string();
        assert_eq!(
            err(&entry(" ", "9", "laminated")),
            "[config error]: Invalid `tapes.toml`: Missing code in tape 1"
        );
        assert_eq!(
            err(&entry("X", "-1", "laminated")),
            "[config error]: Invalid `tapes.toml`: Invalid width -1 mm of `X`, expected positive"
        );
        assert!(err(&entry("X", "9", "vinyl")).contains("unknown variant `vinyl`"));
        let twice = format!(
            "{}{}",
            entry("X-1", "9", "laminated"),
            entry("x-1", "12", "laminated")
        );
        assert_eq!(
            err(&twice),
            "[config error]: Invalid `tapes.toml`: Duplicate tape code `x-1`"
        );
        assert!(err("[[tape]]\ncode = \"X\"\ncolour = 1\n").contains("unknown field"));
    }
}
