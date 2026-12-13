use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::element::{Bounds, Element, ElementKind};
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
    /// Top-level elements of the element tree in draw order: later elements
    /// draw on top. Their bounds are in label coordinates.
    #[serde(default)]
    pub elements: Vec<Element>,
}

/// Element of the tree as visited by [`Template::walk`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Node<'a> {
    pub element: &'a Element,
    /// Nesting depth, 0 for top-level elements.
    pub depth: usize,
    /// Id of the parent frame, `None` at the top level.
    pub parent: Option<&'a str>,
    /// Bounds in label coordinates: the stored bounds offset by the origins
    /// of all ancestors.
    pub absolute: Bounds,
}

/// Open level of a [`Walk`]: remaining siblings, their parent and its
/// absolute origin.
type Level<'a> = (std::slice::Iter<'a, Element>, Option<&'a str>, (f64, f64));

/// Depth-first iterator over the element tree in draw order.
pub struct Walk<'a> {
    stack: Vec<Level<'a>>,
}

impl<'a> Iterator for Walk<'a> {
    type Item = Node<'a>;

    fn next(&mut self) -> Option<Node<'a>> {
        loop {
            let depth = self.stack.len().checked_sub(1)?;
            let (iter, parent, (ox, oy)) = self.stack.last_mut()?;
            let (parent, ox, oy) = (*parent, *ox, *oy);
            let Some(e) = iter.next() else {
                self.stack.pop();
                continue;
            };
            let absolute = Bounds {
                x: ox + e.bounds.x,
                y: oy + e.bounds.y,
                ..e.bounds
            };
            self.stack
                .push((e.children.iter(), Some(&e.id), (absolute.x, absolute.y)));
            return Some(Node {
                element: e,
                depth,
                parent,
                absolute,
            });
        }
    }
}

/// Position of an element in the tree: its parent frame and its index
/// among the parent's children (or the top-level elements).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Location {
    /// Id of the parent frame, `None` at the top level.
    pub parent: Option<String>,
    pub index: usize,
}

fn find<'a>(list: &'a [Element], id: &str) -> Option<&'a Element> {
    list.iter().find_map(|e| {
        if e.id == id {
            Some(e)
        } else {
            find(&e.children, id)
        }
    })
}

fn find_mut<'a>(list: &'a mut [Element], id: &str) -> Option<&'a mut Element> {
    for e in list {
        if e.id == id {
            return Some(e);
        }
        if let Some(found) = find_mut(&mut e.children, id) {
            return Some(found);
        }
    }
    None
}

fn locate(list: &[Element], parent: Option<&str>, id: &str) -> Option<Location> {
    for (index, e) in list.iter().enumerate() {
        if e.id == id {
            return Some(Location {
                parent: parent.map(str::to_owned),
                index,
            });
        }
        if let Some(loc) = locate(&e.children, Some(&e.id), id) {
            return Some(loc);
        }
    }
    None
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

/// Returns `<prefix>-<n>` with `n` one above the highest in `ids` for that
/// prefix.
fn next_id<'a>(ids: impl Iterator<Item = &'a str>, prefix: &str) -> String {
    let max = ids
        .filter_map(|id| {
            id.strip_prefix(prefix)?
                .strip_prefix('-')?
                .parse::<u64>()
                .ok()
        })
        .max()
        .unwrap_or(0);
    format!("{prefix}-{}", max + 1)
}

/// Generates ids like [`Template::next_element_id`], also above the ids it
/// generated before.
pub(crate) struct IdAllocator {
    pub taken: Vec<String>,
}

impl IdAllocator {
    pub fn new(t: &Template) -> Self {
        Self {
            taken: t.walk().map(|n| n.element.id.clone()).collect(),
        }
    }

    pub fn next(&mut self, kind: &ElementKind) -> String {
        let id = next_id(self.taken.iter().map(String::as_str), kind.type_name());
        self.taken.push(id.clone());
        id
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

    /// Returns every element of the tree, depth-first in draw order, with
    /// depth, parent and absolute bounds.
    pub fn walk(&self) -> Walk<'_> {
        Walk {
            stack: vec![(self.elements.iter(), None, (0.0, 0.0))],
        }
    }

    /// Calls `f` on every element of the tree, depth-first in draw order.
    pub fn for_each_element_mut(&mut self, mut f: impl FnMut(&mut Element)) {
        for e in &mut self.elements {
            e.for_each_mut(&mut f);
        }
    }

    /// Returns the element with the given id anywhere in the tree.
    pub fn element(&self, id: &str) -> Option<&Element> {
        find(&self.elements, id)
    }

    /// Returns the element with the given id anywhere in the tree, mutably.
    pub fn element_mut(&mut self, id: &str) -> Option<&mut Element> {
        find_mut(&mut self.elements, id)
    }

    /// Returns the parent frame and sibling index of the element with the
    /// given id.
    pub fn location(&self, id: &str) -> Result<Location, ModelError> {
        locate(&self.elements, None, id).ok_or_else(|| ModelError::UnknownElement(id.to_owned()))
    }

    /// Returns the parent frame of the element with the given id, `None`
    /// for a top-level element.
    pub fn parent_of(&self, id: &str) -> Result<Option<&Element>, ModelError> {
        Ok(match self.location(id)?.parent {
            Some(p) => self.element(&p),
            None => None,
        })
    }

    /// Returns the index of the element with the given id among its
    /// siblings: its z-index within the parent.
    pub fn element_index(&self, id: &str) -> Result<usize, ModelError> {
        Ok(self.location(id)?.index)
    }

    /// Returns the children of frame `parent`, or the top-level elements
    /// for `None`.
    pub fn siblings(&self, parent: Option<&str>) -> Result<&Vec<Element>, ModelError> {
        match parent {
            None => Ok(&self.elements),
            Some(p) => {
                let e = self
                    .element(p)
                    .ok_or_else(|| ModelError::UnknownElement(p.to_owned()))?;
                if !e.is_frame() {
                    return Err(ModelError::NotAFrame(p.to_owned()));
                }
                Ok(&e.children)
            }
        }
    }

    /// Returns the children of frame `parent`, or the top-level elements
    /// for `None`, mutably.
    pub fn siblings_mut(&mut self, parent: Option<&str>) -> Result<&mut Vec<Element>, ModelError> {
        match parent {
            None => Ok(&mut self.elements),
            Some(p) => {
                let e = self
                    .element_mut(p)
                    .ok_or_else(|| ModelError::UnknownElement(p.to_owned()))?;
                if !e.is_frame() {
                    return Err(ModelError::NotAFrame(p.to_owned()));
                }
                Ok(&mut e.children)
            }
        }
    }

    /// Returns the bounds of the element with the given id in label
    /// coordinates.
    pub fn absolute_bounds(&self, id: &str) -> Option<Bounds> {
        self.walk().find(|n| n.element.id == id).map(|n| n.absolute)
    }

    /// Returns the origin in label coordinates that bounds of the children
    /// of `parent` are relative to: (0, 0) for the top level.
    pub fn origin(&self, parent: Option<&str>) -> Result<(f64, f64), ModelError> {
        match parent {
            None => Ok((0.0, 0.0)),
            Some(p) => self
                .absolute_bounds(p)
                .map(|f| (f.x, f.y))
                .ok_or_else(|| ModelError::UnknownElement(p.to_owned())),
        }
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
    /// for that kind anywhere in the tree.
    pub fn next_element_id(&self, kind: &ElementKind) -> String {
        next_id(self.walk().map(|n| n.element.id.as_str()), kind.type_name())
    }

    /// Gives every element of `roots` and their descendants a new id like
    /// [`Template::next_element_id`], unique in the template and among
    /// each other, depth-first in order.
    pub fn assign_fresh_ids(&self, roots: &mut [Element]) {
        let mut ids = IdAllocator::new(self);
        for root in roots {
            root.for_each_mut(&mut |e| e.id = ids.next(&e.kind));
        }
    }

    /// Returns the far edge of the rightmost top-level element in mm, 0
    /// without elements. Children are expected inside their frames' bounds.
    pub fn content_extent_mm(&self) -> f64 {
        self.elements
            .iter()
            .map(|e| e.bounds.right())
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
    use crate::element::FrameProps;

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
        let kind = ElementKind::Frame(FrameProps::default());
        assert_eq!(t.next_element_id(&kind), "frame-1");
        t.elements.push(Element::new(
            "frame-7",
            Bounds::new(1.0, 0.0, 10.0, 5.0),
            kind.clone(),
        ));
        assert_eq!(t.next_element_id(&kind), "frame-8");
        assert_eq!(t.label_length_mm(), 15.0);
        t.length = LabelLength::Auto { min_mm: 30.0 };
        assert_eq!(t.label_length_mm(), 30.0);
    }
}
