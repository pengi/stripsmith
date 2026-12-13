# Template format

> Draft for review (2026-12-13). The code on `feat/dynamic-layout` still
> reads and writes the previous version 3 layout (`bounds`, `sizing`,
> `_mm` names); the implementation follows this text once it is agreed.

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
higher ones; older files are converted on load, and saving writes version 3.
`stripsmith schema` prints the JSON Schema of the template.

| Version | Change |
|---------|--------|
| 1 | The template names a printer model (`device`). |
| 2 | The template states its resolution (`dpi`) instead. |
| 3 | Element tree, `frame` kind, size rules and auto layout; names without units or abbreviations. |

## Conventions

Names carry no unit. Each quantity has one unit:

| Quantity | Unit |
|----------|------|
| Lengths and coordinates | millimetres |
| Font size | points (1/72 inch) |
| Resolution | dots per inch |
| QR module size | printer dots |
| QR quiet zone | modules |
| Rotation | degrees, clockwise |

Names are written out (`width`, not `w`). Every key is either one parameter
or an object of parameters; for example `stroke` is an object with `width`,
used by frame outlines and lines alike.

A key holds only what its mode needs. Where a value has modes, the key is
either a number for the plain fixed case or an object with `mode` and the
parameters of that mode:

```json
"height": 12
"height": {"mode": "hug", "max": 20}
```

Absent keys take the default listed in the tables below.

## Template

```json
{
  "name": "Room label",
  "description": "",
  "resolution": 180,
  "tape": {"width": 24, "media": "laminated", "color": "white", "text_color": "black"},
  "enforce": {"media": true, "color": true, "text_color": true},
  "length": {"mode": "auto", "min": 20},
  "margins": {"leading": 2, "trailing": 2},
  "half_cut": true,
  "fields": [],
  "elements": []
}
```

| Key | Default | Meaning |
|-----|---------|---------|
| `name` | required | Display name. |
| `description` | `""` | Free text. |
| `resolution` | `180` | Resolution the label is designed for: `180` (PT-P750W, PT-H500, PT-E families) or `360` (PT-P900 family). Selects the printable area. |
| `tape` | required | Tape the template is designed for, see below. |
| `enforce` | all `true` | Tape attributes checked against the loaded cassette at print time: `media`, `color`, `text_color`. The tape width is always checked. |
| `length` | `{"mode": "auto", "min": 0}` | Label length along the tape, margins included. A number is a fixed length. `{"mode": "auto", "min"}` is the margins plus the extent of the laid-out content, at least `min`. |
| `margins` | `{"leading": 2, "trailing": 2}` | Blank tape before and after the content. |
| `half_cut` | `true` | Half cut between labels of one job (laminated tape only). |
| `fields` | `[]` | Inputs that `{{ name }}` placeholders refer to. |
| `elements` | `[]` | Top-level elements in draw order. |

### Tape

| Key | Default | Values |
|-----|---------|--------|
| `width` | required | Nominal tape width, e.g. `12`, `24`. |
| `media` | `"laminated"` | `laminated`, `non_laminated`, `fabric`, `flexible_id`, `satin`, `heat_shrink`, `heat_shrink_3to1`, or `{"other": "<vendor name>"}`. |
| `color` | `"white"` | Tape colour, see below. |
| `text_color` | `"black"` | Colour the cassette prints. |

Colours: `white`, `clear`, `black`, `red`, `blue`, `yellow`, `green`, `gold`,
`silver`, `orange`, `pink`, `purple`, `brown`, `grey`, `navy`, `light_blue`,
`lime_green`, `fluorescent_orange`, `fluorescent_yellow`, `fluorescent_green`,
`fluorescent_pink`, `matte_white`, `matte_clear`, `matte_silver`,
`satin_gold`, `satin_silver`, or `{"other": "<vendor name>"}`.

### Fields

```json
{"name": "room", "label": "Room", "description": "", "when_missing": "required"}
```

| Key | Default | Meaning |
|-----|---------|---------|
| `name` | required | Identifier in placeholders: letters, digits and `_`, not starting with a digit. |
| `label` | `""` | Label in input forms. |
| `description` | `""` | Help text. |
| `when_missing` | `"empty"` | Value when a data row has none: `"empty"` (empty text), `"required"` (the row fails to bind), or `{"default": "<text>"}`. Previews use the default when there is one. |

## Coordinates

`x` runs along the tape from the end of the leading margin, `y` across the
tape from the top of the printable area. A child's position is relative to
the top-left corner of its parent frame, so moving a frame moves its
children.

## Elements

```json
{
  "id": "text-1",
  "name": "Room",
  "position": {"x": 0, "y": 3},
  "size": {"width": {"mode": "hug"}, "height": {"mode": "hug"}},
  "kind": {"type": "text", "content": "{{ room }}", "size": 20}
}
```

| Key | Meaning |
|-----|---------|
| `id` | Unique in the whole tree, prefixed by kind (`text-1`). |
| `name` | Optional display name for the outline. |
| `position` | Top-left corner, `{x, y}`. Present for elements placed freely: at the top level and in frames without `layout`. Absent in frames with `layout`, which place their children. |
| `size` | `{width, height}`, one size rule per axis. |
| `kind` | Content: an object with `type` and the properties of that kind. |

Drawing is depth-first. Later siblings draw over earlier ones, and a frame
draws its outline and fill before its children.

### Size rules

| Rule | Size |
|------|------|
| number | Fixed size. |
| `{"mode": "hug", "min", "max"}` | The natural size of the content. |
| `{"mode": "fill", "min", "max"}` | The space of an auto-layout parent: along its direction, the space left, shared among the `fill` children; across it, the parent's inner size. While the parent hugs, the element counts with its content size, then takes the parent's space: a row with `fill` width in a hugging column spans the column's widest line. Only in frames with `layout`. |

`min` and `max` are optional and limit the resolved size.

`hug` takes the natural size of:

- text with a fixed font `size`;
- QR codes with a fixed `module_size`;
- frames with children: the extent of the children plus the padding.

Other elements have no natural size; a `hug` rule on them acts as fixed at
its `min`, or 0, and validation reports it.

## Kinds

### Text

```json
{
  "type": "text",
  "content": "{{ room }}",
  "font": {"family": "sans-serif", "weight": 700, "italic": false},
  "size": 20,
  "align": {"horizontal": "left", "vertical": "center"},
  "line_spacing": 1,
  "rotation": 0
}
```

| Key | Default | Meaning |
|-----|---------|---------|
| `content` | `""` | Template text; `\n` starts a new line. |
| `font` | `{"family": "sans-serif", "weight": 400, "italic": false}` | Family name or generic family (`sans-serif`, `serif`, `monospace`); CSS weight 100 to 900. Bundle fonts first, then system fonts. |
| `size` | `{"mode": "fit_box", "max": 72}` | A number is the font size. `{"mode": "fit_box", "max"}` is the largest size up to `max` at which the text fits the element's box. |
| `align` | `{"horizontal": "left", "vertical": "center"}` | Text position in the box: `left`, `center`, `right`; `top`, `center`, `bottom`. |
| `line_spacing` | `1` | Line height as a multiple of the font size. |
| `rotation` | `0` | `0`, `90`, `180` or `270`. The box stays axis-aligned; at `90` and `270` the text runs along the box's height. |

### Barcode

```json
{"type": "barcode", "data": "{{ id }}", "symbology": "code128", "show_text": true, "rotation": 0}
```

| Key | Default | Meaning |
|-----|---------|---------|
| `data` | `""` | Template text. |
| `symbology` | `"code128"` | `code128`, `code39`, `code93`, `codabar`, `ean13`, `ean8`, `upc_a`, `upc_e`, `itf` (interleaved 2 of 5). |
| `show_text` | `true` | Prints the human-readable text below the bars. |
| `rotation` | `0` | As for text. |

### QR code

```json
{"type": "qr", "data": "{{ url }}", "error_correction": "medium", "module_size": 3, "quiet_zone": 4, "rotation": 0}
```

| Key | Default | Meaning |
|-----|---------|---------|
| `data` | `""` | Template text. |
| `error_correction` | `"medium"` | `low`, `medium`, `quartile`, `high` (about 7, 15, 25, 30 % recoverable). |
| `module_size` | `{"mode": "fit_box"}` | A number, 1 to 8, is printer dots per module: the code keeps its size and is centred in the box. `{"mode": "fit_box"}` takes the largest whole number of dots at which the code fits the box. |
| `quiet_zone` | `4` | Blank modules on each side inside the box, 0 to 4. ISO/IEC 18004 asks for 4; with less, keep the surroundings clear. |
| `rotation` | `0` | As for text. |

### Image

```json
{"type": "image", "asset": "assets/logo.svg", "fit": "contain", "dither": "threshold", "invert": false, "rotation": 0}
```

| Key | Default | Meaning |
|-----|---------|---------|
| `asset` | `""` | Bundle path, a template (e.g. `assets/{{ icon }}.svg`). |
| `fit` | `"contain"` | `contain` (inside the box, keeping aspect ratio), `cover` (covers the box, keeping aspect ratio, cropping), `stretch`. |
| `dither` | `"threshold"` | Conversion to 1 bit: `threshold` (50 %), `floyd_steinberg`, `none` (any non-transparent pixel prints). |
| `invert` | `false` | Swaps black and white after conversion. |
| `rotation` | `0` | As for text. |

### Line

```json
{"type": "line", "direction": "horizontal", "stroke": {"width": 0.3}}
```

| Key | Default | Meaning |
|-----|---------|---------|
| `direction` | `"horizontal"` | Path through the box: `horizontal` and `vertical` through its centre, `diagonal_down` (top-left to bottom-right), `diagonal_up`. |
| `stroke` | `{"width": 0.3}` | Line stroke. |

### Frame

```json
{
  "type": "frame",
  "stroke": {"width": 0.3},
  "fill": false,
  "corner_radius": 1,
  "layout": {"direction": "horizontal", "gap": 1.4, "justify": "start", "align": "baseline"},
  "children": []
}
```

| Key | Default | Meaning |
|-----|---------|---------|
| `stroke` | absent | Outline drawn inside the box. Absent: no outline. |
| `fill` | `false` | Fills the box. |
| `corner_radius` | `0` | Radius of the outline and fill corners. |
| `layout` | absent | Auto layout of the children. Absent: the children carry a `position`. |
| `children` | `[]` | Child elements in draw order. |

A frame is the only element with children. A bare `{"type": "frame"}` is an
invisible container. The editor's rectangle tool creates an empty frame with
a 0.3 mm outline; Group selection and Auto layout wrap elements in frames
without outline.

### Stroke

| Key | Meaning |
|-----|---------|
| `width` | Stroke width. |

### Auto layout

`layout` arranges the children of a frame in one line.

```json
{
  "direction": "horizontal",
  "gap": 1.5,
  "padding": {"left": 1, "right": 1, "top": 1, "bottom": 1},
  "justify": "start",
  "align": "center"
}
```

| Key | Default | Meaning |
|-----|---------|---------|
| `direction` | required | `horizontal`: a row, left to right along the tape. `vertical`: a column, top to bottom. |
| `gap` | `0` | Space between consecutive children along the direction. |
| `padding` | all `0` | Space between the frame's box and its children: `left`, `right`, `top`, `bottom`. |
| `justify` | `"start"` | Distribution along the direction: `start`, `center`, `end`, `space_between` (first child at the start, last at the end, equal space between; `gap` is the least space). Takes effect when the frame has space left. |
| `align` | `"start"` | Position of each child across the direction: `start`, `center`, `end`; in a `horizontal` layout also `baseline` (first text baselines on one line). |

## Rendering

The renderer binds each data row and lays out the tree for that row, so
hugged content changes sizes and positions per row. With an auto `length`
the label length follows the laid-out content. `measure_labels` (MCP)
returns the per-row length and the resolved box of every element,
`{x, y, width, height}` in label coordinates, without drawing.

## Conversion of older files

Loading converts versions 1 and 2, and version 3 files written before this
layout, in one pass:

| Old | New |
|-----|-----|
| `device` (v1) | `resolution` of that printer family |
| `dpi` | `resolution` |
| `requirements.enforce_media`, `enforce_tape_color`, `enforce_text_color` | `enforce.media`, `enforce.color`, `enforce.text_color` |
| `tape.width_mm`, `tape.tape_color` | `tape.width`, `tape.color` |
| `length` `{"mode": "fixed", "mm"}`, `{"mode": "auto", "min_mm"}` | number, `{"mode": "auto", "min"}` |
| `margins.leading_mm`, `trailing_mm` | `margins.leading`, `trailing` |
| field `default`, `required` | `when_missing`: `{"default"}` when a default exists, else `"required"` or `"empty"` |
| `frame` or `bounds` `{x, y, w, h, rotation}` | `position {x, y}` (only under a free parent), fixed `size` axes from `w`, `h`; `rotation` moves into the kind (dropped for frames and lines) |
| `sizing` `{mode, min_mm, max_mm}` per axis | `size` rule per axis; `fill` outside an auto-layout parent becomes fixed |
| kind `rect` | `frame` with `stroke {width}` (0.3 when absent) |
| kind `group` | `frame` |
| `stroke_mm`, `corner_radius_mm` | `stroke {width}` (absent when 0), `corner_radius` |
| text `size` `{"mode": "points", "pt"}`, `{"mode": "fit_frame", "max_pt"}` | number, `{"mode": "fit_box", "max"}` |
| text `align_h`, `align_v` | `align {horizontal, vertical}` |
| qr `ecc`, `module_dots` (absent: fit) | `error_correction`, `module_size` (absent: `fit_box`) |
| layout `gap_mm`, `padding.*_mm` | `gap`, `padding.*` |
| `align: "baseline"` in a vertical layout | `start` |

Ids such as `rect-3` or `group-2` stay as they are.

## Example

A room label. The outer frame has a fixed height, the printable height of
24 mm tape at 180 dpi, and centres the text block vertically. The `Lines`
column and the `Location` row hug their content, so the label length follows
the longest line.

```json
{
  "name": "Room label",
  "resolution": 180,
  "tape": {"width": 24},
  "length": {"mode": "auto", "min": 20},
  "fields": [{"name": "room"}, {"name": "rack"}, {"name": "shelf"}],
  "elements": [
    {
      "id": "group-1", "name": "Centre",
      "position": {"x": 0, "y": 0},
      "size": {"width": {"mode": "hug"}, "height": 18.06},
      "kind": {
        "type": "frame",
        "layout": {"direction": "horizontal", "justify": "center", "align": "center"},
        "children": [
          {
            "id": "group-2", "name": "Lines",
            "size": {"width": {"mode": "hug"}, "height": {"mode": "hug"}},
            "kind": {
              "type": "frame",
              "layout": {"direction": "vertical", "gap": 0.4},
              "children": [
                {
                  "id": "text-1", "name": "Room",
                  "size": {"width": {"mode": "hug"}, "height": {"mode": "hug"}},
                  "kind": {
                    "type": "text", "content": "{{ room }}",
                    "font": {"family": "sans-serif", "weight": 700},
                    "size": 20
                  }
                },
                {
                  "id": "group-3", "name": "Location",
                  "size": {"width": {"mode": "hug"}, "height": {"mode": "hug"}},
                  "kind": {
                    "type": "frame",
                    "layout": {"direction": "horizontal", "gap": 1.4, "align": "baseline"},
                    "children": [
                      {
                        "id": "text-2", "name": "Rack",
                        "size": {"width": {"mode": "hug"}, "height": {"mode": "hug"}},
                        "kind": {
                          "type": "text", "content": "{{ rack }}",
                          "font": {"family": "sans-serif", "italic": true},
                          "size": 14
                        }
                      },
                      {
                        "id": "text-3", "name": "Shelf",
                        "size": {"width": {"mode": "hug"}, "height": {"mode": "hug"}},
                        "kind": {"type": "text", "content": "{{ shelf }}", "size": 14}
                      }
                    ]
                  }
                }
              ]
            }
          }
        ]
      }
    }
  ]
}
```

Examples in the repository:

- `examples/pantry.strip` with `examples/pantry.csv`: fixed length, elements
  without layout.
- `examples/room-label.strip` with `examples/room-label.csv`: nested column
  and baseline-aligned row, vertically centred.
- `examples/asset-tag.strip` with `examples/asset-tag.csv`: outlined row
  with a QR code, text and an icon placeholder.
