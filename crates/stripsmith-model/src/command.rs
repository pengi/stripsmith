use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::arrange;
use crate::element::{AutoLayout, Bounds, Element, ElementKind, FrameProps, Rotation, Sizing};
use crate::error::ModelError;
use crate::profile::{DeviceProfile, reference_height_mm, resolutions};
use crate::tape::{Requirements, TapeSpec, widths_match};
use crate::template::{
    Field, IdAllocator, LabelLength, Location, Margins, Template, is_valid_field_name,
};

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

/// Edit of a template. GUI, CLI and MCP apply the same commands.
///
/// [`Command::apply`] returns the inverse command, which restores the exact
/// prior state; undo stacks store those inverses.
///
/// Elements form a tree: `parent` names a `frame` element, `None` the top
/// level, and `index` counts among that parent's children. Bounds are as
/// stored: a child's bounds are relative to its parent's origin.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Command {
    /// Adds an element to `parent` (a frame; absent: the top level).
    /// Without `id`, generates `<type>-<n>`; without `index`, places it on
    /// top of its siblings.
    AddElement {
        kind: ElementKind,
        bounds: Bounds,
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        id: Option<String>,
        #[serde(default)]
        index: Option<usize>,
        #[serde(default)]
        parent: Option<String>,
    },
    /// Inserts an element with its whole subtree into `parent` (a frame;
    /// absent: the top level); without `index`, on top of its siblings.
    /// Every id in the subtree must be new.
    InsertElement {
        #[serde(default)]
        parent: Option<String>,
        #[serde(default)]
        index: Option<usize>,
        element: Element,
    },
    /// Removes an element with its subtree.
    RemoveElement { id: String },
    /// Copies an element with its subtree directly above the original,
    /// offset by the deltas. The copy gets `new_id` (absent: generated), its
    /// descendants generated ids.
    DuplicateElement {
        id: String,
        #[serde(default)]
        new_id: Option<String>,
        #[serde(default)]
        dx_mm: f64,
        #[serde(default)]
        dy_mm: f64,
    },
    /// Sets the stored position, size and rotation of an element. A frame's
    /// rotation must be `r0`.
    SetBounds { id: String, bounds: Bounds },
    /// Moves an element by a delta in mm; its children move with it.
    MoveElement { id: String, dx_mm: f64, dy_mm: f64 },
    /// Sets the size rules of an element.
    SetSizing { id: String, sizing: Sizing },
    /// Merges `properties` into the element's kind (JSON merge patch, RFC
    /// 7386): given keys change, `null` resets a key to its default. A
    /// different `type` (or `mode` of a nested object) starts from that
    /// variant's defaults. A frame with children stays a frame.
    UpdateElement {
        id: String,
        properties: Map<String, Value>,
    },
    /// Replaces the element's kind and all its properties. A frame with
    /// children stays a frame.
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
    /// element left its old place (absent: on top). Re-bases the stored
    /// bounds so the element keeps its position on the label; `bounds`, if
    /// given, is stored as is instead.
    MoveToParent {
        id: String,
        #[serde(default)]
        parent: Option<String>,
        #[serde(default)]
        index: Option<usize>,
        #[serde(default)]
        bounds: Option<Bounds>,
    },
    /// Wraps sibling elements in a new frame without outline or fill in
    /// their parent, at the place of the topmost of them. The frame's
    /// bounds enclose their
    /// bounds; they keep their order and their position on the label.
    /// Without `id`, generates `frame-<n>`. The inverse is a `batch` of
    /// removals and insertions that restores the elements exactly.
    GroupElements {
        ids: Vec<String>,
        #[serde(default)]
        id: Option<String>,
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        layout: Option<AutoLayout>,
    },
    /// Replaces a frame with its children, which keep their position on the
    /// label. The inverse is a `batch` that re-inserts the frame as it was.
    Ungroup { id: String },
    /// Wraps sibling elements in auto-layout frames inferred from their
    /// positions: rows of elements side by side along the tape (`Row`)
    /// and, for more than one line, a column of the lines (`Stack`) at the
    /// selection's position. Texts with a size in points and the new
    /// frames hug their content. A single element stays unchanged. The
    /// inverse is a `batch` that restores the elements exactly.
    AutoLayout { ids: Vec<String> },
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
    /// Sets the target tape without changing the layout.
    SetTape { tape: TapeSpec },
    /// Sets which tape attributes are enforced at print time.
    SetRequirements { requirements: Requirements },
    /// Sets the label length rule.
    SetLength { length: LabelLength },
    /// Sets the blank tape before and after the content.
    SetMargins { margins: Margins },
    /// Enables or disables half cuts between labels of one job.
    SetHalfCut { enabled: bool },
    /// Sets the resolution the template is designed for, in dots per inch
    /// (180 or 360). The layout stays in mm; the printable area follows the
    /// pin table of the new resolution.
    SetDpi { dpi: u32 },
    /// Sets the template name.
    RenameTemplate { name: String },
    /// Sets the template description.
    DescribeTemplate { description: String },
    /// Sets the target tape and scales the layout by the ratio of printable
    /// heights: bounds, stroke widths and font sizes scale uniformly about
    /// the leading margin; margins stay; a fixed length scales its content
    /// part.
    ConvertToTape { tape: TapeSpec },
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
            Command::SetBounds { .. } => "set_bounds",
            Command::MoveElement { .. } => "move_element",
            Command::SetSizing { .. } => "set_sizing",
            Command::UpdateElement { .. } => "update_element",
            Command::ReplaceElementKind { .. } => "replace_element_kind",
            Command::RenameElement { .. } => "rename_element",
            Command::ReorderElement { .. } => "reorder_element",
            Command::MoveToParent { .. } => "move_to_parent",
            Command::GroupElements { .. } => "group_elements",
            Command::Ungroup { .. } => "ungroup",
            Command::AutoLayout { .. } => "auto_layout",
            Command::AddField { .. } => "add_field",
            Command::UpdateField { .. } => "update_field",
            Command::ReplaceField { .. } => "replace_field",
            Command::RemoveField { .. } => "remove_field",
            Command::SetTape { .. } => "set_tape",
            Command::SetRequirements { .. } => "set_requirements",
            Command::SetLength { .. } => "set_length",
            Command::SetMargins { .. } => "set_margins",
            Command::SetHalfCut { .. } => "set_half_cut",
            Command::SetDpi { .. } => "set_dpi",
            Command::RenameTemplate { .. } => "rename_template",
            Command::DescribeTemplate { .. } => "describe_template",
            Command::ConvertToTape { .. } => "convert_to_tape",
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
                bounds,
                name,
                id,
                index,
                parent,
            } => {
                let id = id.clone().unwrap_or_else(|| t.next_element_id(kind));
                let mut e = Element::new(id, *bounds, kind.clone());
                e.name = name.clone();
                insert(t, parent.as_deref(), *index, e)
            }
            Command::InsertElement {
                parent,
                index,
                element,
            } => insert(t, parent.as_deref(), *index, element.clone()),
            Command::RemoveElement { id } => {
                let Location { parent, index } = t.location(id)?;
                let element = t.siblings_mut(parent.as_deref())?.remove(index);
                Ok(Command::InsertElement {
                    parent,
                    index: Some(index),
                    element,
                })
            }
            Command::DuplicateElement {
                id,
                new_id,
                dx_mm,
                dy_mm,
            } => {
                check_finite("offset", &[*dx_mm, *dy_mm])?;
                let Location { parent, index } = t.location(id)?;
                let mut copy = t.siblings(parent.as_deref())?[index].clone();
                let mut ids = IdAllocator::new(t);
                copy.id = match new_id {
                    Some(new_id) => {
                        check_new_id(t, new_id)?;
                        ids.taken.push(new_id.clone());
                        new_id.clone()
                    }
                    None => ids.next(&copy.kind),
                };
                for c in &mut copy.children {
                    c.for_each_mut(&mut |e| e.id = ids.next(&e.kind));
                }
                copy.bounds.x += dx_mm;
                copy.bounds.y += dy_mm;
                insert(t, parent.as_deref(), Some(index + 1), copy)
            }
            Command::SetBounds { id, bounds } => {
                check_bounds(bounds)?;
                let e = element_mut(t, id)?;
                check_shape(&e.id, &e.kind, bounds, &e.children)?;
                let old = std::mem::replace(&mut e.bounds, *bounds);
                Ok(Command::SetBounds {
                    id: id.clone(),
                    bounds: old,
                })
            }
            Command::MoveElement { id, dx_mm, dy_mm } => {
                check_finite("offset", &[*dx_mm, *dy_mm])?;
                let e = element_mut(t, id)?;
                // Inverse holds the old bounds, not the negated delta: x + d - d
                // does not always round-trip in floating point.
                let old = e.bounds;
                e.bounds.x += dx_mm;
                e.bounds.y += dy_mm;
                Ok(Command::SetBounds {
                    id: id.clone(),
                    bounds: old,
                })
            }
            Command::SetSizing { id, sizing } => {
                check_sizing(sizing)?;
                let e = element_mut(t, id)?;
                let old = std::mem::replace(&mut e.sizing, *sizing);
                Ok(Command::SetSizing {
                    id: id.clone(),
                    sizing: old,
                })
            }
            Command::UpdateElement { id, properties } => {
                let e = element_mut(t, id)?;
                let kind = patch_kind(id, &e.kind, properties)?;
                check_shape(&e.id, &kind, &e.bounds, &e.children)?;
                let old = std::mem::replace(&mut e.kind, kind);
                Ok(Command::ReplaceElementKind {
                    id: id.clone(),
                    kind: old,
                })
            }
            Command::ReplaceElementKind { id, kind } => {
                let e = element_mut(t, id)?;
                check_shape(&e.id, kind, &e.bounds, &e.children)?;
                let old = std::mem::replace(&mut e.kind, kind.clone());
                Ok(Command::ReplaceElementKind {
                    id: id.clone(),
                    kind: old,
                })
            }
            Command::RenameElement { id, name } => {
                let e = element_mut(t, id)?;
                let old = std::mem::replace(&mut e.name, name.clone());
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
                let siblings = t.siblings_mut(parent.as_deref())?;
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
                let e = siblings.remove(from);
                siblings.insert(to, e);
                Ok(Command::ReorderElement {
                    id: id.clone(),
                    position: ZPosition::Index(from),
                })
            }
            Command::MoveToParent {
                id,
                parent,
                index,
                bounds,
            } => move_to_parent(t, id, parent.as_deref(), *index, *bounds),
            Command::GroupElements {
                ids,
                id,
                name,
                layout,
            } => {
                let (parent, mut indices) = sibling_indices(t, ids)?;
                let id = id.clone().unwrap_or_else(|| {
                    t.next_element_id(&ElementKind::Frame(FrameProps::default()))
                });
                check_new_id(t, &id)?;
                let siblings = t.siblings(parent.as_deref())?;
                indices.sort_unstable();
                let mut children: Vec<Element> =
                    indices.iter().map(|&i| siblings[i].clone()).collect();
                let Some(b) = arrange::enclosing(children.iter().map(|c| c.bounds)) else {
                    return Err(ModelError::EmptySelection);
                };
                for c in &mut children {
                    c.bounds.x -= b.x;
                    c.bounds.y -= b.y;
                }
                let mut frame = Element::new(
                    id,
                    b,
                    ElementKind::Frame(FrameProps {
                        layout: layout.clone(),
                        ..FrameProps::default()
                    }),
                );
                frame.name = name.clone();
                frame.children = children;
                replace_siblings(t, parent, &indices, vec![frame])
            }
            Command::Ungroup { id } => {
                let e = t
                    .element(id)
                    .ok_or_else(|| ModelError::UnknownElement(id.clone()))?;
                if !e.is_frame() {
                    return Err(ModelError::NotAFrame(id.clone()));
                }
                let (gx, gy) = (e.bounds.x, e.bounds.y);
                let mut children = e.children.clone();
                for c in &mut children {
                    c.bounds.x += gx;
                    c.bounds.y += gy;
                }
                let Location { parent, index } = t.location(id)?;
                replace_siblings(t, parent, &[index], children)
            }
            Command::AutoLayout { ids } => {
                let proposal = arrange::propose_auto_layout(t, ids)?;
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
            Command::SetTape { tape } => Ok(Command::SetTape {
                tape: std::mem::replace(&mut t.tape, tape.clone()),
            }),
            Command::SetRequirements { requirements } => Ok(Command::SetRequirements {
                requirements: std::mem::replace(&mut t.requirements, *requirements),
            }),
            Command::SetLength { length } => Ok(Command::SetLength {
                length: std::mem::replace(&mut t.length, *length),
            }),
            Command::SetMargins { margins } => Ok(Command::SetMargins {
                margins: std::mem::replace(&mut t.margins, *margins),
            }),
            Command::SetHalfCut { enabled } => Ok(Command::SetHalfCut {
                enabled: std::mem::replace(&mut t.half_cut, *enabled),
            }),
            Command::SetDpi { dpi } => {
                check_dpi(*dpi)?;
                Ok(Command::SetDpi {
                    dpi: std::mem::replace(&mut t.dpi, *dpi),
                })
            }
            Command::RenameTemplate { name } => Ok(Command::RenameTemplate {
                name: std::mem::replace(&mut t.name, name.clone()),
            }),
            Command::DescribeTemplate { description } => Ok(Command::DescribeTemplate {
                description: std::mem::replace(&mut t.description, description.clone()),
            }),
            Command::ConvertToTape { tape } => {
                let converted = convert_to_tape(t, tape)?;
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

fn element_mut<'a>(t: &'a mut Template, id: &str) -> Result<&'a mut Element, ModelError> {
    t.element_mut(id)
        .ok_or_else(|| ModelError::UnknownElement(id.to_owned()))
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

/// Checks the rules a single element obeys whatever its place: only frames
/// have children, and a frame's rotation is `r0`.
fn check_shape(
    id: &str,
    kind: &ElementKind,
    bounds: &Bounds,
    children: &[Element],
) -> Result<(), ModelError> {
    let frame = matches!(kind, ElementKind::Frame(_));
    if !frame && !children.is_empty() {
        return Err(ModelError::FrameHasChildren(id.to_owned()));
    }
    if frame && bounds.rotation != Rotation::R0 {
        return Err(ModelError::FrameRotation(id.to_owned()));
    }
    Ok(())
}

/// Checks a subtree for insertion into `t`: ids non-empty and new, bounds
/// finite, children on frames only, frames unrotated.
fn check_subtree(t: &Template, root: &Element) -> Result<(), ModelError> {
    let mut seen = std::collections::BTreeSet::new();
    let mut result = Ok(());
    root.for_each(&mut |e| {
        if result.is_err() {
            return;
        }
        result = (|| {
            check_new_id(t, &e.id)?;
            if !seen.insert(e.id.clone()) {
                return Err(ModelError::DuplicateElement(e.id.clone()));
            }
            check_bounds(&e.bounds)?;
            check_sizing(&e.sizing)?;
            if !e.is_frame() && !e.children.is_empty() {
                return Err(ModelError::ChildrenOutsideFrame(e.id.clone()));
            }
            check_shape(&e.id, &e.kind, &e.bounds, &e.children)
        })();
    });
    result
}

fn check_sizing(s: &Sizing) -> Result<(), ModelError> {
    let limits: Vec<f64> = [s.width, s.height]
        .iter()
        .flat_map(|r| [r.min_mm, r.max_mm])
        .flatten()
        .collect();
    check_finite("sizing", &limits)
}

/// Inserts `e` into `parent` and returns the inverse.
fn insert(
    t: &mut Template,
    parent: Option<&str>,
    index: Option<usize>,
    e: Element,
) -> Result<Command, ModelError> {
    check_subtree(t, &e)?;
    let siblings = t.siblings_mut(parent)?;
    let index = check_insert_index(index, siblings.len())?;
    let id = e.id.clone();
    siblings.insert(index, e);
    Ok(Command::RemoveElement { id })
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
    let siblings = t.siblings(parent.as_deref())?;
    let Some(&last) = indices.last() else {
        return Err(ModelError::EmptySelection);
    };
    // Removing from the top keeps the lower indices valid; the inverse then
    // re-inserts from the bottom up.
    let mut commands: Vec<Command> = indices
        .iter()
        .rev()
        .map(|&i| Command::RemoveElement {
            id: siblings[i].id.clone(),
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

fn move_to_parent(
    t: &mut Template,
    id: &str,
    parent: Option<&str>,
    index: Option<usize>,
    bounds: Option<Bounds>,
) -> Result<Command, ModelError> {
    let from = t.location(id)?;
    if let Some(p) = parent {
        let moved = t
            .element(id)
            .ok_or_else(|| ModelError::UnknownElement(id.to_owned()))?;
        let mut cycle = false;
        moved.for_each(&mut |e| cycle |= e.id == p);
        if cycle {
            return Err(ModelError::ParentCycle {
                id: id.to_owned(),
                parent: p.to_owned(),
            });
        }
    }
    let len = t.siblings(parent)?.len() - usize::from(from.parent.as_deref() == parent);
    let index = check_insert_index(index, len)?;
    let (ox, oy) = t.origin(from.parent.as_deref())?;
    let (nx, ny) = t.origin(parent)?;
    let e = element_mut(t, id)?;
    // Adding the origin difference keeps the bounds bit-exact when the
    // parent stays.
    let new_bounds = bounds.unwrap_or(Bounds {
        x: e.bounds.x + (ox - nx),
        y: e.bounds.y + (oy - ny),
        ..e.bounds
    });
    check_bounds(&new_bounds)?;
    check_shape(id, &e.kind, &new_bounds, &e.children)?;
    let old_bounds = std::mem::replace(&mut e.bounds, new_bounds);
    let element = t.siblings_mut(from.parent.as_deref())?.remove(from.index);
    t.siblings_mut(parent)?.insert(index, element);
    Ok(Command::MoveToParent {
        id: id.to_owned(),
        parent: from.parent,
        index: Some(from.index),
        bounds: Some(old_bounds),
    })
}

fn check_insert_index(index: Option<usize>, len: usize) -> Result<usize, ModelError> {
    match index {
        None => Ok(len),
        Some(i) if i <= len => Ok(i),
        Some(i) => Err(ModelError::IndexOutOfRange { index: i, max: len }),
    }
}

fn check_finite(what: &str, values: &[f64]) -> Result<(), ModelError> {
    if values.iter().all(|v| v.is_finite()) {
        Ok(())
    } else {
        Err(ModelError::InvalidValue {
            what: what.to_owned(),
            reason: "expected finite numbers".to_owned(),
        })
    }
}

fn check_dpi(dpi: u32) -> Result<(), ModelError> {
    let supported = resolutions();
    if supported.contains(&dpi) {
        return Ok(());
    }
    let list: Vec<String> = supported.iter().map(u32::to_string).collect();
    Err(ModelError::UnsupportedResolution {
        dpi,
        expected: list.join(" or "),
    })
}

fn check_bounds(f: &Bounds) -> Result<(), ModelError> {
    check_finite("bounds", &[f.x, f.y, f.w, f.h])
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

/// Applies an RFC 7386 JSON merge patch, except that an object whose tag key
/// (`type`, `mode`) changes is rebuilt from the patch alone: keys of the old
/// variant would be unknown fields of the new one.
fn merge_patch(target: &mut Value, patch: &Value) {
    let Value::Object(patch) = patch else {
        *target = patch.clone();
        return;
    };
    let variant_changed = TAG_KEYS.iter().any(|key| {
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
                merge_patch(obj.entry(k.clone()).or_insert(Value::Null), v);
            }
        }
    }
}

fn patch_kind(
    id: &str,
    kind: &ElementKind,
    properties: &Map<String, Value>,
) -> Result<ElementKind, ModelError> {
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

/// Returns the command that makes `tape` the target tape of `t` designed
/// for `dpi`: with `scale` and another printable height at `dpi`
/// ([`reference_height_mm`]), [`Command::ConvertToTape`] scales the layout
/// with it; else [`Command::SetTape`] keeps the layout. A width no profile
/// of `dpi` takes also gives `SetTape`, which validation then reports.
pub fn tape_command(t: &Template, tape: TapeSpec, dpi: u32, scale: bool) -> Command {
    let heights = (
        reference_height_mm(&t.tape, dpi),
        reference_height_mm(&tape, dpi),
    );
    let rescale = matches!(heights, (Some(a), Some(b)) if !widths_match(a, b));
    if scale && rescale {
        Command::ConvertToTape { tape }
    } else {
        Command::SetTape { tape }
    }
}

/// Returns whether two tape specs hold the same tape: width within
/// rounding, media and colours equal.
fn same_tape(a: &TapeSpec, b: &TapeSpec) -> bool {
    widths_match(a.width_mm, b.width_mm)
        && a.media == b.media
        && a.tape_color == b.tape_color
        && a.text_color == b.text_color
}

/// Returns the command that adapts `t` to a printer: its loaded `tape` and
/// the resolution of its `profile`. One [`Command::Batch`] (one undo step)
/// of [`Command::SetDpi`] when the resolution differs, then
/// [`tape_command`] at the printer's resolution when the tape differs; the
/// layout stays in mm across the resolution change and scales with the
/// tape only with `scale`. `None` when tape and resolution already match.
pub fn adapt_to_printer(
    t: &Template,
    tape: &TapeSpec,
    profile: &DeviceProfile,
    scale: bool,
) -> Option<Command> {
    let dpi = profile.dpi();
    let mut commands = Vec::new();
    if t.dpi != dpi {
        commands.push(Command::SetDpi { dpi });
    }
    if !same_tape(&t.tape, tape) {
        commands.push(tape_command(t, tape.clone(), dpi, scale));
    }
    (!commands.is_empty()).then_some(Command::Batch { commands })
}

/// Returns a copy of `t` converted to `tape`, scaled by the ratio of the
/// printable heights of the two widths at the template's resolution
/// ([`crate::reference_profile`]).
pub fn convert_to_tape(t: &Template, tape: &TapeSpec) -> Result<Template, ModelError> {
    check_dpi(t.dpi)?;
    let height = |tape: &TapeSpec| {
        reference_height_mm(tape, t.dpi).ok_or(ModelError::UnsupportedTapeWidth {
            width_mm: tape.width_mm,
            dpi: t.dpi,
        })
    };
    let s = height(tape)? / height(&t.tape)?;
    let mut out = t.clone();
    out.tape = tape.clone();
    // Child bounds are relative to their parent's origin, so scaling all
    // stored bounds about their own origin scales the absolute bounds too.
    out.for_each_element_mut(|e| {
        let f = &mut e.bounds;
        f.x *= s;
        f.y *= s;
        f.w *= s;
        f.h *= s;
        e.kind.scale(s);
        e.sizing.scale(s);
    });
    if let LabelLength::Fixed { mm } = &mut out.length {
        let margins = t.margins.leading_mm + t.margins.trailing_mm;
        *mm = (*mm - margins) * s + margins;
    }
    Ok(out)
}
