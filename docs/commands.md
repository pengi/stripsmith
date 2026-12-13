# Editing commands

The editor, the MCP `apply_commands` tool and the `stripsmith-app` API edit
a template with the same commands. A command is a JSON object whose `op`
names the operation. Applying a command returns the inverse command, which
undo stores. A failing command leaves the template unchanged; `batch`
applies several commands as one step and applies none if one fails.

Elements form a tree (see [template_format.md](template_format.md)).
`parent` names a `frame` element; absent, it names the top level. `index`
counts among the parent's children; absent, the element goes on top of its
siblings. Bounds are as stored: a child's bounds are relative to its
parent's origin.

`stripsmith schema` prints the JSON Schema of all commands.

## Tree and layout commands

| `op` | Properties | Effect |
|------|------------|--------|
| `add_element` | `kind`, `bounds`, `name?`, `id?`, `index?`, `parent?` | Adds an element to `parent`. Without `id`, generates `<type>-<n>`. |
| `insert_element` | `element`, `parent?`, `index?` | Inserts an element with its whole subtree. Every id in the subtree must be new. |
| `group_elements` | `ids`, `id?`, `name?`, `layout?` | Wraps sibling elements in a new frame without outline or fill, at the place of the topmost of them. The frame's bounds enclose theirs; they keep their order and position on the label. Without `id`, generates `frame-<n>`. |
| `ungroup` | `id` | Replaces a frame with its children, which keep their position on the label. An empty frame is removed. |
| `move_to_parent` | `id`, `parent?`, `index?`, `bounds?` | Moves an element with its subtree into `parent`. Re-bases the stored bounds so the element keeps its position on the label; given `bounds` are stored as is. |
| `set_sizing` | `id`, `sizing` | Sets the `width` and `height` size rules of an element. Hug on a text needs a point size: send `update_element` with `"size": {"mode": "points", "pt": ...}` in the same batch. |
| `auto_layout` | `ids` | Wraps sibling elements in auto-layout frames inferred from their positions: rows of elements side by side (`Row`) and, for more than one line, a column of the lines (`Stack`). Texts with a size in points and the new frames hug their content. A single element stays unchanged. |

Examples:

```json
{"op": "add_element", "parent": "frame-1",
 "kind": {"type": "text", "content": "{{ name }}", "size": {"mode": "points", "pt": 14}},
 "bounds": {"x": 0, "y": 0, "w": 30, "h": 5}}

{"op": "group_elements", "ids": ["qr-1", "text-1"], "name": "Tag",
 "layout": {"direction": "horizontal", "gap_mm": 1.5, "align": "center"}}

{"op": "set_sizing", "id": "text-1",
 "sizing": {"width": {"mode": "hug", "max_mm": 40}, "height": {"mode": "hug"}}}

{"op": "auto_layout", "ids": ["text-1", "text-2", "qr-1"]}
```

`remove_element`, `duplicate_element`, `move_element` and `set_bounds` act on
the whole subtree: removal deletes the children, duplication copies them
with generated ids, moving shifts them with their parent. A frame's
rotation must be `r0`.

A rectangle is a frame with an outline:

```json
{"op": "add_element", "kind": {"type": "frame", "stroke_mm": 0.3},
 "bounds": {"x": 32, "y": 0, "w": 12, "h": 6}}
```

## Other commands

Elements: `remove_element`, `duplicate_element`, `set_bounds`,
`move_element`, `update_element`, `replace_element_kind`, `rename_element`,
`reorder_element`.

Fields: `add_field`, `update_field`, `replace_field`, `remove_field`.

Template: `set_tape`, `set_requirements`, `set_length`, `set_margins`,
`set_half_cut`, `set_dpi`, `rename_template`, `describe_template`,
`convert_to_tape`, `replace_template`.

## Measuring

The MCP tool `measure_labels {doc, rows?}` resolves the layout of each data
row without drawing. It returns `length_mm` (margins included) and the
resolved bounds of every element, depth-first in draw order, in absolute mm
from the end of the leading margin and the top of the printable area. A row
that cannot render returns `error`. In Rust,
`Workspace::measure_labels` and `Renderer::measure_labels` return the same.
