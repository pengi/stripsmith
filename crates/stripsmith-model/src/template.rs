use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::element::{Element, ElementKind};
use crate::error::ModelError;
use crate::profile::{DeviceProfile, device_profiles, reference_profile};
use crate::tape::{Requirements, TapeSpec};

/// Label design: target tape, layout and the fields it takes as input.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Template {
    pub name: String,
    #[serde(default)]
    pub description: String,
    /// Resolution the label is designed for, in dots per inch along and
    /// across the tape: the normal-mode resolution of a printer family, 180
    /// (PT-P750W, PT-H500 and PT-E families) or 360 (PT-P900 family).
    /// Selects the pin table for the printable area and tape conversion. A
    /// printer of another resolution prints the label at its own
    /// resolution, with a warning.
    #[serde(default = "default_dpi")]
    pub dpi: u32,
    /// Tape the template is designed for.
    pub tape: TapeSpec,
    /// Attributes of `tape` enforced against the loaded tape.
    #[serde(default)]
    pub requirements: Requirements,
    #[serde(default)]
    pub length: LabelLength,
    #[serde(default)]
    pub margins: Margins,
    /// Separates consecutive labels of one job with half cuts (laminated
    /// tape only).
    #[serde(default = "default_half_cut")]
    pub half_cut: bool,
    /// Inputs the placeholders refer to.
    #[serde(default)]
    pub fields: Vec<Field>,
    /// Elements in z-order: later elements draw on top.
    #[serde(default)]
    pub elements: Vec<Element>,
}

/// Resolution of templates that state none: the 180 dpi families (PT-P750W
/// and others), which all templates before format version 2 targeted.
pub const DEFAULT_DPI: u32 = 180;

fn default_dpi() -> u32 {
    DEFAULT_DPI
}

fn default_half_cut() -> bool {
    true
}

/// Total label length along the tape, leading and trailing margins included.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
pub enum LabelLength {
    /// Margins plus the extent of the elements, at least `min_mm`.
    Auto {
        #[serde(default)]
        min_mm: f64,
    },
    Fixed {
        mm: f64,
    },
}

impl Default for LabelLength {
    fn default() -> Self {
        LabelLength::Auto { min_mm: 0.0 }
    }
}

/// Blank tape before and after the content, in mm.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Margins {
    pub leading_mm: f64,
    pub trailing_mm: f64,
}

impl Default for Margins {
    fn default() -> Self {
        Self {
            leading_mm: 2.0,
            trailing_mm: 2.0,
        }
    }
}

/// Input value of a template, referenced as `{{ name }}`.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Field {
    /// Identifier used in placeholders: letters, digits and `_`, not
    /// starting with a digit.
    pub name: String,
    /// Human-readable label for input forms.
    #[serde(default)]
    pub label: String,
    #[serde(default)]
    pub description: String,
    /// Value used when the data has none; also feeds previews.
    #[serde(default)]
    pub default: Option<String>,
    /// Binding fails when the data has no value and no default exists.
    #[serde(default)]
    pub required: bool,
}

impl Field {
    /// Returns a required field without label, description or default.
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            label: String::new(),
            description: String::new(),
            default: None,
            required: true,
        }
    }
}

/// Returns whether `name` is usable as a placeholder identifier.
pub fn is_valid_field_name(name: &str) -> bool {
    let mut chars = name.chars();
    matches!(chars.next(), Some(c) if c.is_ascii_alphabetic() || c == '_')
        && chars.all(|c| c.is_ascii_alphanumeric() || c == '_')
}

impl Template {
    /// Returns an empty template for `tape` at [`DEFAULT_DPI`].
    pub fn new(name: impl Into<String>, tape: TapeSpec) -> Self {
        Self {
            name: name.into(),
            description: String::new(),
            dpi: DEFAULT_DPI,
            tape,
            requirements: Requirements::default(),
            length: LabelLength::default(),
            margins: Margins::default(),
            half_cut: true,
            fields: Vec::new(),
            elements: Vec::new(),
        }
    }

    /// Returns the profile the template is validated, previewed and
    /// converted against: [`reference_profile`] of its tape and resolution,
    /// else the first profile of that resolution, so validation reports the
    /// unsupported width. `None` for a resolution no profile has.
    pub fn reference_profile(&self) -> Option<DeviceProfile> {
        reference_profile(&self.tape, self.dpi)
            .or_else(|| device_profiles().into_iter().find(|p| p.dpi() == self.dpi))
    }

    /// Returns the element with the given id.
    pub fn element(&self, id: &str) -> Option<&Element> {
        self.elements.iter().find(|e| e.id == id)
    }

    /// Returns the element with the given id, mutably.
    pub fn element_mut(&mut self, id: &str) -> Option<&mut Element> {
        self.elements.iter_mut().find(|e| e.id == id)
    }

    /// Returns the z-index of the element with the given id.
    pub fn element_index(&self, id: &str) -> Result<usize, ModelError> {
        self.elements
            .iter()
            .position(|e| e.id == id)
            .ok_or_else(|| ModelError::UnknownElement(id.to_owned()))
    }

    /// Returns the index of the field with the given name.
    pub fn field_index(&self, name: &str) -> Result<usize, ModelError> {
        self.fields
            .iter()
            .position(|f| f.name == name)
            .ok_or_else(|| ModelError::UnknownField(name.to_owned()))
    }

    /// Returns the field with the given name.
    pub fn field(&self, name: &str) -> Option<&Field> {
        self.fields.iter().find(|f| f.name == name)
    }

    /// Returns an unused id `<kind>-<n>`, one above the highest `n` in use
    /// for that kind.
    pub fn next_element_id(&self, kind: &ElementKind) -> String {
        let prefix = kind.type_name();
        let max = self
            .elements
            .iter()
            .filter_map(|e| {
                e.id.strip_prefix(prefix)?
                    .strip_prefix('-')?
                    .parse::<u64>()
                    .ok()
            })
            .max()
            .unwrap_or(0);
        format!("{prefix}-{}", max + 1)
    }

    /// Returns the far edge of the rightmost element in mm, 0 without
    /// elements.
    pub fn content_extent_mm(&self) -> f64 {
        self.elements
            .iter()
            .map(|e| e.frame.right())
            .fold(0.0, f64::max)
    }

    /// Returns the total label length in mm, margins included.
    pub fn label_length_mm(&self) -> f64 {
        match self.length {
            LabelLength::Fixed { mm } => mm,
            LabelLength::Auto { min_mm } => {
                let natural =
                    self.margins.leading_mm + self.content_extent_mm() + self.margins.trailing_mm;
                natural.max(min_mm)
            }
        }
    }

    /// Returns the length available to content between the margins, if the
    /// length is fixed.
    pub fn fixed_content_length_mm(&self) -> Option<f64> {
        match self.length {
            LabelLength::Fixed { mm } => {
                Some(mm - self.margins.leading_mm - self.margins.trailing_mm)
            }
            LabelLength::Auto { .. } => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::element::{Frame, RectProps};

    #[test]
    fn field_names() {
        assert!(is_valid_field_name("name"));
        assert!(is_valid_field_name("_x1"));
        assert!(!is_valid_field_name("1x"));
        assert!(!is_valid_field_name("a-b"));
        assert!(!is_valid_field_name(""));
    }

    #[test]
    fn ids_and_length() {
        let mut t = Template::new("t", TapeSpec::default());
        let kind = ElementKind::Rect(RectProps::default());
        assert_eq!(t.next_element_id(&kind), "rect-1");
        t.elements.push(Element {
            id: "rect-7".into(),
            name: None,
            frame: Frame::new(1.0, 0.0, 10.0, 5.0),
            kind: kind.clone(),
        });
        assert_eq!(t.next_element_id(&kind), "rect-8");
        assert_eq!(t.label_length_mm(), 15.0);
        t.length = LabelLength::Auto { min_mm: 30.0 };
        assert_eq!(t.label_length_mm(), 30.0);
    }
}
