//! Placement of elements in their parent: free (a stored position) or by
//! the parent's auto layout, with one size rule per axis.
//!
//! The parent's arrangement decides the placement type: the top level and
//! frames without `layout` hold [`FreeChild`]ren, frames with `layout` hold
//! [`AutoChild`]ren. Both serialize as the flat element object
//! `{id, name, position, size, kind}`; `position` is present exactly for
//! free children.

use std::ops::{Add, Sub};

use schemars::JsonSchema;
use serde::ser::SerializeStruct;
use serde::{Deserialize, Serialize, Serializer};
use serde_json::{Map, Value};

use crate::element::{ElementKind, Node};
use crate::error::ModelError;
use crate::number_or::{NumberOr, number_or_schema};

/// Point in mm: `x` along the tape, `y` across it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Point {
    pub x: f64,
    pub y: f64,
}

impl Point {
    /// Returns the point `(x, y)`.
    pub fn new(x: f64, y: f64) -> Self {
        Self { x, y }
    }

    /// Returns whether both coordinates are finite.
    pub fn is_finite(&self) -> bool {
        self.x.is_finite() && self.y.is_finite()
    }
}

impl Add for Point {
    type Output = Point;

    fn add(self, o: Point) -> Point {
        Point::new(self.x + o.x, self.y + o.y)
    }
}

impl Sub for Point {
    type Output = Point;

    fn sub(self, o: Point) -> Point {
        Point::new(self.x - o.x, self.y - o.y)
    }
}

/// Resolved box of an element in mm, as layout computes it. Not stored in
/// templates; renderer, editors and MCP report it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Bounds {
    pub x: f64,
    pub y: f64,
    pub width: f64,
    pub height: f64,
}

impl Bounds {
    /// Returns the box at `(x, y)` of the given size.
    pub fn new(x: f64, y: f64, width: f64, height: f64) -> Self {
        Self {
            x,
            y,
            width,
            height,
        }
    }

    /// Returns the top-left corner.
    pub fn position(&self) -> Point {
        Point::new(self.x, self.y)
    }

    /// Returns the right edge (x + width).
    pub fn right(&self) -> f64 {
        self.x + self.width
    }

    /// Returns the bottom edge (y + height).
    pub fn bottom(&self) -> f64 {
        self.y + self.height
    }

    /// Returns the extent along `axis`.
    pub fn extent(&self, axis: Axis) -> f64 {
        match axis {
            Axis::X => self.width,
            Axis::Y => self.height,
        }
    }
}

/// Axis of the label: `X` along the tape (width), `Y` across it (height).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Axis {
    X,
    Y,
}

impl Axis {
    /// Returns the name of the size on this axis: `width` or `height`.
    pub fn size_name(self) -> &'static str {
        match self {
            Axis::X => "width",
            Axis::Y => "height",
        }
    }
}

/// One size rule per axis.
#[derive(Debug, Clone, Copy, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Size<R> {
    /// Rule of the width (x, along the tape).
    pub width: R,
    /// Rule of the height (y, across the tape).
    pub height: R,
}

impl<R: Copy> Size<R> {
    /// Returns the same rule on both axes.
    pub fn both(rule: R) -> Self {
        Self {
            width: rule,
            height: rule,
        }
    }

    /// Returns the rule of `axis`.
    pub fn get(&self, axis: Axis) -> R {
        match axis {
            Axis::X => self.width,
            Axis::Y => self.height,
        }
    }

    /// Returns the rule of `axis`, mutably.
    pub fn get_mut(&mut self, axis: Axis) -> &mut R {
        match axis {
            Axis::X => &mut self.width,
            Axis::Y => &mut self.height,
        }
    }

    /// Applies `f` to both rules.
    pub fn map<S>(self, mut f: impl FnMut(R) -> S) -> Size<S> {
        Size {
            width: f(self.width),
            height: f(self.height),
        }
    }
}

impl Size<FreeRule> {
    /// Returns fixed rules of the given width and height.
    pub fn fixed(width: f64, height: f64) -> Self {
        Self {
            width: FreeRule::Fixed(width),
            height: FreeRule::Fixed(height),
        }
    }
}

impl Size<SizeRule> {
    /// Returns fixed rules of the given width and height.
    pub fn fixed(width: f64, height: f64) -> Self {
        Self {
            width: SizeRule::Fixed(width),
            height: SizeRule::Fixed(height),
        }
    }

    /// Returns the rules for a free parent, which has no space to fill.
    pub fn to_free(self) -> Option<Size<FreeRule>> {
        Some(Size {
            width: self.width.to_free()?,
            height: self.height.to_free()?,
        })
    }
}

impl From<Size<FreeRule>> for Size<SizeRule> {
    fn from(s: Size<FreeRule>) -> Self {
        s.map(SizeRule::from)
    }
}

/// Lower and upper limit of a resolved size in mm; absent: no limit.
#[derive(Debug, Clone, Copy, Default, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Limits {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min: Option<f64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max: Option<f64>,
}

impl Limits {
    /// Returns the limits present.
    pub fn values(&self) -> impl Iterator<Item = f64> {
        [self.min, self.max].into_iter().flatten()
    }

    fn scale(&mut self, s: f64) {
        for v in [&mut self.min, &mut self.max].into_iter().flatten() {
            *v *= s;
        }
    }
}

/// Size rule of one axis in an auto-layout frame; also the common view of
/// any rule.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum SizeRule {
    /// Fixed size in mm.
    Fixed(f64),
    /// Natural size of the content within the limits.
    Hug(Limits),
    /// Space of the auto-layout parent within the limits.
    Fill(Limits),
}

/// Size rule of one axis in a free parent, which has no space to fill.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum FreeRule {
    /// Fixed size in mm.
    Fixed(f64),
    /// Natural size of the content within the limits.
    Hug(Limits),
}

impl SizeRule {
    /// Returns hug without limits.
    pub fn hug() -> Self {
        SizeRule::Hug(Limits::default())
    }

    /// Returns fill without limits.
    pub fn fill() -> Self {
        SizeRule::Fill(Limits::default())
    }

    /// Returns the rule for a free parent; `None` for fill.
    pub fn to_free(self) -> Option<FreeRule> {
        match self {
            SizeRule::Fixed(v) => Some(FreeRule::Fixed(v)),
            SizeRule::Hug(l) => Some(FreeRule::Hug(l)),
            SizeRule::Fill(_) => None,
        }
    }

    /// Returns the limits of hug and fill, `None` for fixed.
    pub fn limits(&self) -> Option<Limits> {
        match *self {
            SizeRule::Fixed(_) => None,
            SizeRule::Hug(l) | SizeRule::Fill(l) => Some(l),
        }
    }

    /// Returns the numbers of the rule: the fixed size or the limits.
    pub fn values(&self) -> Vec<f64> {
        match self {
            SizeRule::Fixed(v) => vec![*v],
            SizeRule::Hug(l) | SizeRule::Fill(l) => l.values().collect(),
        }
    }

    /// Scales the fixed size or the limits by `s`.
    pub fn scale(&mut self, s: f64) {
        match self {
            SizeRule::Fixed(v) => *v *= s,
            SizeRule::Hug(l) | SizeRule::Fill(l) => l.scale(s),
        }
    }
}

impl FreeRule {
    /// Returns hug without limits.
    pub fn hug() -> Self {
        FreeRule::Hug(Limits::default())
    }

    /// Scales the fixed size or the limits by `s`.
    pub fn scale(&mut self, s: f64) {
        match self {
            FreeRule::Fixed(v) => *v *= s,
            FreeRule::Hug(l) => l.scale(s),
        }
    }
}

impl From<FreeRule> for SizeRule {
    fn from(r: FreeRule) -> Self {
        match r {
            FreeRule::Fixed(v) => SizeRule::Fixed(v),
            FreeRule::Hug(l) => SizeRule::Hug(l),
        }
    }
}

/// Object form of a size rule.
#[derive(Debug, Clone, Copy, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
enum SizeMode {
    /// Natural size of the content: text with a fixed font size, QR codes
    /// with a fixed module size, frames with children. Other elements act
    /// as fixed at `min`, or 0.
    Hug {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        min: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max: Option<f64>,
    },
    /// Space of the auto-layout parent: along its direction the space left,
    /// shared among the fill children; across it the parent's inner size.
    /// Only in frames with `layout`.
    Fill {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        min: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max: Option<f64>,
    },
}

/// Object form of a size rule in a free parent. Schema only: the
/// `skip_serializing_if` conditions mirror `SizeMode`, which serializes.
#[derive(JsonSchema)]
#[serde(tag = "mode", rename_all = "snake_case", deny_unknown_fields)]
#[allow(dead_code)]
enum FreeSizeMode {
    /// Natural size of the content: text with a fixed font size, QR codes
    /// with a fixed module size, frames with children. Other elements act
    /// as fixed at `min`, or 0.
    Hug {
        #[serde(default, skip_serializing_if = "Option::is_none")]
        min: Option<f64>,
        #[serde(default, skip_serializing_if = "Option::is_none")]
        max: Option<f64>,
    },
}

type SizeRepr = NumberOr<f64, SizeMode>;

impl From<SizeRule> for SizeRepr {
    fn from(r: SizeRule) -> Self {
        match r {
            SizeRule::Fixed(v) => NumberOr::Number(v),
            SizeRule::Hug(Limits { min, max }) => NumberOr::Object(SizeMode::Hug { min, max }),
            SizeRule::Fill(Limits { min, max }) => NumberOr::Object(SizeMode::Fill { min, max }),
        }
    }
}

impl From<SizeRepr> for SizeRule {
    fn from(r: SizeRepr) -> Self {
        match r {
            NumberOr::Number(v) => SizeRule::Fixed(v),
            NumberOr::Object(SizeMode::Hug { min, max }) => SizeRule::Hug(Limits { min, max }),
            NumberOr::Object(SizeMode::Fill { min, max }) => SizeRule::Fill(Limits { min, max }),
        }
    }
}

impl From<FreeRule> for SizeRepr {
    fn from(r: FreeRule) -> Self {
        SizeRule::from(r).into()
    }
}

impl TryFrom<SizeRepr> for FreeRule {
    type Error = &'static str;

    fn try_from(r: SizeRepr) -> Result<Self, Self::Error> {
        SizeRule::from(r)
            .to_free()
            .ok_or("invalid size mode `fill` outside auto-layout frame")
    }
}

impl Serialize for SizeRule {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        SizeRepr::from(*self).serialize(s)
    }
}

impl<'de> Deserialize<'de> for SizeRule {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        SizeRepr::deserialize(d).map(SizeRule::from)
    }
}

impl Serialize for FreeRule {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        SizeRepr::from(*self).serialize(s)
    }
}

impl<'de> Deserialize<'de> for FreeRule {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        FreeRule::try_from(SizeRepr::deserialize(d)?).map_err(serde::de::Error::custom)
    }
}

number_or_schema!(
    SizeRule,
    SizeRepr,
    "Size rule: a number is a fixed size in mm; `{\"mode\": \"hug\"}` the content's natural size; `{\"mode\": \"fill\"}` the space of the auto-layout parent. `min` and `max` limit hug and fill."
);
number_or_schema!(
    FreeRule,
    NumberOr<f64, FreeSizeMode>,
    "Size rule in a free parent: a number is a fixed size in mm; `{\"mode\": \"hug\"}` the content's natural size, limited by `min` and `max`."
);

/// Element placed freely: at the top level or in a frame without `layout`.
#[derive(Debug, Clone, PartialEq)]
pub struct FreeChild {
    /// Top-left corner relative to the parent's top-left corner.
    pub position: Point,
    pub size: Size<FreeRule>,
    pub node: Node,
}

/// Element placed by the auto layout of its parent frame.
#[derive(Debug, Clone, PartialEq)]
pub struct AutoChild {
    pub size: Size<SizeRule>,
    pub node: Node,
}

/// Element object of a free parent, as in the file. Only Deserialize and the
/// schema derive from it; `skip_serializing_if` mirrors what
/// `serialize_element` omits, because output schemas follow the serialize
/// contract.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename = "FreeChild")]
struct FreeChildRepr {
    /// Unique id in the whole tree, prefixed by kind (`text-1`).
    id: String,
    /// Display name for the outline.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    /// Top-left corner in mm, relative to the parent's top-left corner.
    position: Point,
    size: Size<FreeRule>,
    kind: ElementKind,
}

/// Element object of an auto-layout frame, as in the file: without
/// `position`, which the layout computes.
#[derive(Deserialize, JsonSchema)]
#[serde(deny_unknown_fields, rename = "AutoChild")]
struct AutoChildRepr {
    /// Unique id in the whole tree, prefixed by kind (`text-1`).
    id: String,
    /// Display name for the outline.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    name: Option<String>,
    size: Size<SizeRule>,
    kind: ElementKind,
}

impl From<FreeChildRepr> for FreeChild {
    fn from(r: FreeChildRepr) -> Self {
        Self {
            position: r.position,
            size: r.size,
            node: Node {
                id: r.id,
                name: r.name,
                kind: r.kind,
            },
        }
    }
}

impl From<AutoChildRepr> for AutoChild {
    fn from(r: AutoChildRepr) -> Self {
        Self {
            size: r.size,
            node: Node {
                id: r.id,
                name: r.name,
                kind: r.kind,
            },
        }
    }
}

fn serialize_element<S: Serializer>(
    s: S,
    node: &Node,
    position: Option<&Point>,
    size: &impl Serialize,
) -> Result<S::Ok, S::Error> {
    let mut st = s.serialize_struct("Element", 5)?;
    st.serialize_field("id", &node.id)?;
    match &node.name {
        Some(name) => st.serialize_field("name", name)?,
        None => st.skip_field("name")?,
    }
    match position {
        Some(p) => st.serialize_field("position", p)?,
        None => st.skip_field("position")?,
    }
    st.serialize_field("size", size)?;
    st.serialize_field("kind", &node.kind)?;
    st.end()
}

impl Serialize for FreeChild {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        serialize_element(s, &self.node, Some(&self.position), &self.size)
    }
}

impl Serialize for AutoChild {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        serialize_element(s, &self.node, None, &self.size)
    }
}

impl<'de> Deserialize<'de> for FreeChild {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        FreeChildRepr::deserialize(d).map(FreeChild::from)
    }
}

impl<'de> Deserialize<'de> for AutoChild {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        AutoChildRepr::deserialize(d).map(AutoChild::from)
    }
}

impl JsonSchema for FreeChild {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        FreeChildRepr::schema_name()
    }

    fn json_schema(g: &mut schemars::SchemaGenerator) -> schemars::Schema {
        FreeChildRepr::json_schema(g)
    }
}

impl JsonSchema for AutoChild {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        AutoChildRepr::schema_name()
    }

    fn json_schema(g: &mut schemars::SchemaGenerator) -> schemars::Schema {
        AutoChildRepr::json_schema(g)
    }
}

/// Element with its placement, detached from a parent: free (with
/// `position`) or auto-placed (without).
#[derive(Debug, Clone, PartialEq)]
pub enum Element {
    Free(FreeChild),
    Auto(AutoChild),
}

impl Serialize for Element {
    fn serialize<S: Serializer>(&self, s: S) -> Result<S::Ok, S::Error> {
        match self {
            Element::Free(c) => c.serialize(s),
            Element::Auto(c) => c.serialize(s),
        }
    }
}

impl<'de> Deserialize<'de> for Element {
    fn deserialize<D: serde::Deserializer<'de>>(d: D) -> Result<Self, D::Error> {
        // `position` decides the placement, so the object is read whole
        // before the typed parse.
        let map = Map::<String, Value>::deserialize(d)?;
        let free = map.contains_key("position");
        let value = Value::Object(map);
        let parsed = if free {
            FreeChild::deserialize(value).map(Element::Free)
        } else {
            AutoChild::deserialize(value).map(Element::Auto)
        };
        parsed.map_err(serde::de::Error::custom)
    }
}

impl JsonSchema for Element {
    fn schema_name() -> std::borrow::Cow<'static, str> {
        "Element".into()
    }

    fn json_schema(g: &mut schemars::SchemaGenerator) -> schemars::Schema {
        schemars::json_schema!({
            "description": "Element object: with `position` in a free parent (the top level or a frame without `layout`), without it in a frame with `layout`.",
            "anyOf": [g.subschema_for::<FreeChild>(), g.subschema_for::<AutoChild>()]
        })
    }
}

impl Element {
    /// Returns a borrowed view.
    pub fn as_ref(&self) -> ElementRef<'_> {
        match self {
            Element::Free(c) => ElementRef::Free(c),
            Element::Auto(c) => ElementRef::Auto(c),
        }
    }

    pub fn node(&self) -> &Node {
        match self {
            Element::Free(c) => &c.node,
            Element::Auto(c) => &c.node,
        }
    }

    pub fn node_mut(&mut self) -> &mut Node {
        match self {
            Element::Free(c) => &mut c.node,
            Element::Auto(c) => &mut c.node,
        }
    }

    /// Returns the node without its placement.
    pub fn into_node(self) -> Node {
        match self {
            Element::Free(c) => c.node,
            Element::Auto(c) => c.node,
        }
    }

    pub fn id(&self) -> &str {
        &self.node().id
    }
}

/// Borrowed element with its placement, for walking the tree.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ElementRef<'a> {
    Free(&'a FreeChild),
    Auto(&'a AutoChild),
}

impl<'a> ElementRef<'a> {
    pub fn node(self) -> &'a Node {
        match self {
            ElementRef::Free(c) => &c.node,
            ElementRef::Auto(c) => &c.node,
        }
    }

    pub fn id(self) -> &'a str {
        &self.node().id
    }

    pub fn name(self) -> Option<&'a str> {
        self.node().name.as_deref()
    }

    pub fn kind(self) -> &'a ElementKind {
        &self.node().kind
    }

    /// Returns the stored position relative to the parent, `None` when the
    /// parent's auto layout places the element.
    pub fn position(self) -> Option<Point> {
        match self {
            ElementRef::Free(c) => Some(c.position),
            ElementRef::Auto(_) => None,
        }
    }

    /// Returns the size rules in the common form.
    pub fn size(self) -> Size<SizeRule> {
        match self {
            ElementRef::Free(c) => c.size.into(),
            ElementRef::Auto(c) => c.size,
        }
    }

    /// Returns the size rule of `axis`.
    pub fn size_rule(self, axis: Axis) -> SizeRule {
        self.size().get(axis)
    }

    /// Returns the size on `axis` that holds without layout: a fixed size,
    /// or the `min` (else 0) of hug on an element without natural size.
    /// `None` when hug or fill takes the size from the layout.
    pub fn known_size(self, axis: Axis) -> Option<f64> {
        match self.size_rule(axis) {
            SizeRule::Fixed(v) => Some(v),
            SizeRule::Hug(l) if !self.node().has_natural_size() => Some(l.min.unwrap_or(0.0)),
            SizeRule::Hug(_) | SizeRule::Fill(_) => None,
        }
    }

    /// Returns the children; empty for elements other than frames.
    pub fn children(self) -> Elements<'a> {
        self.kind().children()
    }

    /// Returns an owned copy.
    pub fn to_element(self) -> Element {
        match self {
            ElementRef::Free(c) => Element::Free(c.clone()),
            ElementRef::Auto(c) => Element::Auto(c.clone()),
        }
    }
}

/// Children of one parent: free or auto-placed.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Elements<'a> {
    Free(&'a [FreeChild]),
    Auto(&'a [AutoChild]),
}

impl<'a> Elements<'a> {
    /// Returns the empty list.
    pub fn empty() -> Self {
        Elements::Free(&[])
    }

    pub fn len(self) -> usize {
        match self {
            Elements::Free(v) => v.len(),
            Elements::Auto(v) => v.len(),
        }
    }

    pub fn is_empty(self) -> bool {
        self.len() == 0
    }

    /// Returns whether the parent places its children by auto layout.
    pub fn is_auto(self) -> bool {
        matches!(self, Elements::Auto(_))
    }

    pub fn get(self, index: usize) -> Option<ElementRef<'a>> {
        match self {
            Elements::Free(v) => v.get(index).map(ElementRef::Free),
            Elements::Auto(v) => v.get(index).map(ElementRef::Auto),
        }
    }

    pub fn iter(self) -> ElementsIter<'a> {
        match self {
            Elements::Free(v) => ElementsIter::Free(v.iter()),
            Elements::Auto(v) => ElementsIter::Auto(v.iter()),
        }
    }

    /// Returns the index of the child with the given id.
    pub fn position_of(self, id: &str) -> Option<usize> {
        self.iter().position(|e| e.id() == id)
    }
}

impl<'a> IntoIterator for Elements<'a> {
    type Item = ElementRef<'a>;
    type IntoIter = ElementsIter<'a>;

    fn into_iter(self) -> ElementsIter<'a> {
        self.iter()
    }
}

/// Iterator over [`Elements`].
#[derive(Debug, Clone)]
pub enum ElementsIter<'a> {
    Free(std::slice::Iter<'a, FreeChild>),
    Auto(std::slice::Iter<'a, AutoChild>),
}

impl<'a> Iterator for ElementsIter<'a> {
    type Item = ElementRef<'a>;

    fn next(&mut self) -> Option<ElementRef<'a>> {
        match self {
            ElementsIter::Free(i) => i.next().map(ElementRef::Free),
            ElementsIter::Auto(i) => i.next().map(ElementRef::Auto),
        }
    }
}

/// Children of one parent, mutably.
pub(crate) enum ElementsMut<'a> {
    Free(&'a mut Vec<FreeChild>),
    Auto(&'a mut Vec<AutoChild>),
}

impl ElementsMut<'_> {
    pub fn len(&self) -> usize {
        match self {
            ElementsMut::Free(v) => v.len(),
            ElementsMut::Auto(v) => v.len(),
        }
    }

    pub fn remove(&mut self, index: usize) -> Element {
        match self {
            ElementsMut::Free(v) => Element::Free(v.remove(index)),
            ElementsMut::Auto(v) => Element::Auto(v.remove(index)),
        }
    }

    /// Inserts `e` at `index`. Fails when the placement does not suit the
    /// parent: a position in an auto-layout frame, none in a free parent.
    pub fn insert(&mut self, index: usize, e: Element) -> Result<(), ModelError> {
        match (self, e) {
            (ElementsMut::Free(v), Element::Free(c)) => v.insert(index, c),
            (ElementsMut::Auto(v), Element::Auto(c)) => v.insert(index, c),
            (ElementsMut::Free(_), Element::Auto(c)) => {
                return Err(ModelError::MissingPosition(c.node.id));
            }
            (ElementsMut::Auto(_), Element::Free(c)) => {
                return Err(ModelError::AutoPlaced(c.node.id));
            }
        }
        Ok(())
    }

    /// Moves the child at `from` to `to`.
    pub fn move_item(&mut self, from: usize, to: usize) {
        match self {
            ElementsMut::Free(v) => {
                let e = v.remove(from);
                v.insert(to, e);
            }
            ElementsMut::Auto(v) => {
                let e = v.remove(from);
                v.insert(to, e);
            }
        }
    }
}
