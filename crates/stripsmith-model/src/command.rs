use std::collections::BTreeSet;

use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::arrange;
use crate::element::{Arrangement, AutoLayout, ElementKind, FrameProps, Node};
use crate::error::ModelError;
use crate::media::{
    DEFAULT_RESOLUTION, LabelLength, Media, System, TapeMedia, brother_printable_size,
};
use crate::placement::{
    AutoChild, Bounds, Element, ElementRef, ElementsMut, FreeChild, FreeRule, Point, Size, SizeRule,
};
use crate::profile::{DeviceProfile, resolutions};
use crate::tape::{Cassette, Material, widths_match};
use crate::template::{Field, IdAllocator, Location, Template, is_valid_field_name};

/// Target z-position of an element among its siblings. The last sibling
/// draws on top.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ZPosition {
    /// On top of all siblings.
    Front,
    /// Below all siblings.
    Back,
    /// At this index among the siblings (0 is the bottom).
    Index(usize),
}

/// Placement of a child that moves into a free parent, where the model
/// cannot compute it: when it leaves an auto-layout frame.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct Placement {
    /// Id of the child.
    pub id: String,
    /// Top-left corner in mm relative to the child's current parent, e.g.
    /// its resolved position.
    pub position: Point,
    /// Size rules in the free parent. Absent: the current rules, which must
    /// not be fill.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub size: Option<Size<FreeRule>>,
}

/// Resolved box of an element relative to its current parent, as the
/// renderer's layout reports it.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ChildBounds {
    /// Id of the element.
    pub id: String,
    pub bounds: Bounds,
}

/// Edit of a template. GUI, CLI and MCP apply the same commands.
///
/// [`Command::apply`] returns the inverse command, which restores the exact
/// prior state; undo stacks store those inverses.
///
/// Elements form a tree: `parent` names a `frame` element, `None` the top
/// level, and `index` counts among that parent's children. A free parent
/// (the top level, a frame without `layout`) stores each child's
/// `position`; an auto-layout frame places its children itself. Positions
/// are relative to the parent's top-left corner.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Command {
    /// Adds an element to `parent` (a frame; absent: the top level).
    /// `position` is required in a free parent and refused in an
    /// auto-layout frame; `fill` sizes need an auto-layout frame. Without
    /// `id`, generates `<type>-<n>`; without `index`, places it on top of
    /// its siblings.
    AddElement {
        kind: ElementKind,
        size: Size<SizeRule>,
        #[serde(default)]
        position: Option<Point>,
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        id: Option<String>,
        #[serde(default)]
        index: Option<usize>,
        #[serde(default)]
        parent: Option<String>,
    },
    /// Inserts an element object with its whole subtree into `parent` (a
    /// frame; absent: the top level); without `index`, on top of its
    /// siblings. The element has `position` exactly when the parent is
    /// free. Every id in the subtree must be new.
    InsertElement {
        #[serde(default)]
        parent: Option<String>,
        #[serde(default)]
        index: Option<usize>,
        element: Element,
    },
    /// Removes an element with its subtree.
    RemoveElement { id: String },
    /// Copies an element with its subtree directly above the original. In
    /// a free parent the copy moves by `dx` and `dy` (mm); an auto-layout
    /// parent refuses an offset. The copy gets `new_id` (absent:
    /// generated), its descendants generated ids.
    DuplicateElement {
        id: String,
        #[serde(default)]
        new_id: Option<String>,
        #[serde(default)]
        dx: f64,
        #[serde(default)]
        dy: f64,
    },
    /// Sets the position of an element in a free parent.
    SetPosition { id: String, position: Point },
    /// Moves an element in a free parent by a delta in mm; its children
    /// move with it.
    MoveElement { id: String, dx: f64, dy: f64 },
    /// Sets the size rules of an element. `fill` needs an auto-layout
    /// parent.
    SetSize { id: String, size: Size<SizeRule> },
    /// Merges `properties` into the element's kind (JSON merge patch, RFC
    /// 7386): given keys change, `null` resets a key to its default. A
    /// different `type` (or `mode` of a nested object) starts from that
    /// variant's defaults. Sets `rotation` and, on a frame with `layout`,
    /// fields of the layout. A frame with children stays a frame, keeps
    /// its children and keeps `layout` present or absent: `set_layout`
    /// switches it.
    UpdateElement {
        id: String,
        properties: Map<String, Value>,
    },
    /// Replaces the element's kind and all its properties. A frame with
    /// children stays a frame with the same children and arrangement.
    ReplaceElementKind { id: String, kind: ElementKind },
    /// Sets the display name of an element (not its id).
    RenameElement {
        id: String,
        #[serde(default)]
        name: Option<String>,
    },
    /// Moves an element in the z-order among its siblings.
    ReorderElement { id: String, position: ZPosition },
    /// Moves an element with its subtree into `parent` (a frame; absent:
    /// the top level) at `index` among the parent's children after the
    /// element left its old place (absent: on top).
    ///
    /// In a free parent, `position` (relative to the new parent) places
    /// the element; absent, the element keeps its place on the label, which
    /// needs its current position and the new parent's to be stored, not
    /// laid out. An auto-layout parent refuses `position`. `size` replaces
    /// the size rules; absent, they stay, and `fill` needs an auto-layout
    /// parent.
    ///
    /// Optional through the workspace (MCP `apply_commands`, the editor):
    /// where the model cannot compute `position`, or the rules hold `fill`,
    /// the workspace computes them from the label laid out for the data row
    /// (`row` of `apply_commands`, else field defaults).
    MoveToParent {
        id: String,
        #[serde(default)]
        parent: Option<String>,
        #[serde(default)]
        index: Option<usize>,
        #[serde(default)]
        position: Option<Point>,
        #[serde(default)]
        size: Option<Size<SizeRule>>,
    },
    /// Switches the arrangement of a frame's children.
    ///
    /// - `layout` on a frame without: the children lose their positions
    ///   and keep their size rules.
    /// - `null` on a frame with layout: each child needs a placement in
    ///   `placements`, its resolved position in the frame and, for `fill`
    ///   axes, a size.
    /// - `layout` on a frame with layout: replaces the whole layout.
    ///   `update_element` merges single layout fields instead.
    ///
    /// `placements` is optional through the workspace (MCP
    /// `apply_commands`, the editor): it computes missing placements from
    /// the label laid out for the data row.
    SetLayout {
        id: String,
        #[serde(default)]
        layout: Option<AutoLayout>,
        #[serde(default)]
        placements: Vec<Placement>,
    },
    /// Wraps sibling elements in a new frame without outline or fill that
    /// hugs them, in their parent at the place of the topmost of them. They
    /// keep their order, sizes and, without `layout`, their position on the
    /// label. With `layout` the frame places them. Without `layout` in an
    /// auto-layout parent, each element needs a placement in `placements`
    /// (its resolved position in the parent); through the workspace (MCP
    /// `apply_commands`, the editor) missing placements are computed from
    /// the label laid out for the data row. Without `id`, generates
    /// `frame-<n>`. The inverse is a `batch` of removals and insertions
    /// that restores the elements exactly.
    GroupElements {
        ids: Vec<String>,
        #[serde(default)]
        id: Option<String>,
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        layout: Option<AutoLayout>,
        #[serde(default)]
        placements: Vec<Placement>,
    },
    /// Replaces a frame with its children. In a free parent they keep
    /// their position on the label; children of an auto-layout frame then
    /// each need a placement in `placements` (their resolved position in
    /// the frame); through the workspace (MCP `apply_commands`, the editor)
    /// missing placements are computed from the label laid out for the data
    /// row. The inverse is a `batch` that re-inserts the frame as it was.
    Ungroup {
        id: String,
        #[serde(default)]
        placements: Vec<Placement>,
    },
    /// Wraps sibling elements in auto-layout frames inferred from their
    /// boxes: rows of elements side by side along the tape (`Row`) and,
    /// for more than one line, a column of the lines (`Stack`). Texts with
    /// a fixed font size and the new frames hug their content. A single
    /// element stays unchanged. `bounds` gives the resolved box of each
    /// element whose box depends on layout (hug with natural size, or
    /// placed by an auto-layout parent); through the workspace (MCP
    /// `apply_commands`, the editor) missing boxes are computed from the
    /// label laid out for the data row. The inverse is a `batch` that
    /// restores the elements exactly.
    AutoLayout {
        ids: Vec<String>,
        #[serde(default)]
        bounds: Vec<ChildBounds>,
    },
    /// Adds an input field; without `index`, appends it.
    AddField {
        field: Field,
        #[serde(default)]
        index: Option<usize>,
    },
    /// Merges `properties` into a field (JSON merge patch). Renaming does
    /// not rewrite placeholders that use the old name.
    UpdateField {
        name: String,
        properties: Map<String, Value>,
    },
    /// Replaces a field definition.
    ReplaceField { name: String, field: Field },
    /// Removes an input field.
    RemoveField { name: String },
    /// Merges `properties` into the media object (JSON merge patch, RFC
    /// 7386): given keys change, `null` resets a key to its default. A
    /// different `type`, or `system.type`, starts from that variant's
    /// defaults. When the patch changes `type`, `size`, `resolution`,
    /// `material.type` or `system` of `brother_ptouch` tape and sets no
    /// `printable`, `printable.size` follows the pin table. A
    /// `brother_ptouch` resolution in the patch must be 180 or 360. The
    /// layout stays; `convert_media` scales it. A `page` takes `width`,
    /// `height`, `margins` and `resolution` in mm and dots per inch, and
    /// `output` (`vector` or `raster`). A `label_sheet` takes `width`,
    /// `height`, `resolution` and `output` of its paper, `columns`, `rows`,
    /// `gap` (`x`, `y`), `sheet_margins` and `label_margins`. Every key
    /// stays as it is until a patch names it: to turn a sheet, swap `width`
    /// and `height`, `columns` and `rows`, and `gap.x` and `gap.y`.
    UpdateMedia { properties: Map<String, Value> },
    /// Replaces the media object. The layout stays.
    SetMedia { media: Media },
    /// Sets the template name.
    RenameTemplate { name: String },
    /// Sets the template description.
    DescribeTemplate { description: String },
    /// Replaces the media object and scales the layout by the ratio of the
    /// printable sizes across the feed (`printable.size` of tape, the size
    /// inside the margins of a label, page or one label of a sheet):
    /// positions, fixed sizes, size limits, strokes, corner radii, layout
    /// spacing and font sizes scale uniformly about the canvas origin.
    /// Margins stay as given; a fixed tape length scales its content part.
    ConvertMedia { media: Media },
    /// Replaces the whole template.
    ReplaceTemplate { template: Box<Template> },
    /// Applies several commands as one step; on failure, none applies.
    Batch { commands: Vec<Command> },
}

impl Command {
    /// Returns the `op` name as serialized.
    pub fn op_name(&self) -> &'static str {
        match self {
            Command::AddElement { .. } => "add_element",
            Command::InsertElement { .. } => "insert_element",
            Command::RemoveElement { .. } => "remove_element",
            Command::DuplicateElement { .. } => "duplicate_element",
            Command::SetPosition { .. } => "set_position",
            Command::MoveElement { .. } => "move_element",
            Command::SetSize { .. } => "set_size",
            Command::UpdateElement { .. } => "update_element",
            Command::ReplaceElementKind { .. } => "replace_element_kind",
            Command::RenameElement { .. } => "rename_element",
            Command::ReorderElement { .. } => "reorder_element",
            Command::MoveToParent { .. } => "move_to_parent",
            Command::SetLayout { .. } => "set_layout",
            Command::GroupElements { .. } => "group_elements",
            Command::Ungroup { .. } => "ungroup",
            Command::AutoLayout { .. } => "auto_layout",
            Command::AddField { .. } => "add_field",
            Command::UpdateField { .. } => "update_field",
            Command::ReplaceField { .. } => "replace_field",
            Command::RemoveField { .. } => "remove_field",
            Command::UpdateMedia { .. } => "update_media",
            Command::SetMedia { .. } => "set_media",
            Command::RenameTemplate { .. } => "rename_template",
            Command::DescribeTemplate { .. } => "describe_template",
            Command::ConvertMedia { .. } => "convert_media",
            Command::ReplaceTemplate { .. } => "replace_template",
            Command::Batch { .. } => "batch",
        }
    }

    /// Applies the command and returns its inverse. On error the template is
    /// unchanged.
    pub fn apply(&self, t: &mut Template) -> Result<Command, ModelError> {
        match self {
            Command::AddElement {
                kind,
                size,
                position,
                name,
                id,
                index,
                parent,
            } => {
                let id = id.clone().unwrap_or_else(|| t.next_element_id(kind));
                let node = Node {
                    id,
                    name: name.clone(),
                    kind: kind.clone(),
                };
                let auto = t.children(parent.as_deref())?.is_auto();
                let element = place(node, auto, *position, *size)?;
                insert(t, parent.as_deref(), *index, element)
            }
            Command::InsertElement {
                parent,
                index,
                element,
            } => insert(t, parent.as_deref(), *index, element.clone()),
            Command::RemoveElement { id } => {
                let Location { parent, index } = t.location(id)?;
                let element = t.children_mut(parent.as_deref())?.remove(index);
                Ok(Command::InsertElement {
                    parent,
                    index: Some(index),
                    element,
                })
            }
            Command::DuplicateElement { id, new_id, dx, dy } => {
                duplicate(t, id, new_id.as_deref(), *dx, *dy)
            }
            Command::SetPosition { id, position } => {
                check_point(position)?;
                let c = free_child_mut(t, id)?;
                let old = std::mem::replace(&mut c.position, *position);
                Ok(Command::SetPosition {
                    id: id.clone(),
                    position: old,
                })
            }
            Command::MoveElement { id, dx, dy } => {
                check_finite("offset", &[*dx, *dy])?;
                let c = free_child_mut(t, id)?;
                // The inverse holds the old position, not the negated delta:
                // x + d - d does not always round-trip in floating point.
                let old = c.position;
                c.position = Point::new(old.x + dx, old.y + dy);
                Ok(Command::SetPosition {
                    id: id.clone(),
                    position: old,
                })
            }
            Command::SetSize { id, size } => {
                check_size(size)?;
                let Location { parent, index } = t.location(id)?;
                let old = match t.children_mut(parent.as_deref())? {
                    ElementsMut::Free(v) => {
                        let free = size
                            .to_free()
                            .ok_or_else(|| ModelError::FillOutsideLayout(id.clone()))?;
                        std::mem::replace(&mut v[index].size, free).into()
                    }
                    ElementsMut::Auto(v) => std::mem::replace(&mut v[index].size, *size),
                };
                Ok(Command::SetSize {
                    id: id.clone(),
                    size: old,
                })
            }
            Command::UpdateElement { id, properties } => {
                let n = node_mut(t, id)?;
                let kind = patch_kind(id, &n.kind, properties)?;
                check_kind_change(id, &n.kind, &kind)?;
                let old = std::mem::replace(&mut n.kind, kind);
                Ok(Command::ReplaceElementKind {
                    id: id.clone(),
                    kind: old,
                })
            }
            Command::ReplaceElementKind { id, kind } => {
                let n = node_mut(t, id)?;
                check_kind_change(id, &n.kind, kind)?;
                let old = std::mem::replace(&mut n.kind, kind.clone());
                Ok(Command::ReplaceElementKind {
                    id: id.clone(),
                    kind: old,
                })
            }
            Command::RenameElement { id, name } => {
                let n = node_mut(t, id)?;
                let old = std::mem::replace(&mut n.name, name.clone());
                Ok(Command::RenameElement {
                    id: id.clone(),
                    name: old,
                })
            }
            Command::ReorderElement { id, position } => {
                let Location {
                    parent,
                    index: from,
                } = t.location(id)?;
                let mut siblings = t.children_mut(parent.as_deref())?;
                let last = siblings.len() - 1;
                let to = match *position {
                    ZPosition::Front => last,
                    ZPosition::Back => 0,
                    ZPosition::Index(i) if i <= last => i,
                    ZPosition::Index(i) => {
                        return Err(ModelError::IndexOutOfRange {
                            index: i,
                            max: last,
                        });
                    }
                };
                siblings.move_item(from, to);
                Ok(Command::ReorderElement {
                    id: id.clone(),
                    position: ZPosition::Index(from),
                })
            }
            Command::MoveToParent {
                id,
                parent,
                index,
                position,
                size,
            } => move_to_parent(t, id, parent.as_deref(), *index, *position, *size),
            Command::SetLayout {
                id,
                layout,
                placements,
            } => set_layout(t, id, layout.as_ref(), placements),
            Command::GroupElements {
                ids,
                id,
                name,
                layout,
                placements,
            } => group(
                t,
                ids,
                id.clone(),
                name.clone(),
                layout.as_ref(),
                placements,
            ),
            Command::Ungroup { id, placements } => ungroup(t, id, placements),
            Command::AutoLayout { ids, bounds } => {
                let proposal = arrange::propose_auto_layout(t, ids, bounds)?;
                let Some(frame) = proposal.frame else {
                    return Ok(Command::Batch {
                        commands: Vec::new(),
                    });
                };
                replace_siblings(t, proposal.parent, &proposal.indices, vec![frame])
            }
            Command::AddField { field, index } => {
                check_field(t, field, None)?;
                let index = check_insert_index(*index, t.fields.len())?;
                t.fields.insert(index, field.clone());
                Ok(Command::RemoveField {
                    name: field.name.clone(),
                })
            }
            Command::UpdateField { name, properties } => {
                let index = t.field_index(name)?;
                let field = patch_field(name, &t.fields[index], properties)?;
                replace_field(t, index, field)
            }
            Command::ReplaceField { name, field } => {
                let index = t.field_index(name)?;
                replace_field(t, index, field.clone())
            }
            Command::RemoveField { name } => {
                let index = t.field_index(name)?;
                let field = t.fields.remove(index);
                Ok(Command::AddField {
                    field,
                    index: Some(index),
                })
            }
            Command::UpdateMedia { properties } => {
                let media = patch_media(&t.media, properties)?;
                check_media_numbers(&media)?;
                if properties.contains_key("resolution") {
                    check_media_resolution(&media)?;
                }
                Ok(Command::SetMedia {
                    media: std::mem::replace(&mut t.media, media),
                })
            }
            Command::SetMedia { media } => {
                // No resolution check: the inverse of a media change must
                // restore whatever the template held. Validation reports
                // an unsupported resolution.
                check_media_numbers(media)?;
                Ok(Command::SetMedia {
                    media: std::mem::replace(&mut t.media, media.clone()),
                })
            }
            Command::RenameTemplate { name } => Ok(Command::RenameTemplate {
                name: std::mem::replace(&mut t.name, name.clone()),
            }),
            Command::DescribeTemplate { description } => Ok(Command::DescribeTemplate {
                description: std::mem::replace(&mut t.description, description.clone()),
            }),
            Command::ConvertMedia { media } => {
                let converted = convert_media(t, media)?;
                let old = std::mem::replace(t, converted);
                // Scaling back does not reproduce the floats exactly, so the
                // inverse carries the whole prior template.
                Ok(Command::ReplaceTemplate {
                    template: Box::new(old),
                })
            }
            Command::ReplaceTemplate { template } => Ok(Command::ReplaceTemplate {
                template: Box::new(std::mem::replace(t, (**template).clone())),
            }),
            Command::Batch { commands } => {
                let mut inverses = Vec::with_capacity(commands.len());
                for (step, cmd) in commands.iter().enumerate() {
                    match cmd.apply(t) {
                        Ok(inv) => inverses.push(inv),
                        Err(e) => {
                            for inv in inverses.iter().rev() {
                                // Inverses of successfully applied commands
                                // target the state they produced, so they
                                // cannot fail here.
                                let _ = inv.apply(t);
                            }
                            return Err(ModelError::BatchStep {
                                step,
                                source: Box::new(e),
                            });
                        }
                    }
                }
                inverses.reverse();
                Ok(Command::Batch { commands: inverses })
            }
        }
    }
}

fn node_mut<'a>(t: &'a mut Template, id: &str) -> Result<&'a mut Node, ModelError> {
    t.node_mut(id)
        .ok_or_else(|| ModelError::UnknownElement(id.to_owned()))
}

fn element<'a>(t: &'a Template, id: &str) -> Result<ElementRef<'a>, ModelError> {
    t.element(id)
        .ok_or_else(|| ModelError::UnknownElement(id.to_owned()))
}

/// Returns the free child `id`; fails when an auto layout places it.
fn free_child_mut<'a>(t: &'a mut Template, id: &str) -> Result<&'a mut FreeChild, ModelError> {
    let Location { parent, index } = t.location(id)?;
    match t.children_mut(parent.as_deref())? {
        ElementsMut::Free(v) => Ok(&mut v[index]),
        ElementsMut::Auto(_) => Err(ModelError::AutoPlaced(id.to_owned())),
    }
}

fn check_new_id(t: &Template, id: &str) -> Result<(), ModelError> {
    if id.is_empty() {
        return Err(ModelError::EmptyElementId);
    }
    if t.element(id).is_some() {
        return Err(ModelError::DuplicateElement(id.to_owned()));
    }
    Ok(())
}

/// Returns `node` placed for a parent: auto-placed, or free at `position`.
fn place(
    node: Node,
    auto: bool,
    position: Option<Point>,
    size: Size<SizeRule>,
) -> Result<Element, ModelError> {
    if auto {
        if position.is_some() {
            return Err(ModelError::AutoPlaced(node.id));
        }
        return Ok(Element::Auto(AutoChild { size, node }));
    }
    let Some(position) = position else {
        return Err(ModelError::MissingPosition(node.id));
    };
    let Some(size) = size.to_free() else {
        return Err(ModelError::FillOutsideLayout(node.id));
    };
    Ok(Element::Free(FreeChild {
        position,
        size,
        node,
    }))
}

/// Returns the position and size rules of child `id` in a free parent:
/// from its entry in `placements`, the size falling back to `size`.
fn free_placement(
    id: &str,
    size: Size<SizeRule>,
    placements: &[Placement],
) -> Result<(Point, Size<FreeRule>), ModelError> {
    let p = placements
        .iter()
        .find(|p| p.id == id)
        .ok_or_else(|| ModelError::MissingPosition(id.to_owned()))?;
    check_point(&p.position)?;
    let size = match p.size {
        Some(s) => {
            check_size(&s.into())?;
            s
        }
        None => size
            .to_free()
            .ok_or_else(|| ModelError::FillOutsideLayout(id.to_owned()))?,
    };
    Ok((p.position, size))
}

/// Checks a kind change of node `id`: children stay where they are, so a
/// frame with children stays a frame with the same arrangement and
/// children, and no kind brings children of its own.
fn check_kind_change(id: &str, old: &ElementKind, new: &ElementKind) -> Result<(), ModelError> {
    let (before, after) = (old.children(), new.children());
    if before.is_empty() {
        if !after.is_empty() {
            return Err(ModelError::ChildrenInKind(id.to_owned()));
        }
        return Ok(());
    }
    if !matches!(new, ElementKind::Frame(_)) {
        return Err(ModelError::FrameHasChildren(id.to_owned()));
    }
    if before.is_auto() != after.is_auto() {
        return Err(ModelError::LayoutInKind(id.to_owned()));
    }
    if before != after {
        return Err(ModelError::ChildrenInKind(id.to_owned()));
    }
    Ok(())
}

/// Checks a subtree for insertion into `t`: ids non-empty, new and unique,
/// numbers finite.
fn check_subtree(t: &Template, root: ElementRef<'_>) -> Result<(), ModelError> {
    fn visit<'a>(
        t: &Template,
        e: ElementRef<'a>,
        seen: &mut BTreeSet<&'a str>,
    ) -> Result<(), ModelError> {
        check_new_id(t, e.id())?;
        if !seen.insert(e.id()) {
            return Err(ModelError::DuplicateElement(e.id().to_owned()));
        }
        if let Some(p) = e.position() {
            check_point(&p)?;
        }
        check_size(&e.size())?;
        e.children().iter().try_for_each(|c| visit(t, c, seen))
    }
    visit(t, root, &mut BTreeSet::new())
}

fn check_size(s: &Size<SizeRule>) -> Result<(), ModelError> {
    let mut values = s.width.values();
    values.extend(s.height.values());
    check_finite("size", &values)
}

fn check_point(p: &Point) -> Result<(), ModelError> {
    check_finite("position", &[p.x, p.y])
}

/// Inserts `e` into `parent` and returns the inverse.
fn insert(
    t: &mut Template,
    parent: Option<&str>,
    index: Option<usize>,
    e: Element,
) -> Result<Command, ModelError> {
    check_subtree(t, e.as_ref())?;
    let mut siblings = t.children_mut(parent)?;
    let index = check_insert_index(index, siblings.len())?;
    let id = e.id().to_owned();
    siblings.insert(index, e)?;
    Ok(Command::RemoveElement { id })
}

fn duplicate(
    t: &mut Template,
    id: &str,
    new_id: Option<&str>,
    dx: f64,
    dy: f64,
) -> Result<Command, ModelError> {
    check_finite("offset", &[dx, dy])?;
    let Location { parent, index } = t.location(id)?;
    let mut copy = element(t, id)?.to_element();
    let mut ids = IdAllocator::new(t);
    let new_id = match new_id {
        Some(new_id) => {
            check_new_id(t, new_id)?;
            ids.taken.push(new_id.to_owned());
            new_id.to_owned()
        }
        None => ids.next(&copy.node().kind),
    };
    let node = copy.node_mut();
    node.id = new_id;
    if let ElementKind::Frame(f) = &mut node.kind {
        f.arrangement
            .for_each_node_mut(|c| c.for_each_mut(&mut |n| n.id = ids.next(&n.kind)));
    }
    match &mut copy {
        Element::Free(c) => c.position = Point::new(c.position.x + dx, c.position.y + dy),
        Element::Auto(_) if dx != 0.0 || dy != 0.0 => {
            return Err(ModelError::AutoPlaced(id.to_owned()));
        }
        Element::Auto(_) => {}
    }
    insert(t, parent.as_deref(), Some(index + 1), copy)
}

/// Returns the common parent of the elements `ids` and their indices in it,
/// in the order of `ids`.
pub(crate) fn sibling_indices(
    t: &Template,
    ids: &[String],
) -> Result<(Option<String>, Vec<usize>), ModelError> {
    let mut parent = None;
    let mut indices = Vec::with_capacity(ids.len());
    for (n, id) in ids.iter().enumerate() {
        if ids[..n].contains(id) {
            return Err(ModelError::DuplicateElement(id.clone()));
        }
        let loc = t.location(id)?;
        match &parent {
            None => parent = Some(loc.parent),
            Some(p) if *p != loc.parent => return Err(ModelError::ExpectedSiblings),
            Some(_) => {}
        }
        indices.push(loc.index);
    }
    let parent = parent.ok_or(ModelError::EmptySelection)?;
    Ok((parent, indices))
}

/// Replaces the children of `parent` at the ascending `indices` with
/// `replacement`, placed where the last of them was, as one batch of
/// removals and insertions. Returns the batch's inverse, which restores the
/// removed subtrees exactly.
fn replace_siblings(
    t: &mut Template,
    parent: Option<String>,
    indices: &[usize],
    replacement: Vec<Element>,
) -> Result<Command, ModelError> {
    let siblings = t.children(parent.as_deref())?;
    let Some(&last) = indices.last() else {
        return Err(ModelError::EmptySelection);
    };
    // Removing from the top keeps the lower indices valid; the inverse then
    // re-inserts from the bottom up.
    let mut commands: Vec<Command> = indices
        .iter()
        .rev()
        .filter_map(|&i| siblings.get(i))
        .map(|e| Command::RemoveElement {
            id: e.id().to_owned(),
        })
        .collect();
    let at = last + 1 - indices.len();
    commands.extend(replacement.into_iter().enumerate().map(|(k, element)| {
        Command::InsertElement {
            parent: parent.clone(),
            index: Some(at + k),
            element,
        }
    }));
    Command::Batch { commands }.apply(t)
}

/// Placement in the target parent of [`move_to_parent`], checked before
/// the tree changes.
enum Target {
    Free(Point, Size<FreeRule>),
    Auto(Size<SizeRule>),
}

fn move_to_parent(
    t: &mut Template,
    id: &str,
    parent: Option<&str>,
    index: Option<usize>,
    position: Option<Point>,
    size: Option<Size<SizeRule>>,
) -> Result<Command, ModelError> {
    let from = t.location(id)?;
    let current = element(t, id)?;
    if let Some(p) = parent {
        let mut cycle = false;
        current.node().for_each(&mut |n| cycle |= n.id == p);
        if cycle {
            return Err(ModelError::ParentCycle {
                id: id.to_owned(),
                parent: p.to_owned(),
            });
        }
    }
    let (old_position, old_size) = (current.position(), current.size());
    let target = t.children(parent)?;
    let same = from.parent.as_deref() == parent;
    let index = check_insert_index(index, target.len() - usize::from(same))?;
    if let Some(p) = &position {
        check_point(p)?;
    }
    let size = size.unwrap_or(old_size);
    check_size(&size)?;
    let placement = if target.is_auto() {
        if position.is_some() {
            return Err(ModelError::AutoPlaced(id.to_owned()));
        }
        Target::Auto(size)
    } else {
        let position = match (position, same.then_some(old_position).flatten()) {
            (Some(p), _) => p,
            // The same free parent keeps the stored position bit-exact.
            (None, Some(p)) => p,
            (None, None) => match (t.absolute_position(id), t.origin(parent)?) {
                (Some(a), Some(o)) => a - o,
                _ => return Err(ModelError::MissingPosition(id.to_owned())),
            },
        };
        let size = size
            .to_free()
            .ok_or_else(|| ModelError::FillOutsideLayout(id.to_owned()))?;
        Target::Free(position, size)
    };
    let node = t
        .children_mut(from.parent.as_deref())?
        .remove(from.index)
        .into_node();
    let placed = match placement {
        Target::Free(position, size) => Element::Free(FreeChild {
            position,
            size,
            node,
        }),
        Target::Auto(size) => Element::Auto(AutoChild { size, node }),
    };
    t.children_mut(parent)?.insert(index, placed)?;
    Ok(Command::MoveToParent {
        id: id.to_owned(),
        parent: from.parent,
        index: Some(from.index),
        position: old_position,
        size: Some(old_size),
    })
}

fn frame_mut<'a>(t: &'a mut Template, id: &str) -> Result<&'a mut FrameProps, ModelError> {
    match &mut node_mut(t, id)?.kind {
        ElementKind::Frame(f) => Ok(f),
        _ => Err(ModelError::NotAFrame(id.to_owned())),
    }
}

fn set_layout(
    t: &mut Template,
    id: &str,
    layout: Option<&AutoLayout>,
    placements: &[Placement],
) -> Result<Command, ModelError> {
    let frame = frame_mut(t, id)?;
    let inverse = |layout: Option<AutoLayout>, placements: Vec<Placement>| Command::SetLayout {
        id: id.to_owned(),
        layout,
        placements,
    };
    match (&mut frame.arrangement, layout) {
        (Arrangement::Free { .. }, None) => Ok(inverse(None, Vec::new())),
        (Arrangement::Auto { layout: old, .. }, Some(new)) => {
            let old = std::mem::replace(old, new.clone());
            Ok(inverse(Some(old), Vec::new()))
        }
        (Arrangement::Free { children }, Some(new)) => {
            let children = std::mem::take(children);
            let restore = children
                .iter()
                .map(|c| Placement {
                    id: c.node.id.clone(),
                    position: c.position,
                    size: Some(c.size),
                })
                .collect();
            frame.arrangement = Arrangement::Auto {
                layout: new.clone(),
                children: children
                    .into_iter()
                    .map(|c| AutoChild {
                        size: c.size.into(),
                        node: c.node,
                    })
                    .collect(),
            };
            Ok(inverse(None, restore))
        }
        (
            Arrangement::Auto {
                layout: old,
                children,
            },
            None,
        ) => {
            let placed = children
                .iter()
                .map(|c| free_placement(&c.node.id, c.size, placements))
                .collect::<Result<Vec<_>, _>>()?;
            let old = old.clone();
            let children = std::mem::take(children);
            // Turning the layout on again keeps fixed and hug rules; the
            // size steps restore fill.
            let mut restore = vec![inverse(Some(old), Vec::new())];
            restore.extend(children.iter().map(|c| Command::SetSize {
                id: c.node.id.clone(),
                size: c.size,
            }));
            frame.arrangement = Arrangement::Free {
                children: children
                    .into_iter()
                    .zip(placed)
                    .map(|(c, (position, size))| FreeChild {
                        position,
                        size,
                        node: c.node,
                    })
                    .collect(),
            };
            Ok(Command::Batch { commands: restore })
        }
    }
}

/// Returns the corner at the smallest x and y of `points`.
fn min_corner(points: impl IntoIterator<Item = Point>) -> Option<Point> {
    points
        .into_iter()
        .reduce(|a, b| Point::new(a.x.min(b.x), a.y.min(b.y)))
}

fn group(
    t: &mut Template,
    ids: &[String],
    id: Option<String>,
    name: Option<String>,
    layout: Option<&AutoLayout>,
    placements: &[Placement],
) -> Result<Command, ModelError> {
    let (parent, mut indices) = sibling_indices(t, ids)?;
    let id = id.unwrap_or_else(|| t.next_element_id(&ElementKind::Frame(FrameProps::default())));
    check_new_id(t, &id)?;
    indices.sort_unstable();
    let siblings = t.children(parent.as_deref())?;
    let items: Vec<ElementRef<'_>> = indices.iter().filter_map(|&i| siblings.get(i)).collect();
    let (arrangement, origin) = match layout {
        Some(layout) => {
            let children = items
                .iter()
                .map(|e| AutoChild {
                    size: e.size(),
                    node: e.node().clone(),
                })
                .collect();
            let origin = min_corner(items.iter().filter_map(|e| e.position()));
            (
                Arrangement::Auto {
                    layout: layout.clone(),
                    children,
                },
                origin,
            )
        }
        None => {
            let placed = items
                .iter()
                .map(|e| match e {
                    ElementRef::Free(c) => Ok((c.position, c.size)),
                    ElementRef::Auto(c) => free_placement(&c.node.id, c.size, placements),
                })
                .collect::<Result<Vec<_>, _>>()?;
            let origin = min_corner(placed.iter().map(|p| p.0)).unwrap_or_default();
            let children = items
                .iter()
                .zip(placed)
                .map(|(e, (position, size))| FreeChild {
                    position: position - origin,
                    size,
                    node: e.node().clone(),
                })
                .collect();
            (Arrangement::Free { children }, Some(origin))
        }
    };
    let node = Node {
        id,
        name,
        kind: ElementKind::Frame(FrameProps::container(arrangement)),
    };
    let frame = if siblings.is_auto() {
        Element::Auto(AutoChild {
            size: Size::both(SizeRule::hug()),
            node,
        })
    } else {
        Element::Free(FreeChild {
            position: origin.unwrap_or_default(),
            size: Size::both(FreeRule::hug()),
            node,
        })
    };
    replace_siblings(t, parent, &indices, vec![frame])
}

fn ungroup(t: &mut Template, id: &str, placements: &[Placement]) -> Result<Command, ModelError> {
    let Location { parent, index } = t.location(id)?;
    let parent_auto = t.children(parent.as_deref())?.is_auto();
    let frame = element(t, id)?;
    if !frame.node().is_frame() {
        return Err(ModelError::NotAFrame(id.to_owned()));
    }
    let origin = frame.position().unwrap_or_default();
    let children = frame
        .children()
        .iter()
        .map(|c| {
            let node = c.node().clone();
            if parent_auto {
                return Ok(Element::Auto(AutoChild {
                    size: c.size(),
                    node,
                }));
            }
            let (position, size) = match c {
                ElementRef::Free(fc) => (fc.position, fc.size),
                ElementRef::Auto(ac) => free_placement(&ac.node.id, ac.size, placements)?,
            };
            Ok(Element::Free(FreeChild {
                position: origin + position,
                size,
                node,
            }))
        })
        .collect::<Result<Vec<_>, ModelError>>()?;
    replace_siblings(t, parent, &[index], children)
}

fn check_insert_index(index: Option<usize>, len: usize) -> Result<usize, ModelError> {
    match index {
        None => Ok(len),
        Some(i) if i <= len => Ok(i),
        Some(i) => Err(ModelError::IndexOutOfRange { index: i, max: len }),
    }
}

pub(crate) fn check_finite(what: &str, values: &[f64]) -> Result<(), ModelError> {
    if values.iter().all(|v| v.is_finite()) {
        Ok(())
    } else {
        Err(ModelError::InvalidValue {
            what: what.to_owned(),
            reason: "expected finite numbers".to_owned(),
        })
    }
}

fn check_resolution(resolution: u32) -> Result<(), ModelError> {
    let supported = resolutions();
    if supported.contains(&resolution) {
        return Ok(());
    }
    let list: Vec<String> = supported.iter().map(u32::to_string).collect();
    Err(ModelError::UnsupportedResolution {
        resolution,
        expected: list.join(" or "),
    })
}

/// Checks the resolution of a media object: one of the pin tables for
/// `brother_ptouch`, positive otherwise.
fn check_media_resolution(media: &Media) -> Result<(), ModelError> {
    let resolution = media.resolution();
    match media.system() {
        Some(System::BrotherPtouch { .. }) => check_resolution(resolution),
        None if resolution == 0 => Err(ModelError::InvalidValue {
            what: "resolution".to_owned(),
            reason: "expected positive".to_owned(),
        }),
        None => Ok(()),
    }
}

/// Checks that the numbers of a media object are finite.
fn check_media_numbers(media: &Media) -> Result<(), ModelError> {
    match media {
        Media::Tape(t) => {
            let length = match t.length {
                LabelLength::Fixed(v) => v,
                LabelLength::Auto { min } => min,
            };
            check_finite(
                "media",
                &[
                    t.size,
                    t.printable.size,
                    length,
                    t.margins.leading,
                    t.margins.trailing,
                ],
            )
        }
        Media::Label(l) => {
            let m = l.margins.values();
            check_finite(
                "media",
                &[l.width, l.height, l.corner_radius, m[0], m[1], m[2], m[3]],
            )
        }
        Media::Page(p) => {
            let m = p.margins.values();
            let paper = &p.paper;
            check_finite(
                "media",
                &[paper.width, paper.height, m[0], m[1], m[2], m[3]],
            )
        }
        Media::LabelSheet(s) => {
            check_finite("media", &[s.paper.width, s.paper.height, s.gap.x, s.gap.y])?;
            check_finite("media", &s.sheet_margins.values())?;
            check_finite("media", &s.label_margins.values())
        }
    }
}

/// Checks a field for insertion or replacement; `replacing` is the index of
/// the field being replaced, which may keep its name.
fn check_field(t: &Template, field: &Field, replacing: Option<usize>) -> Result<(), ModelError> {
    if !is_valid_field_name(&field.name) {
        return Err(ModelError::InvalidFieldName(field.name.clone()));
    }
    let clash = t
        .fields
        .iter()
        .enumerate()
        .any(|(i, f)| f.name == field.name && Some(i) != replacing);
    if clash {
        return Err(ModelError::DuplicateField(field.name.clone()));
    }
    Ok(())
}

fn replace_field(t: &mut Template, index: usize, field: Field) -> Result<Command, ModelError> {
    check_field(t, &field, Some(index))?;
    let name = field.name.clone();
    let old = std::mem::replace(&mut t.fields[index], field);
    Ok(Command::ReplaceField { name, field: old })
}

/// Keys that select the variant of an internally tagged enum in the model.
const TAG_KEYS: [&str; 2] = ["type", "mode"];

/// Keys whose object holds a `type` that is a plain value, not a tag: the
/// material type of media and its enforce flag.
const UNTAGGED_KEYS: [&str; 1] = ["material"];

/// Applies an RFC 7386 JSON merge patch, except that an object whose tag key
/// (`type`, `mode`) changes is rebuilt from the patch alone: keys of the old
/// variant would be unknown fields of the new one.
fn merge_patch(target: &mut Value, patch: &Value) {
    merge_patch_at(target, patch, true);
}

fn merge_patch_at(target: &mut Value, patch: &Value, tagged: bool) {
    let Value::Object(patch) = patch else {
        *target = patch.clone();
        return;
    };
    let variant_changed = tagged
        && TAG_KEYS.iter().any(|key| {
            patch
                .get(*key)
                .is_some_and(|tag| target.get(*key).is_some_and(|old| old != tag))
        });
    if variant_changed || !target.is_object() {
        *target = Value::Object(Map::new());
    }
    if let Value::Object(obj) = target {
        for (k, v) in patch {
            if v.is_null() {
                obj.remove(k);
            } else {
                let tagged = !UNTAGGED_KEYS.contains(&k.as_str());
                merge_patch_at(obj.entry(k.clone()).or_insert(Value::Null), v, tagged);
            }
        }
    }
}

/// Media keys whose change moves the pin table row of Brother tape.
const PRINTABLE_INPUTS: [&str; 4] = ["type", "size", "resolution", "system"];

fn patch_media(media: &Media, properties: &Map<String, Value>) -> Result<Media, ModelError> {
    let invalid = |reason: String| ModelError::InvalidProperties {
        target: "media".to_owned(),
        reason,
    };
    let mut value = serde_json::to_value(media).map_err(|e| invalid(e.to_string()))?;
    merge_patch(&mut value, &Value::Object(properties.clone()));
    let moved = PRINTABLE_INPUTS.iter().any(|k| properties.contains_key(*k))
        || properties
            .get("material")
            .is_some_and(|m| m.get("type").is_some());
    if moved && !properties.contains_key("printable") {
        refill_printable(&mut value);
    }
    serde_json::from_value(value).map_err(|e| invalid(e.to_string()))
}

/// Sets `printable.size` of `brother_ptouch` tape in wire form to the pin
/// table value of its size, material and resolution, when the table has
/// one.
fn refill_printable(value: &mut Value) {
    let Value::Object(obj) = value else {
        return;
    };
    let brother = obj
        .get("system")
        .and_then(|s| s.get("type"))
        .is_some_and(|t| t == "brother_ptouch");
    if obj.get("type").is_none_or(|t| t != "tape") || !brother {
        return;
    }
    let Some(size) = obj.get("size").and_then(Value::as_f64) else {
        return;
    };
    let material = match obj.get("material") {
        Some(m) => match serde_json::from_value::<Material>(m.clone()) {
            Ok(m) => m,
            // The parse of the whole media reports it.
            Err(_) => return,
        },
        None => Material::default(),
    };
    let resolution = match obj.get("resolution") {
        Some(r) => match r.as_u64().and_then(|r| u32::try_from(r).ok()) {
            Some(r) => r,
            None => return,
        },
        None => DEFAULT_RESOLUTION,
    };
    if let Some(p) = brother_printable_size(&Cassette { size, material }, resolution) {
        obj.insert("printable".to_owned(), serde_json::json!({ "size": p }));
    }
}

fn patch_kind(
    id: &str,
    kind: &ElementKind,
    properties: &Map<String, Value>,
) -> Result<ElementKind, ModelError> {
    // Children change through element commands, so their placements stay
    // consistent with the arrangement; these checks name the reason before
    // the parse would fail on it.
    if properties.contains_key("children") {
        return Err(ModelError::ChildrenInKind(id.to_owned()));
    }
    if !kind.children().is_empty() {
        if properties.get("type").is_some_and(|t| t != "frame") {
            return Err(ModelError::FrameHasChildren(id.to_owned()));
        }
        if let Some(layout) = properties.get("layout")
            && layout.is_null() == kind.auto_layout().is_some()
        {
            return Err(ModelError::LayoutInKind(id.to_owned()));
        }
    }
    let invalid = |reason: String| ModelError::InvalidProperties {
        target: id.to_owned(),
        reason,
    };
    let mut value = serde_json::to_value(kind).map_err(|e| invalid(e.to_string()))?;
    merge_patch(&mut value, &Value::Object(properties.clone()));
    serde_json::from_value(value).map_err(|e| invalid(e.to_string()))
}

fn patch_field(
    name: &str,
    field: &Field,
    properties: &Map<String, Value>,
) -> Result<Field, ModelError> {
    let invalid = |reason: String| ModelError::InvalidProperties {
        target: name.to_owned(),
        reason,
    };
    let mut value = serde_json::to_value(field).map_err(|e| invalid(e.to_string()))?;
    merge_patch(&mut value, &Value::Object(properties.clone()));
    serde_json::from_value(value).map_err(|e| invalid(e.to_string()))
}

/// Returns the media of `current` on `tape` at `resolution`:
/// `brother_ptouch` (half cut on when it had no system), `printable.size`
/// from the pin table when it has the cassette, else unchanged.
fn retarget(current: &TapeMedia, tape: Cassette, resolution: u32) -> Media {
    let mut next = current.clone();
    next.size = tape.size;
    next.common.material = tape.material;
    next.common.resolution = resolution;
    next.common
        .system
        .get_or_insert(System::BrotherPtouch { half_cut: true });
    if let Some(p) = next.table_printable_size() {
        next.printable.size = p;
    }
    Media::Tape(next)
}

fn tape_media(t: &Template) -> Result<&TapeMedia, ModelError> {
    t.media
        .as_tape()
        .ok_or(ModelError::UnsupportedMedia(t.media.type_name()))
}

/// Returns the command that makes `tape` the target cassette of the tape
/// media of `t` at `resolution`, the media's own or the one it is about to
/// take (see [`adapt_to_printer`]). The media becomes `brother_ptouch`
/// (half cut on when it had no system), and `printable.size` follows the
/// pin table when it has the cassette. With `scale` and another printable
/// size at `resolution` than the current cassette's,
/// [`Command::ConvertMedia`] scales the layout with it; else
/// [`Command::SetMedia`] keeps the layout. A size no profile of the
/// resolution takes keeps the printable size; validation reports it.
/// Fails for other media than tape.
pub fn tape_command(
    t: &Template,
    tape: Cassette,
    resolution: u32,
    scale: bool,
) -> Result<Command, ModelError> {
    let current = tape_media(t)?;
    let sizes = (
        brother_printable_size(&current.cassette(), resolution),
        brother_printable_size(&tape, resolution),
    );
    let rescale = matches!(sizes, (Some(a), Some(b)) if !widths_match(a, b));
    let media = retarget(current, tape, resolution);
    Ok(if scale && rescale {
        Command::ConvertMedia { media }
    } else {
        Command::SetMedia { media }
    })
}

/// Returns the command that adapts the tape media of `t` to a printer: its
/// loaded `tape` and the resolution of its `profile`. One
/// [`Command::Batch`] (one undo step) of a [`Command::SetMedia`] to the
/// printer's resolution when it differs, which keeps the layout in mm,
/// then [`tape_command`] at that resolution when the cassette differs; the
/// layout scales with the tape only with `scale`. `None` when the media is
/// `brother_ptouch` tape of that cassette and resolution already. Fails
/// for other media than tape.
pub fn adapt_to_printer(
    t: &Template,
    tape: &Cassette,
    profile: &DeviceProfile,
    scale: bool,
) -> Result<Option<Command>, ModelError> {
    let resolution = profile.dpi();
    let current = tape_media(t)?;
    let mut commands = Vec::new();
    if current.common.resolution != resolution || current.common.system.is_none() {
        commands.push(Command::SetMedia {
            media: retarget(current, current.cassette(), resolution),
        });
    }
    if !current.cassette().same(tape) {
        commands.push(tape_command(t, tape.clone(), resolution, scale)?);
    }
    Ok((!commands.is_empty()).then_some(Command::Batch { commands }))
}

/// Returns a copy of `t` on `media`, its layout scaled by the ratio of the
/// printable sizes across the feed ([`Media::printable_across`]) of the new
/// and the current media. A fixed tape length of `media` scales its
/// content part; its margins stay.
pub fn convert_media(t: &Template, media: &Media) -> Result<Template, ModelError> {
    check_media_numbers(media)?;
    check_media_resolution(media)?;
    let (from, to) = (t.media.printable_across(), media.printable_across());
    if !(from.is_finite() && from > 0.0 && to.is_finite() && to > 0.0) {
        return Err(ModelError::InvalidValue {
            what: "printable size".to_owned(),
            reason: "expected positive".to_owned(),
        });
    }
    let s = to / from;
    let mut out = t.clone();
    out.media = media.clone();
    // Positions are relative to the parent's corner, so scaling every
    // stored position about its own origin scales the absolute ones too.
    for c in &mut out.elements {
        scale_free(c, s);
    }
    if let Media::Tape(TapeMedia {
        length: LabelLength::Fixed(v),
        margins,
        ..
    }) = &mut out.media
    {
        let m = margins.leading + margins.trailing;
        *v = (*v - m) * s + m;
    }
    Ok(out)
}

fn scale_free(c: &mut FreeChild, s: f64) {
    c.position = Point::new(c.position.x * s, c.position.y * s);
    c.size.width.scale(s);
    c.size.height.scale(s);
    scale_node(&mut c.node, s);
}

fn scale_auto(c: &mut AutoChild, s: f64) {
    c.size.width.scale(s);
    c.size.height.scale(s);
    scale_node(&mut c.node, s);
}

fn scale_node(n: &mut Node, s: f64) {
    n.kind.scale(s);
    if let ElementKind::Frame(f) = &mut n.kind {
        match &mut f.arrangement {
            Arrangement::Free { children } => children.iter_mut().for_each(|c| scale_free(c, s)),
            Arrangement::Auto { children, .. } => {
                children.iter_mut().for_each(|c| scale_auto(c, s));
            }
        }
    }
}
