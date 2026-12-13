use schemars::JsonSchema;
use serde::{Deserialize, Serialize};

use crate::element::{ElementKind, Node};
use crate::error::ModelError;
use crate::media::{Media, System};
use crate::placement::{Axis, ElementRef, Elements, ElementsIter, ElementsMut, FreeChild, Point};
use crate::profile::{DeviceProfile, device_profiles, reference_profile};

/// Label design: target media, layout and the fields it takes as input.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Template {
    /// Display name.
    pub name: String,
    #[serde(default)]
    pub description: String,
    pub media: Media,
    /// Inputs that `{{ name }}` placeholders refer to.
    #[serde(default)]
    pub fields: Vec<Field>,
    /// Top-level elements in draw order: later elements draw on top.
    #[serde(default)]
    pub elements: Vec<FreeChild>,
}

/// Element of the tree as visited by [`Template::walk`].
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WalkEntry<'a> {
    pub element: ElementRef<'a>,
    /// Nesting depth, 0 for top-level elements.
    pub depth: usize,
    /// Id of the parent frame, `None` at the top level.
    pub parent: Option<&'a str>,
    /// Position in label coordinates when the element and all its ancestors
    /// are placed freely; `None` below an auto-layout frame, where only the
    /// layout knows it.
    pub absolute: Option<Point>,
}

/// Open level of a [`Walk`]: remaining siblings, their parent and its
/// absolute position.
type Level<'a> = (ElementsIter<'a>, Option<&'a str>, Option<Point>);

/// Depth-first iterator over the element tree in draw order.
pub struct Walk<'a> {
    stack: Vec<Level<'a>>,
}

impl<'a> Iterator for Walk<'a> {
    type Item = WalkEntry<'a>;

    fn next(&mut self) -> Option<WalkEntry<'a>> {
        loop {
            let depth = self.stack.len().checked_sub(1)?;
            let (iter, parent, origin) = self.stack.last_mut()?;
            let (parent, origin) = (*parent, *origin);
            let Some(e) = iter.next() else {
                self.stack.pop();
                continue;
            };
            let absolute = match (origin, e.position()) {
                (Some(o), Some(p)) => Some(o + p),
                _ => None,
            };
            self.stack
                .push((e.children().iter(), Some(e.id()), absolute));
            return Some(WalkEntry {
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

fn locate(list: Elements<'_>, parent: Option<&str>, id: &str) -> Option<Location> {
    for (index, e) in list.iter().enumerate() {
        if e.id() == id {
            return Some(Location {
                parent: parent.map(str::to_owned),
                index,
            });
        }
        if let Some(loc) = locate(e.children(), Some(e.id()), id) {
            return Some(loc);
        }
    }
    None
}

fn find_mut<'a>(node: &'a mut Node, id: &str) -> Option<&'a mut Node> {
    if node.id == id {
        return Some(node);
    }
    let ElementKind::Frame(f) = &mut node.kind else {
        return None;
    };
    match &mut f.arrangement {
        crate::element::Arrangement::Free { children } => {
            children.iter_mut().find_map(|c| find_mut(&mut c.node, id))
        }
        crate::element::Arrangement::Auto { children, .. } => {
            children.iter_mut().find_map(|c| find_mut(&mut c.node, id))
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
    /// Label in input forms.
    #[serde(default)]
    pub label: String,
    /// Help text.
    #[serde(default)]
    pub description: String,
    #[serde(default)]
    pub when_missing: WhenMissing,
}

/// Value of a field when a data row has none.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum WhenMissing {
    /// Empty text.
    #[default]
    Empty,
    /// The row fails to bind.
    Required,
    /// This text; previews use it as well.
    Default(String),
}

impl Field {
    /// Returns a required field without label or description.
    pub fn new(name: impl Into<String>) -> Self {
        Self {
            name: name.into(),
            label: String::new(),
            description: String::new(),
            when_missing: WhenMissing::Required,
        }
    }

    /// Returns the default text, if any.
    pub fn default_value(&self) -> Option<&str> {
        match &self.when_missing {
            WhenMissing::Default(v) => Some(v),
            WhenMissing::Empty | WhenMissing::Required => None,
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
            taken: t.walk().map(|n| n.element.id().to_owned()).collect(),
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
    /// Returns an empty template for `media`.
    pub fn new(name: impl Into<String>, media: Media) -> Self {
        Self {
            name: name.into(),
            description: String::new(),
            media,
            fields: Vec::new(),
            elements: Vec::new(),
        }
    }

    /// Returns the profile the template is validated, previewed and
    /// converted against: for `brother_ptouch` tape [`reference_profile`]
    /// of its cassette and resolution, else the first profile of the
    /// media's resolution, so validation reports the unsupported size or
    /// media. `None` for a resolution no profile has.
    pub fn reference_profile(&self) -> Option<DeviceProfile> {
        let resolution = self.media.resolution();
        let brother = self
            .media
            .as_tape()
            .filter(|t| matches!(t.common.system, Some(System::BrotherPtouch { .. })));
        brother
            .and_then(|t| reference_profile(&t.cassette(), resolution))
            .or_else(|| {
                device_profiles()
                    .into_iter()
                    .find(|p| p.dpi() == resolution)
            })
    }

    /// Returns the top-level elements.
    pub fn top_level(&self) -> Elements<'_> {
        Elements::Free(&self.elements)
    }

    /// Returns every element of the tree, depth-first in draw order, with
    /// depth, parent and, for freely placed chains, absolute position.
    pub fn walk(&self) -> Walk<'_> {
        Walk {
            stack: vec![(self.top_level().iter(), None, Some(Point::default()))],
        }
    }

    /// Calls `f` on every node of the tree, depth-first in draw order.
    pub fn for_each_node_mut(&mut self, mut f: impl FnMut(&mut Node)) {
        for e in &mut self.elements {
            e.node.for_each_mut(&mut f);
        }
    }

    /// Returns the element with the given id anywhere in the tree.
    pub fn element(&self, id: &str) -> Option<ElementRef<'_>> {
        self.walk().map(|n| n.element).find(|e| e.id() == id)
    }

    /// Returns the node with the given id anywhere in the tree.
    pub fn node(&self, id: &str) -> Option<&Node> {
        self.element(id).map(ElementRef::node)
    }

    /// Returns the node with the given id anywhere in the tree, mutably.
    pub fn node_mut(&mut self, id: &str) -> Option<&mut Node> {
        self.elements
            .iter_mut()
            .find_map(|e| find_mut(&mut e.node, id))
    }

    /// Returns the parent frame and sibling index of the element with the
    /// given id.
    pub fn location(&self, id: &str) -> Result<Location, ModelError> {
        locate(self.top_level(), None, id).ok_or_else(|| ModelError::UnknownElement(id.to_owned()))
    }

    /// Returns the parent frame of the element with the given id, `None`
    /// for a top-level element.
    pub fn parent_of(&self, id: &str) -> Result<Option<&Node>, ModelError> {
        Ok(match self.location(id)?.parent {
            Some(p) => self.node(&p),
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
    pub fn children(&self, parent: Option<&str>) -> Result<Elements<'_>, ModelError> {
        match parent {
            None => Ok(self.top_level()),
            Some(p) => {
                let n = self
                    .node(p)
                    .ok_or_else(|| ModelError::UnknownElement(p.to_owned()))?;
                match &n.kind {
                    ElementKind::Frame(f) => Ok(f.arrangement.children()),
                    _ => Err(ModelError::NotAFrame(p.to_owned())),
                }
            }
        }
    }

    /// Returns the children of frame `parent`, or the top-level elements
    /// for `None`, mutably.
    pub(crate) fn children_mut(
        &mut self,
        parent: Option<&str>,
    ) -> Result<ElementsMut<'_>, ModelError> {
        match parent {
            None => Ok(ElementsMut::Free(&mut self.elements)),
            Some(p) => {
                let n = self
                    .node_mut(p)
                    .ok_or_else(|| ModelError::UnknownElement(p.to_owned()))?;
                match &mut n.kind {
                    ElementKind::Frame(f) => Ok(f.arrangement.children_mut()),
                    _ => Err(ModelError::NotAFrame(p.to_owned())),
                }
            }
        }
    }

    /// Returns the position of the element in label coordinates, when the
    /// element and all its ancestors are placed freely.
    pub fn absolute_position(&self, id: &str) -> Option<Point> {
        self.walk()
            .find(|n| n.element.id() == id)
            .and_then(|n| n.absolute)
    }

    /// Returns the origin in label coordinates that positions of the
    /// children of `parent` are relative to: (0, 0) for the top level.
    /// `None` when an auto layout places `parent` or an ancestor.
    pub fn origin(&self, parent: Option<&str>) -> Result<Option<Point>, ModelError> {
        match parent {
            None => Ok(Some(Point::default())),
            Some(p) => self
                .walk()
                .find(|n| n.element.id() == p)
                .map(|n| n.absolute)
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
        next_id(self.walk().map(|n| n.element.id()), kind.type_name())
    }

    /// Gives every node of `roots` and their descendants a new id like
    /// [`Template::next_element_id`], unique in the template and among
    /// each other, depth-first in order.
    pub fn assign_fresh_ids<'a>(&self, roots: impl IntoIterator<Item = &'a mut Node>) {
        let mut ids = IdAllocator::new(self);
        for root in roots {
            root.for_each_mut(&mut |n| n.id = ids.next(&n.kind));
        }
    }

    /// Returns the far edge of the top-level element reaching furthest
    /// along the feed in mm, 0 without elements. `None` when a top-level
    /// size along the feed depends on layout (hug with natural size); the
    /// renderer resolves those.
    pub fn content_extent(&self) -> Option<f64> {
        let axis = self.media.feed_axis();
        self.top_level().iter().try_fold(0.0, |acc: f64, e| {
            let start = e.position().map_or(0.0, |p| match axis {
                Axis::X => p.x,
                Axis::Y => p.y,
            });
            Some(acc.max(start + e.known_size(axis)?))
        })
    }

    /// Returns the label length for content of `extent` mm along the feed,
    /// margins included ([`Media::length_for`]).
    pub fn label_length_for(&self, extent: f64) -> f64 {
        self.media.length_for(extent)
    }

    /// Returns the total label length along the feed in mm, margins
    /// included; `None` for an auto length whose content extent depends on
    /// layout.
    pub fn label_length(&self) -> Option<f64> {
        self.media
            .fixed_length()
            .or_else(|| self.content_extent().map(|e| self.label_length_for(e)))
    }

    /// Returns the length available to content along the feed when it does
    /// not depend on the content: [`Media::canvas`] on the feed axis.
    pub fn fixed_content_length(&self) -> Option<f64> {
        self.media.canvas(self.media.feed_axis())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::element::FrameProps;
    use crate::media::LabelLength;
    use crate::placement::{FreeRule, Size};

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
        let mut t = Template::new("t", Media::default());
        let kind = ElementKind::Frame(FrameProps::default());
        assert_eq!(t.next_element_id(&kind), "frame-1");
        t.elements.push(FreeChild {
            position: Point::new(1.0, 0.0),
            size: Size::<FreeRule>::fixed(10.0, 5.0),
            node: Node::new("frame-7", kind.clone()),
        });
        assert_eq!(t.next_element_id(&kind), "frame-8");
        assert_eq!(t.label_length(), Some(15.0));
        t.media.as_tape_mut().unwrap().length = LabelLength::Auto { min: 30.0 };
        assert_eq!(t.label_length(), Some(30.0));
        // An empty frame hugs nothing: it acts as fixed at its minimum.
        t.elements[0].size.width = FreeRule::hug();
        assert_eq!(t.content_extent(), Some(1.0));
    }

    #[test]
    fn length_and_when_missing_forms() {
        for (json, length) in [
            ("54.0", LabelLength::Fixed(54.0)),
            (
                r#"{"mode":"auto","min":20.0}"#,
                LabelLength::Auto { min: 20.0 },
            ),
        ] {
            assert_eq!(serde_json::from_str::<LabelLength>(json).unwrap(), length);
            assert_eq!(serde_json::to_string(&length).unwrap(), json);
        }
        let auto: LabelLength = serde_json::from_str(r#"{"mode":"auto"}"#).unwrap();
        assert_eq!(auto, LabelLength::Auto { min: 0.0 });
        assert!(serde_json::from_str::<LabelLength>(r#"{"mode":"fixed","mm":3}"#).is_err());

        for (json, w) in [
            (r#""empty""#, WhenMissing::Empty),
            (r#""required""#, WhenMissing::Required),
            (r#"{"default":"x"}"#, WhenMissing::Default("x".into())),
        ] {
            assert_eq!(serde_json::from_str::<WhenMissing>(json).unwrap(), w);
            assert_eq!(serde_json::to_string(&w).unwrap(), json);
        }
    }
}
