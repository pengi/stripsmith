# Template format

A template is a `.strip` ZIP file or a directory with the same layout.

```text
mimetype         first ZIP entry, stored: application/vnd.stripsmith.template+zip
manifest.json    format, format_version, generator, main
template.json    the template
assets/...       images and symbols
fonts/...        embedded fonts
thumbnail.png    optional preview
```

`manifest.json` holds `"format": "stripsmith-template"` and `format_version`.
The current version is 3. The reader accepts versions 1 to 3 and rejects
higher ones; older versions are upgraded on load, and saving writes
version 3. `stripsmith schema` prints the JSON Schema of the template.

| Version | Change |
|---------|--------|
| 1 | The template names a printer model (`device`). |
| 2 | The template states its resolution (`dpi`) instead. |
| 3 | Element tree (`children`), `frame` kind, `sizing`, and element geometry named `bounds`. A flat version 2 element list is a valid version 3 tree. |

Loading converts older names in every element, nested ones included, for
files of any version (version 3 files from development builds carry them
too):

- the geometry key `frame` becomes `bounds`;
- kind `rect` becomes `frame`; a rect without `stroke_mm` gets the former
  default 0.3 mm, and a rotation other than `r0` becomes `r0`, since it never
  changed how a rect drew;
- kind `group` becomes `frame`.

Ids such as `rect-3` or `group-2` stay as they are.

## Template

| Field | Meaning |
|-------|---------|
| `name`, `description` | Display texts. |
| `dpi` | Resolution the label is designed for, 180 or 360. |
| `tape` | `width_mm`, `media`, `tape_color`, `text_color`. |
| `requirements` | Which tape attributes the print check enforces. |
| `length` | `{"mode": "fixed", "mm"}` or `{"mode": "auto", "min_mm"}`. |
| `margins` | `leading_mm` and `trailing_mm` of blank tape. |
| `half_cut` | Half cut between labels of one job. |
| `fields` | Input fields; `{{ name }}` placeholders take their values. |
| `elements` | Top-level elements in draw order. |

All lengths are millimetres. Coordinates start at the end of the leading
margin (`x`, along the tape) and at the top of the printable area (`y`,
across the tape).

## Elements

An element has an `id` unique in the whole tree, an optional `name`, a
`bounds`, optional `sizing`, a `kind` and, for frames, `children`.

```json
{
  "id": "text-1",
  "name": "Room",
  "bounds": {"x": 0, "y": 0, "w": 40, "h": 7.5, "rotation": "r0"},
  "sizing": {"width": {"mode": "hug"}, "height": {"mode": "hug"}},
  "kind": {"type": "text", "content": "{{ room }}"}
}
```

Kinds: `text`, `barcode`, `qr`, `image`, `frame` and `line`.
The properties of each kind are in the JSON Schema.

Drawing is depth-first. Later siblings draw over earlier ones, and a frame
draws its own stroke and fill before its children.

### Tree

Only `frame` elements have `children`. Top-level bounds are in label
coordinates. A child's bounds are relative to the origin (`x`, `y`) of its
parent's bounds, so moving a frame moves its children.

### Frame

```json
{"type": "frame", "layout": null, "stroke_mm": 0.3, "fill": false, "corner_radius_mm": 1.0}
```

A frame draws a rectangle filling its bounds, outline and fill, below its
children. `stroke_mm` is the outline width, drawn inside the bounds;
the default 0 draws no outline, so a bare `{"type": "frame"}` is an
invisible container. Its rotation is `r0`. Without `layout`, the children
keep their bounds. `layout` is an auto layout.

The editor's rectangle tool creates an empty frame with a 0.3 mm outline;
Group selection and Auto layout wrap elements in frames without outline.

### Sizing

`sizing` has one rule per axis: `width` (`x`) and `height` (`y`). Absent
sizing is fixed on both axes.

```json
{"width": {"mode": "hug", "max_mm": 40}, "height": {"mode": "fixed"}}
```

| Mode | Size |
|------|------|
| `fixed` | The `w` (width) or `h` (height) of `bounds`. |
| `hug` | The natural size of the content. |
| `fill` | The space left on the main axis of an auto-layout parent, shared among its `fill` children; on the cross axis, the parent's inner size. A parent that hugs on that axis counts the element with its content size, then the element takes the parent's space: a row with `fill` width in a hugging column spans the column's widest line. Outside an auto-layout parent, acts as `fixed`. |

`min_mm` and `max_mm` limit the resolved size of `hug` and `fill`.

`hug` takes effect on:

- text with `"size": {"mode": "points", "pt": ...}`;
- QR codes with `module_dots`;
- frames with children: the extent of the children plus the padding.

Other kinds, empty frames, and text sized with `fit_frame` have no natural
size and act as `fixed`.

### Auto layout

`layout` of a frame arranges its children in one line.

```json
{
  "direction": "horizontal",
  "gap_mm": 1.5,
  "padding": {"left_mm": 1, "right_mm": 1, "top_mm": 1, "bottom_mm": 1},
  "justify": "start",
  "align": "center"
}
```

| Property | Values | Meaning |
|----------|--------|---------|
| `direction` | `horizontal`, `vertical` | Main axis: a row (left to right, along the tape) or a column (top to bottom). |
| `gap_mm` | number | Space between consecutive children on the main axis. |
| `padding` | `left_mm`, `right_mm`, `top_mm`, `bottom_mm` | Space between the frame's bounds and its children, per side. |
| `justify` | `start`, `center`, `end`, `space_between` | Distribution on the main axis. `space_between` puts the first child at the start and the last at the end with equal space between; `gap_mm` is the least space. |
| `align` | `start`, `center`, `end`, `baseline` | Position of each child on the cross axis. `baseline` puts the first text baselines on one line and applies to `horizontal` only; `vertical` treats it as `start`. |

Inside an auto-layout frame, the stored `x` and `y` of each child, and `w`
and `h` on its `hug` or `fill` axes, are hints. The layout replaces them at
render time.

### Rendering

The renderer binds each data row and lays out the tree for that row, so
hugged content changes sizes and positions per row. With `"length": {"mode":
"auto"}` the label length follows the laid-out content: margins plus the
extent of the elements, at least `min_mm`. `measure_labels` (MCP) returns the
per-row length and resolved bounds without drawing.

## Example

A room label. The outer frame has a fixed height: the printable height of
24 mm tape (18.06 mm at 180 dpi) and centres the text block vertically. The
`Lines` column and the `Location` row hug their content, so the label length
follows the longest line.

```json
{
  "name": "Room label",
  "dpi": 180,
  "tape": {"width_mm": 24.0, "media": "laminated", "tape_color": "white", "text_color": "black"},
  "length": {"mode": "auto", "min_mm": 20.0},
  "margins": {"leading_mm": 2.0, "trailing_mm": 2.0},
  "fields": [{"name": "room"}, {"name": "rack"}, {"name": "shelf"}],
  "elements": [
    {
      "id": "group-1", "name": "Centre",
      "bounds": {"x": 0, "y": 0, "w": 40, "h": 18.06},
      "sizing": {"width": {"mode": "hug"}, "height": {"mode": "fixed"}},
      "kind": {"type": "frame", "layout": {"direction": "horizontal", "justify": "center", "align": "center"}},
      "children": [
        {
          "id": "group-2", "name": "Lines",
          "bounds": {"x": 0, "y": 3, "w": 40, "h": 12},
          "sizing": {"width": {"mode": "hug"}, "height": {"mode": "hug"}},
          "kind": {"type": "frame", "layout": {"direction": "vertical", "gap_mm": 0.4, "align": "start"}},
          "children": [
            {
              "id": "text-1", "name": "Room",
              "bounds": {"x": 0, "y": 0, "w": 40, "h": 7.5},
              "sizing": {"width": {"mode": "hug"}, "height": {"mode": "hug"}},
              "kind": {
                "type": "text", "content": "{{ room }}",
                "font": {"family": "sans-serif", "weight": 700, "italic": false},
                "size": {"mode": "points", "pt": 20}
              }
            },
            {
              "id": "group-3", "name": "Location",
              "bounds": {"x": 0, "y": 7.9, "w": 40, "h": 5},
              "sizing": {"width": {"mode": "hug"}, "height": {"mode": "hug"}},
              "kind": {"type": "frame", "layout": {"direction": "horizontal", "gap_mm": 1.4, "align": "baseline"}},
              "children": [
                {
                  "id": "text-2", "name": "Rack",
                  "bounds": {"x": 0, "y": 0, "w": 20, "h": 5},
                  "sizing": {"width": {"mode": "hug"}, "height": {"mode": "hug"}},
                  "kind": {
                    "type": "text", "content": "{{ rack }}",
                    "font": {"family": "sans-serif", "weight": 400, "italic": true},
                    "size": {"mode": "points", "pt": 14}
                  }
                },
                {
                  "id": "text-3", "name": "Shelf",
                  "bounds": {"x": 0, "y": 0, "w": 20, "h": 5},
                  "sizing": {"width": {"mode": "hug"}, "height": {"mode": "hug"}},
                  "kind": {"type": "text", "content": "{{ shelf }}", "size": {"mode": "points", "pt": 14}}
                }
              ]
            }
          ]
        }
      ]
    }
  ]
}
```

The shortened properties (`requirements`, `half_cut`, field `label`, and so
on) take their defaults when absent; the files in `examples/` spell them out.

Examples:

- `examples/pantry.strip` with `examples/pantry.csv`: fixed length, elements
  without layout.
- `examples/room-label.strip` with `examples/room-label.csv`: nested stack
  and baseline-aligned row, vertically centred.
- `examples/asset-tag.strip` with `examples/asset-tag.csv`: bordered row
  with a QR code, text and an icon placeholder.
