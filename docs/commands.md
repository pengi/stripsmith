# Editing commands

The editor, the MCP `apply_commands` tool and the `stripsmith-app` API edit
a template with the same commands. A command is a JSON object whose `op`
names the operation. Applying a command returns the inverse command, which
undo stores. A failing command leaves the template unchanged; `batch`
applies several commands as one step and applies none if one fails.

Elements form a tree (see [template_format.md](template_format.md)).
`parent` names a `frame` element; absent, it names the top level. `index`
counts among the parent's children; absent, the element goes on top of its
siblings. Positions are as stored: a child's `position` is relative to the
top-left corner of its parent. A `position` is `{"x", "y"}` in mm; a `size`
is `{"width", "height"}` with one size rule per axis (see
[template_format.md](template_format.md#size-rules)).

Placement is typed. A free parent (the top level, or a frame without
`layout`) stores a `position` for each child. An auto-layout frame places
its children itself, so its children have no `position`, and `fill` size
rules need an auto-layout parent. A command that supplies the wrong kind of
placement fails.

`stripsmith schema` prints the JSON Schema of all commands.

## Element commands

| `op` | Properties | Effect |
|------|------------|--------|
| `add_element` | `kind`, `size`, `position?`, `name?`, `id?`, `index?`, `parent?` | Adds an element to `parent`. `position` is required in a free parent and refused in an auto-layout frame. Without `id`, generates `<type>-<n>`. |
| `insert_element` | `element`, `parent?`, `index?` | Inserts an element with its whole subtree. The element has a `position` exactly when the parent is free. Every id in the subtree must be new. |
| `remove_element` | `id` | Removes an element with its subtree. |
| `duplicate_element` | `id`, `new_id?`, `dx?`, `dy?` | Copies an element with its subtree directly above the original. In a free parent the copy moves by `dx` and `dy` (mm, default 0); an auto-layout parent refuses an offset. Descendants get generated ids. |
| `set_position` | `id`, `position` | Sets the position of an element in a free parent. |
| `move_element` | `id`, `dx`, `dy` | Moves an element in a free parent by a delta in mm; its children move with it. |
| `set_size` | `id`, `size` | Sets the size rules of an element. `fill` needs an auto-layout parent. |
| `update_element` | `id`, `properties` | Merges `properties` into the element's kind (JSON merge patch, RFC 7386): `null` resets a key to its default. Also sets `rotation` and, on a frame with `layout`, fields of the layout. A frame keeps its children and keeps `layout` present or absent. |
| `replace_element_kind` | `id`, `kind` | Replaces the kind and all its properties. A frame with children stays a frame with the same children and layout. |
| `rename_element` | `id`, `name?` | Sets the display name (not the id). |
| `reorder_element` | `id`, `position` | Moves the element among its siblings: `"front"`, `"back"` or `{"index": n}`. |

`remove_element`, `duplicate_element`, `set_position` and `move_element` act
on the whole subtree: removal deletes the children, duplication copies them
with generated ids, moving shifts them with their parent. A frame's
rotation must be `r0`.

## Tree and layout commands

| `op` | Properties | Effect |
|------|------------|--------|
| `move_to_parent` | `id`, `parent?`, `index?`, `position?`, `size?` | Moves an element with its subtree into `parent`. In a free parent, `position` (relative to the new parent) places the element; absent, it keeps its place on the label, which needs the stored positions of its old and new parent. An auto-layout parent refuses `position`. `size` replaces the size rules; absent, they stay. |
| `set_layout` | `id`, `layout?`, `placements?` | Switches the arrangement of a frame's children. `layout` on a frame without one: the children lose their positions and keep their size rules. `layout` absent or `null` on a frame with one: each child takes its entry in `placements`. `layout` on a frame with one: replaces the whole layout (`update_element` merges single fields). |
| `group_elements` | `ids`, `id?`, `name?`, `layout?`, `placements?` | Wraps sibling elements in a new frame without outline or fill that hugs them, at the place of the topmost of them. They keep their order, sizes and, without `layout`, their position on the label. With `layout` the frame places them. In an auto-layout parent without `layout`, each element needs a `placements` entry. Without `id`, generates `frame-<n>`. |
| `ungroup` | `id`, `placements?` | Replaces a frame with its children. In a free parent they keep their position on the label; the children of an auto-layout frame each need a `placements` entry. An empty frame is removed. |
| `auto_layout` | `ids`, `bounds?` | Wraps sibling elements in auto-layout frames inferred from their boxes: rows of elements side by side along the tape (`horizontal`) and, for more than one line, a column of the lines (`vertical`). Texts with a fixed font size and the new frames hug their content. A single element stays unchanged. |

A `placements` entry is `{"id", "position", "size?"}`: the child's position
in the frame it moves into, relative to its current parent, and, for a
child with a `fill` axis, the size rules to use there (absent: the current
rules, which must not be `fill`). A `bounds` entry of `auto_layout` is
`{"id", "bounds": {"x", "y", "width", "height"}}`, the resolved box of an
element relative to its current parent.

### Values from the laid-out label

The model cannot compute `placements`, `bounds`, and the `position` and
`size` of `move_to_parent` where they depend on layout. Through the
workspace (the editor, the MCP `apply_commands` tool, `stripsmith-app`) they
are optional: when absent, the workspace lays the label out for a data row
and fills them in before the command applies, so the stored inverse holds
concrete values. The MCP tool takes the row as `row`; without it, each
field uses its default, else its placeholder text (`{{ name }}`) for a
required field, else empty text. The workspace fills in:

- `set_layout` that removes the layout: a placement per child;
- `ungroup` of an auto-layout frame in a free parent: a placement per
  child;
- `group_elements` without `layout` in an auto-layout parent: a placement
  per element;
- `move_to_parent` into a free parent where the stored tree gives no
  position: `position`, and `size` when a rule is `fill`;
- `auto_layout`: the box of each element whose box depends on layout.

A placement keeps `hug` and fixed rules; a `fill` axis becomes fixed at its
resolved size.

Examples:

```json
{"op": "add_element", "parent": "frame-1",
 "kind": {"type": "text", "content": "{{ name }}", "size": 14},
 "size": {"width": 30, "height": 5},
 "position": {"x": 0, "y": 0}}

{"op": "add_element", "parent": "row-1",
 "kind": {"type": "text", "content": "{{ unit }}", "size": {"mode": "fit_box", "max": 20}},
 "size": {"width": {"mode": "fill"}, "height": {"mode": "hug"}}}

{"op": "group_elements", "ids": ["qr-1", "text-1"], "name": "Tag",
 "layout": {"direction": "horizontal", "gap": 1.5, "align": "center"}}

{"op": "set_size", "id": "text-1",
 "size": {"width": {"mode": "hug", "max": 40}, "height": {"mode": "hug"}}}

{"op": "set_layout", "id": "frame-1", "layout": null}

{"op": "auto_layout", "ids": ["text-1", "text-2", "qr-1"]}
```

A rectangle is a frame with an outline:

```json
{"op": "add_element", "kind": {"type": "frame", "stroke": {"width": 0.3}},
 "position": {"x": 32, "y": 0}, "size": {"width": 12, "height": 6}}
```

## Other commands

Fields: `add_field` (`field`, `index?`), `update_field` (`name`,
`properties`, a JSON merge patch), `replace_field` (`name`, `field`),
`remove_field` (`name`). Renaming a field does not rewrite placeholders that
use the old name.

Media (see [template_format.md](template_format.md#media)):

| `op` | Properties | Effect |
|------|------------|--------|
| `update_media` | `properties` | Merges `properties` into the `media` object (JSON merge patch): `null` resets a key to its default. A different `type`, or `system.type`, starts from that variant's defaults. When the patch changes `type`, `size`, `resolution`, `material.type` or `system` of `brother_ptouch` tape and sets no `printable`, `printable.size` follows the pin table. A `brother_ptouch` resolution must be 180 or 360. The layout stays. |
| `set_media` | `media` | Replaces the `media` object. The layout stays. |
| `convert_media` | `media` | Replaces the `media` object and scales the layout by the ratio of the printable sizes across the feed: positions, fixed sizes, size limits, strokes, corner radii, layout spacing and font sizes scale uniformly about the canvas origin. Margins stay as given; a fixed tape length scales its content part. |

```json
{"op": "update_media", "properties": {"size": 12}}
{"op": "update_media", "properties": {"length": {"mode": "auto", "min": 30}}}
```

On `page` and `label_sheet` media, a patch changes only the keys it names,
down to one side of the margins:

```json
{"op": "update_media", "properties": {"columns": 4}}
{"op": "update_media", "properties": {"label_margins": {"top": 2}, "gap": {"x": 1.5}}}
```

A change between `page` and `label_sheet` is a change of `type`: the patch
holds `width` and `height`, for a label sheet also `columns` and `rows`, and
the keys it leaves out (`resolution`, `output`, margins) take their defaults,
not the values of the old media.

```json
{"op": "update_media", "properties":
 {"type": "label_sheet", "width": 210, "height": 297, "columns": 3, "rows": 8}}
```

The orientation follows from `width` and `height`. A patch that swaps them
leaves the other keys as they are in the design view. To turn the paper with
everything on it, the patch also swaps `columns` and `rows`, and `gap.x` and
`gap.y`, and moves each margin along: from portrait to landscape, `top`
becomes `left`, `right` becomes `top`, `bottom` becomes `right` and `left`
becomes `bottom`.

The MCP tool `use_printer_paper` and `Workspace::use_printer_paper` set the
paper size and margins a page printer reports, as one `set_media` step.

Template: `rename_template` (`name`), `describe_template` (`description`),
`replace_template` (`template`).

`batch` (`commands`) applies several commands as one step.

## Measuring

The MCP tool `measure_labels {doc, rows?}` resolves the layout of each data
row without drawing. It returns `length` (margins included) and the
resolved `bounds` `{x, y, width, height}` of every element, depth-first in draw order, in absolute mm
from the end of the leading margin and the top of the printable area. A row
that cannot render returns `error`. In Rust,
`Workspace::measure_labels` and `Renderer::measure_labels` return the same.
