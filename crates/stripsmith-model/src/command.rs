use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::element::{Element, ElementKind, Frame};
use crate::error::ModelError;
use crate::profile::{DeviceProfile, reference_height_mm, resolutions};
use crate::tape::{Requirements, TapeSpec, widths_match};
use crate::template::{Field, LabelLength, Margins, Template, is_valid_field_name};

/// Target z-position of an element. The last element draws on top.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ZPosition {
    /// On top of all other elements.
    Front,
    /// Below all other elements.
    Back,
    /// At this index in `elements` (0 is the bottom).
    Index(usize),
}

/// Edit of a template. GUI, CLI and MCP apply the same commands.
///
/// [`Command::apply`] returns the inverse command, which restores the exact
/// prior state; undo stacks store those inverses.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "op", rename_all = "snake_case", deny_unknown_fields)]
pub enum Command {
    /// Adds an element. Without `id`, generates `<type>-<n>`; without
    /// `index`, places it on top.
    AddElement {
        kind: ElementKind,
        frame: Frame,
        #[serde(default)]
        name: Option<String>,
        #[serde(default)]
        id: Option<String>,
        #[serde(default)]
        index: Option<usize>,
    },
    /// Removes an element.
    RemoveElement { id: String },
    /// Copies an element directly above the original, offset by the deltas.
    DuplicateElement {
        id: String,
        #[serde(default)]
        new_id: Option<String>,
        #[serde(default)]
        dx_mm: f64,
        #[serde(default)]
        dy_mm: f64,
    },
    /// Sets position, size and rotation of an element.
    SetFrame { id: String, frame: Frame },
    /// Moves an element by a delta in mm.
    MoveElement { id: String, dx_mm: f64, dy_mm: f64 },
    /// Merges `properties` into the element's kind (JSON merge patch, RFC
    /// 7386): given keys change, `null` resets a key to its default. A
    /// different `type` (or `mode` of a nested object) starts from that
    /// variant's defaults.
    UpdateElement {
        id: String,
        properties: Map<String, Value>,
    },
    /// Replaces the element's kind and all its properties.
    ReplaceElementKind { id: String, kind: ElementKind },
    /// Sets the display name of an element (not its id).
    RenameElement {
        id: String,
        #[serde(default)]
        name: Option<String>,
    },
    /// Moves an element in the z-order.
    ReorderElement { id: String, position: ZPosition },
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
    /// heights: frames, stroke widths and font sizes scale uniformly about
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
            Command::RemoveElement { .. } => "remove_element",
            Command::DuplicateElement { .. } => "duplicate_element",
            Command::SetFrame { .. } => "set_frame",
            Command::MoveElement { .. } => "move_element",
            Command::UpdateElement { .. } => "update_element",
            Command::ReplaceElementKind { .. } => "replace_element_kind",
            Command::RenameElement { .. } => "rename_element",
            Command::ReorderElement { .. } => "reorder_element",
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
                frame,
                name,
                id,
                index,
            } => {
                check_frame(frame)?;
                let id = id.clone().unwrap_or_else(|| t.next_element_id(kind));
                check_new_id(t, &id)?;
                let index = check_insert_index(*index, t.elements.len())?;
                t.elements.insert(
                    index,
                    Element {
                        id: id.clone(),
                        name: name.clone(),
                        frame: *frame,
                        kind: kind.clone(),
                    },
                );
                Ok(Command::RemoveElement { id })
            }
            Command::RemoveElement { id } => {
                let index = t.element_index(id)?;
                let e = t.elements.remove(index);
                Ok(Command::AddElement {
                    kind: e.kind,
                    frame: e.frame,
                    name: e.name,
                    id: Some(e.id),
                    index: Some(index),
                })
            }
            Command::DuplicateElement {
                id,
                new_id,
                dx_mm,
                dy_mm,
            } => {
                check_finite("offset", &[*dx_mm, *dy_mm])?;
                let index = t.element_index(id)?;
                let mut copy = t.elements[index].clone();
                let new_id = new_id
                    .clone()
                    .unwrap_or_else(|| t.next_element_id(&copy.kind));
                check_new_id(t, &new_id)?;
                copy.id = new_id.clone();
                copy.frame.x += dx_mm;
                copy.frame.y += dy_mm;
                t.elements.insert(index + 1, copy);
                Ok(Command::RemoveElement { id: new_id })
            }
            Command::SetFrame { id, frame } => {
                check_frame(frame)?;
                let e = element_mut(t, id)?;
                let old = std::mem::replace(&mut e.frame, *frame);
                Ok(Command::SetFrame {
                    id: id.clone(),
                    frame: old,
                })
            }
            Command::MoveElement { id, dx_mm, dy_mm } => {
                check_finite("offset", &[*dx_mm, *dy_mm])?;
                let e = element_mut(t, id)?;
                // Inverse is the old frame, not the negated delta: x + d - d
                // does not always round-trip in floating point.
                let old = e.frame;
                e.frame.x += dx_mm;
                e.frame.y += dy_mm;
                Ok(Command::SetFrame {
                    id: id.clone(),
                    frame: old,
                })
            }
            Command::UpdateElement { id, properties } => {
                let e = element_mut(t, id)?;
                let kind = patch_kind(id, &e.kind, properties)?;
                let old = std::mem::replace(&mut e.kind, kind);
                Ok(Command::ReplaceElementKind {
                    id: id.clone(),
                    kind: old,
                })
            }
            Command::ReplaceElementKind { id, kind } => {
                let e = element_mut(t, id)?;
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
                let from = t.element_index(id)?;
                let last = t.elements.len() - 1;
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
                let e = t.elements.remove(from);
                t.elements.insert(to, e);
                Ok(Command::ReorderElement {
                    id: id.clone(),
                    position: ZPosition::Index(from),
                })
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

fn check_frame(f: &Frame) -> Result<(), ModelError> {
    check_finite("frame", &[f.x, f.y, f.w, f.h])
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
    for e in &mut out.elements {
        let f = &mut e.frame;
        f.x *= s;
        f.y *= s;
        f.w *= s;
        f.h *= s;
        e.kind.scale(s);
    }
    if let LabelLength::Fixed { mm } = &mut out.length {
        let margins = t.margins.leading_mm + t.margins.trailing_mm;
        *mm = (*mm - margins) * s + margins;
    }
    Ok(out)
}
