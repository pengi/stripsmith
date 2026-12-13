//! Layout-derived values of commands that clients may leave out.
//!
//! Some commands move elements out of an auto-layout frame or need the
//! boxes of auto-placed elements. The model cannot compute those values: they
//! come from the laid-out label. Clients may omit them; [`complete_commands`]
//! lays the template out and fills them in before the commands apply, so the
//! model stays pure and the stored inverse holds concrete values.
//!
//! Filled in when absent:
//! - `set_layout` turning the layout off: a placement per child;
//! - `ungroup` of an auto-layout frame in a free parent: a placement per
//!   child;
//! - `group_elements` without layout in an auto-layout parent: a placement
//!   per element;
//! - `move_to_parent` into a free parent where the stored tree gives no
//!   position: `position`, and `size` when a rule is fill;
//! - `auto_layout`: the box of each element whose box depends on layout.
//!
//! Placements keep hug and fixed rules; a fill axis becomes fixed at its
//! resolved size.

use std::collections::HashMap;

use stripsmith_model::{
    Arrangement, Axis, Bounds, ChildBounds, Command, ElementKind, ElementRef, FreeRule, Placement,
    Point, Size, SizeRule, Template, WhenMissing,
};
use stripsmith_render::MeasuredLabel;

use crate::data::Row;
use crate::error::Result;

/// Rounds to 1e-6 mm: differences of resolved boxes carry float tails that
/// would otherwise end up in the template.
fn micro(v: f64) -> f64 {
    (v * 1e6).round() / 1e6
}

/// Returns the row the layout of filled-in values uses: `row`, completed by
/// each field's default, else its name for a required field, else nothing
/// (empty text).
pub fn layout_row(template: &Template, row: Option<&Row>) -> Row {
    let mut out = row.cloned().unwrap_or_default();
    for f in &template.fields {
        if out.get(&f.name).is_some_and(|v| !v.is_null()) {
            continue;
        }
        let value = match &f.when_missing {
            WhenMissing::Default(v) => v.clone(),
            WhenMissing::Required => f.name.clone(),
            WhenMissing::Empty => continue,
        };
        out.insert(f.name.clone(), value.into());
    }
    out
}

/// Resolved boxes of one laid-out state of a template, in label
/// coordinates.
struct Boxes(HashMap<String, Bounds>);

impl Boxes {
    fn new(m: MeasuredLabel) -> Self {
        Self(
            m.bounds
                .into_iter()
                .map(|b| (b.element_id, b.bounds))
                .collect(),
        )
    }

    fn absolute(&self, id: &str) -> Option<Bounds> {
        self.0.get(id).copied()
    }

    /// Returns the box of `id` relative to the top-left corner of `parent`
    /// (`None`: the label).
    fn relative(&self, id: &str, parent: Option<&str>) -> Option<Bounds> {
        let b = self.absolute(id)?;
        let origin = match parent {
            Some(p) => self.absolute(p)?.position(),
            None => Point::default(),
        };
        Some(Bounds::new(
            micro(b.x - origin.x),
            micro(b.y - origin.y),
            b.width,
            b.height,
        ))
    }
}

/// Lays out templates for [`complete_commands`].
pub trait Measure {
    /// Returns the label `template` lays out to for the completion row.
    fn measure(&mut self, template: &Template) -> Result<MeasuredLabel>;
}

impl<F: FnMut(&Template) -> Result<MeasuredLabel>> Measure for F {
    fn measure(&mut self, template: &Template) -> Result<MeasuredLabel> {
        self(template)
    }
}

/// Returns `commands` with the layout-derived values they leave out filled
/// in (see the module documentation), each from the template as the
/// commands before it leave it. `measure` lays a template out; it runs only
/// when a command needs it.
///
/// A command that fails to apply ends the completion: it and the commands
/// after it return unchanged, so applying them reports the model's error.
pub fn complete_commands(
    template: &Template,
    commands: Vec<Command>,
    measure: &mut dyn Measure,
) -> Result<Vec<Command>> {
    let mut c = Completer {
        scratch: template.clone(),
        boxes: None,
        failed: false,
        measure,
    };
    commands.into_iter().map(|cmd| c.complete(cmd)).collect()
}

struct Completer<'a> {
    /// The template as the commands completed so far leave it.
    scratch: Template,
    /// Layout of `scratch`, computed on first need.
    boxes: Option<Boxes>,
    failed: bool,
    measure: &'a mut dyn Measure,
}

impl Completer<'_> {
    fn boxes(&mut self) -> Result<&Boxes> {
        if self.boxes.is_none() {
            let m = self.measure.measure(&self.scratch)?;
            self.boxes = Some(Boxes::new(m));
        }
        Ok(self.boxes.as_ref().expect("laid out above"))
    }

    /// Fills in `cmd` and applies it to the scratch template.
    fn complete(&mut self, cmd: Command) -> Result<Command> {
        if self.failed {
            return Ok(cmd);
        }
        let cmd = match cmd {
            Command::Batch { commands } => {
                let commands = commands
                    .into_iter()
                    .map(|c| self.complete(c))
                    .collect::<Result<Vec<_>>>()?;
                return Ok(Command::Batch { commands });
            }
            cmd => self.fill(cmd)?,
        };
        if cmd.apply(&mut self.scratch).is_err() {
            self.failed = true;
        }
        self.boxes = None;
        Ok(cmd)
    }

    fn fill(&mut self, cmd: Command) -> Result<Command> {
        Ok(match cmd {
            Command::SetLayout {
                id,
                layout: None,
                mut placements,
            } => {
                let children = auto_children(&self.scratch, &id);
                self.add_placements(&children, Some(&id), &mut placements)?;
                Command::SetLayout {
                    id,
                    layout: None,
                    placements,
                }
            }
            Command::Ungroup { id, mut placements } => {
                let parent_free = self
                    .scratch
                    .location(&id)
                    .ok()
                    .and_then(|l| self.scratch.children(l.parent.as_deref()).ok())
                    .is_some_and(|s| !s.is_auto());
                if parent_free {
                    let children = auto_children(&self.scratch, &id);
                    self.add_placements(&children, Some(&id), &mut placements)?;
                }
                Command::Ungroup { id, placements }
            }
            Command::GroupElements {
                ids,
                id,
                name,
                layout: None,
                mut placements,
            } => {
                let parent = ids
                    .first()
                    .and_then(|first| self.scratch.location(first).ok())
                    .map(|l| l.parent);
                if let Some(parent) = parent
                    && self
                        .scratch
                        .children(parent.as_deref())
                        .is_ok_and(|s| s.is_auto())
                {
                    self.add_placements(&ids, parent.as_deref(), &mut placements)?;
                }
                Command::GroupElements {
                    ids,
                    id,
                    name,
                    layout: None,
                    placements,
                }
            }
            Command::MoveToParent {
                id,
                parent,
                index,
                position: None,
                size,
            } => {
                let (position, size) = self.move_placement(&id, parent.as_deref(), size)?;
                Command::MoveToParent {
                    id,
                    parent,
                    index,
                    position,
                    size,
                }
            }
            Command::AutoLayout { ids, mut bounds } => {
                let need: Vec<(String, Option<String>)> = ids
                    .iter()
                    .filter(|id| !bounds.iter().any(|b| &b.id == *id))
                    .filter_map(|id| {
                        let e = self.scratch.element(id)?;
                        let parent = self.scratch.location(id).ok()?.parent;
                        depends_on_layout(e).then(|| (id.clone(), parent))
                    })
                    .collect();
                if !need.is_empty() {
                    let boxes = self.boxes()?;
                    bounds.extend(need.iter().filter_map(|(id, parent)| {
                        Some(ChildBounds {
                            id: id.clone(),
                            bounds: boxes.relative(id, parent.as_deref())?,
                        })
                    }));
                }
                Command::AutoLayout { ids, bounds }
            }
            cmd => cmd,
        })
    }

    /// Adds a placement relative to `parent` for each of `ids` that has
    /// none.
    fn add_placements(
        &mut self,
        ids: &[String],
        parent: Option<&str>,
        placements: &mut Vec<Placement>,
    ) -> Result<()> {
        let missing: Vec<(String, Size<SizeRule>)> = ids
            .iter()
            .filter(|id| !placements.iter().any(|p| &p.id == *id))
            .filter_map(|id| Some((id.clone(), self.scratch.element(id)?.size())))
            .collect();
        if missing.is_empty() {
            return Ok(());
        }
        let boxes = self.boxes()?;
        placements.extend(missing.into_iter().filter_map(|(id, size)| {
            let b = boxes.relative(&id, parent)?;
            Some(Placement {
                position: b.position(),
                size: has_fill(size).then(|| free_size(size, b)),
                id,
            })
        }));
        Ok(())
    }

    /// Returns the position and size rules of [`Command::MoveToParent`]
    /// for element `id` moving into `parent`, filled in where the model
    /// cannot compute them.
    fn move_placement(
        &mut self,
        id: &str,
        parent: Option<&str>,
        size: Option<Size<SizeRule>>,
    ) -> Result<(Option<Point>, Option<Size<SizeRule>>)> {
        let t = &self.scratch;
        let (Some(e), Ok(target), Ok(from)) = (t.element(id), t.children(parent), t.location(id))
        else {
            return Ok((None, size));
        };
        if target.is_auto() {
            return Ok((None, size));
        }
        let same_free = from.parent.as_deref() == parent && e.position().is_some();
        let stored = matches!(
            (t.absolute_position(id), t.origin(parent)),
            (Some(_), Ok(Some(_)))
        );
        let current = e.size();
        let needs_size = size.is_none() && has_fill(current);
        if (same_free || stored) && !needs_size {
            return Ok((None, size));
        }
        let boxes = self.boxes()?;
        let Some(b) = boxes.relative(id, parent) else {
            return Ok((None, size));
        };
        let position = (!(same_free || stored)).then(|| b.position());
        let size = match size {
            Some(s) => Some(s),
            None if needs_size => Some(free_size(current, b).into()),
            None => None,
        };
        Ok((position, size))
    }
}

/// Returns the children of frame `id` when it has an auto layout.
fn auto_children(t: &Template, id: &str) -> Vec<String> {
    match t.node(id).map(|n| &n.kind) {
        Some(ElementKind::Frame(f)) if matches!(f.arrangement, Arrangement::Auto { .. }) => f
            .arrangement
            .children()
            .iter()
            .map(|c| c.id().to_owned())
            .collect(),
        _ => Vec::new(),
    }
}

/// Returns whether the box of `e` in its parent depends on layout: an
/// auto-layout parent places it, or a size needs measuring.
fn depends_on_layout(e: ElementRef<'_>) -> bool {
    e.position().is_none() || e.known_size(Axis::X).is_none() || e.known_size(Axis::Y).is_none()
}

fn has_fill(size: Size<SizeRule>) -> bool {
    matches!(size.width, SizeRule::Fill(_)) || matches!(size.height, SizeRule::Fill(_))
}

/// Returns `size` for a free parent: fill axes fixed at the resolved size
/// of `b`, other rules unchanged.
fn free_size(size: Size<SizeRule>, b: Bounds) -> Size<FreeRule> {
    let rule = |axis: Axis| match size.get(axis) {
        SizeRule::Fill(_) => FreeRule::Fixed(micro(b.extent(axis))),
        r => r.to_free().expect("fill handled above"),
    };
    Size {
        width: rule(Axis::X),
        height: rule(Axis::Y),
    }
}
