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
The current version is 3. The reader accepts version 3 only and refuses
others; saving writes version 3. `stripsmith schema` prints the JSON Schema
of the template.

| Version | Change |
|---------|--------|
| 1 | The template names a printer model (`device`). |
| 2 | The template states its resolution (`dpi`) instead. |
| 3 | Element tree, `frame` kind, size rules and auto layout; names without units or abbreviations; one `media` object. |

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
  "media": {
    "type": "tape",
    "size": 24,
    "printable": {"size": 18.06},
    "length": {"mode": "auto", "min": 20},
    "system": {"type": "brother_ptouch"}
  },
  "fields": [],
  "elements": []
}
```

| Key | Default | Meaning |
|-----|---------|---------|
| `name` | required | Display name. |
| `description` | `""` | Free text. |
| `media` | required | Tape, label, page or label sheet the template is designed for, see below. |
| `fields` | `[]` | Inputs that `{{ name }}` placeholders refer to. |
| `elements` | `[]` | Top-level elements in draw order. |

## Media

`media` describes what the design is laid out on: its type, size,
direction in the design view, resolution, material and printer system, and
which of these are checked against the loaded media at print time.

`width` and `height` always mean horizontal and vertical in the design
view, as for frames. Tape is orientation-neutral: `size` runs across the
feed and `length` along it.

Horizontal `tape` with system `brother_ptouch` renders for tape printers,
and `page` renders for page printers. `label_sheet` renders as one label of
the sheet and prints as whole sheets on page printers. Other media parse,
save and validate; validation reports them as unsupported
(`unsupported_media`).

### Tape

A continuous roll, cut to length per label.

```json
"media": {
  "type": "tape",
  "size": 24,
  "printable": {"size": 18.06},
  "length": {"mode": "auto", "min": 20},
  "margins": {"leading": 2, "trailing": 2},
  "orientation": "horizontal",
  "resolution": 180,
  "material": {"type": "laminated", "color": "white", "text_color": "black"},
  "system": {"type": "brother_ptouch", "half_cut": true},
  "enforce": {"size": true, "system": true,
              "material": {"type": true, "color": true, "text_color": true}}
}
```

| Key | Default | Meaning |
|-----|---------|---------|
| `type` | required | `"tape"`. |
| `size` | required | Nominal tape size across the feed, e.g. `12`, `24`. |
| `printable` | required | `{"size"}`: the printable band across the feed, centred on the tape. It is the design canvas across the tape. |
| `length` | `{"mode": "auto", "min": 0}` | Label length along the feed, margins included. A number is a fixed length. `{"mode": "auto", "min"}` is the margins plus the extent of the laid-out content, at least `min`. |
| `margins` | `{"leading": 2, "trailing": 2}` | Blank tape before and after the content along the feed. |
| `orientation` | `"horizontal"` | Direction the tape runs in the design view, see [Coordinates](#coordinates). |
| `resolution` | `180` | Dots per inch the design is tuned for. |
| `material` | `{"type": "laminated", "color": "white", "text_color": "black"}` | See [Material](#material). |
| `system` | absent | Printer system, see [System](#system). Absent: generic media. |
| `enforce` | all `true` | See [Enforce](#enforce). |

For `brother_ptouch`, `printable.size` is the printable height of the pin
table of the tape size, material family (tape or heat-shrink tube) and
resolution, rounded down to 0.01 mm: 9.87 mm for 12 mm tape and 18.06 mm
for 24 mm tape at 180 dpi. Commands that change the tape size, material
type, resolution or system fill it in from the table. Validation warns
(`printable_size_mismatch`) when a stored value differs from the table by
0.01 mm or more.

### Label

A fixed-size die-cut label.

```json
"media": {
  "type": "label",
  "width": 102,
  "height": 152,
  "margins": {"left": 2, "right": 2, "top": 2, "bottom": 2},
  "corner_radius": 3,
  "orientation": "vertical",
  "resolution": 203,
  "material": {"type": "paper", "color": "white", "text_color": "black"},
  "enforce": {"size": true, "system": true,
              "material": {"type": true, "color": true, "text_color": true}}
}
```

| Key | Default | Meaning |
|-----|---------|---------|
| `type` | required | `"label"`. |
| `width` | required | Horizontal size in the design view. |
| `height` | required | Vertical size in the design view. |
| `margins` | all `0` | Unprintable edges: `left`, `right`, `top`, `bottom`. |
| `corner_radius` | `0` | Corner radius of the die-cut shape, for the preview. |
| `orientation` | `"horizontal"` | Direction the label feeds in the design view. |
| `resolution` | `180` | As for tape. |
| `material` | as for tape | See [Material](#material). |
| `system` | absent | See [System](#system). |
| `enforce` | all `true` | See [Enforce](#enforce). |

A label's length along the feed is its `width` (horizontal) or `height`
(vertical). Validation requires positive sizes and margins smaller than
the size.

### Page

A sheet of white paper on a page printer (A4, Letter, ...), printed in
black.

```json
"media": {
  "type": "page",
  "width": 210,
  "height": 297,
  "margins": {"left": 5, "right": 5, "top": 5, "bottom": 5},
  "resolution": 300,
  "output": "vector"
}
```

| Key | Default | Meaning |
|-----|---------|---------|
| `type` | required | `"page"`. |
| `width` | required | Horizontal size in the design view; larger than `height` for a landscape page. |
| `height` | required | Vertical size in the design view. |
| `margins` | all `5` | Unprintable edges of the printer: `left`, `right`, `top`, `bottom`. Ink outside them is clipped. |
| `resolution` | `300` | Dots per inch of the design grid: QR modules and barcode bars snap to it, dot-based checks count in it, and raster output prints at it. |
| `output` | `"vector"` | How pages go to the printer. `vector`: a PDF with text as glyph outlines, shapes as paths and images in grey; a printer without PDF gets a raster at `resolution` (or its own resolution) with a warning. `raster`: a bitmap at `resolution`, as PWG raster when the printer takes it, else as an image PDF. |

Page printers take the short edge first, so the orientation follows from
the shape: a portrait or square page feeds its top edge first
(`vertical`), a landscape page its left edge (`horizontal`) and prints
turned 90° clockwise on the sheet. A page has no material, system or
enforcement keys; nothing is compared at print time. Validation requires
positive sizes and margins smaller than the size.

### Label sheet

A sheet of white paper on a page printer, as for [Page](#page), with a grid
of equal labels. The template designs one label, and each data row prints
one label. A job fills every sheet from its first label: left to right,
then down, in the design view. The editor's canvas and a preview of one data
row show a single label; `stripsmith preview` and the `sheet` parameter of
the MCP tool `render_preview` draw whole sheets. Labels on a
sheet print at their size: a printer that does not let a job turn scaling
off prints with a warning.

A reference sheet shows whether the labels land on the sheet. It is one page
on normal paper to hold against an unprinted label sheet: "Print reference
sheet" in the editor's Media panel, `stripsmith reference-sheet`, or the MCP
tool `print_reference_sheet`. It shows the borders of the labels, drawn on
through the sheet margins as far as the printer prints, and in every label
its number, its column and row, and a box 5 mm inside its edge. Labels with
a side of 10 mm or less have no box, and text that does not fit at 4 pt is
left out. The page prints with the paper, output, resolution and scaling of
a label job, so an offset or scaling of the printer shows on it as on the
labels.

```json
"media": {
  "type": "label_sheet",
  "width": 210,
  "height": 297,
  "columns": 3,
  "rows": 8,
  "gap": {"x": 2, "y": 0},
  "sheet_margins": {"left": 7, "right": 7, "top": 12, "bottom": 13},
  "label_margins": {"left": 2, "right": 2, "top": 1, "bottom": 1},
  "resolution": 300,
  "output": "vector"
}
```

| Key | Default | Meaning |
|-----|---------|---------|
| `type` | required | `"label_sheet"`. |
| `width` | required | Horizontal size of the sheet in the design view; larger than `height` for a landscape sheet. |
| `height` | required | Vertical size of the sheet in the design view. |
| `columns` | required | Labels across the width, at least 1. |
| `rows` | required | Labels down the height, at least 1. |
| `gap` | all `0` | Blank space between neighbouring labels: `x` between columns, `y` between rows. |
| `sheet_margins` | all `0` | Space at the edges of the sheet outside the label area: `left`, `right`, `top`, `bottom`. |
| `label_margins` | all `0` | Unused space inside every label: `left`, `right`, `top`, `bottom`. |
| `resolution` | `300` | As for a page. |
| `output` | `"vector"` | As for a page. |

The size of a label follows from the other keys and is not stored. Per axis
it is the size of the sheet minus both sheet margins and the gaps, divided
by the number of labels; the usable area is the label minus its margins. In
the example a label is (210 - 14 - 2 × 2) / 3 = 64 mm wide and
(297 - 25) / 8 = 34 mm high, with a usable area of 60 × 32 mm.

The orientation follows from the shape of the sheet, not of the label.
Material, system and enforcement keys do not exist, as for a page.
Validation requires positive sizes of the sheet, the label and the usable
area, and margins and gaps of at least 0.

### Material

| Key | Default | Values |
|-----|---------|--------|
| `type` | `"laminated"` | `laminated`, `non_laminated`, `fabric`, `flexible_id`, `satin`, `heat_shrink` (tube 2:1), `heat_shrink_3to1`, `paper`, or `{"other": "<vendor name>"}`. |
| `color` | `"white"` | Media colour, see below. |
| `text_color` | `"black"` | Colour the printer produces. |

Colours: `white`, `clear`, `black`, `red`, `blue`, `yellow`, `green`, `gold`,
`silver`, `orange`, `pink`, `purple`, `brown`, `grey`, `navy`, `light_blue`,
`lime_green`, `fluorescent_orange`, `fluorescent_yellow`, `fluorescent_green`,
`fluorescent_pink`, `matte_white`, `matte_clear`, `matte_silver`,
`satin_gold`, `satin_silver`, or `{"other": "<vendor name>"}`.

### System

An object with `type` and the settings of that system. One system exists:

| `type` | Key | Default | Meaning |
|--------|-----|---------|---------|
| `brother_ptouch` | `half_cut` | `true` | Half cut between labels of one job (laminated tape only). |

### Enforce

Attributes checked against the loaded media at print time.

| Key | Default | Meaning |
|-----|---------|---------|
| `size` | `true` | Media size. A Brother tape of another print width stays refused: the driver checks it. |
| `system` | `true` | Printer system. With one system, no mismatch arises yet. |
| `material` | all `true` | `type`, `color`, `text_color` of the material. A mismatch prints only when the print allows it. |

### Fields

```json
{"name": "room", "description": "Room number on the door sign", "when_missing": "required"}
```

| Key | Default | Meaning |
|-----|---------|---------|
| `name` | required | Identifier in placeholders: letters, digits and `_`, not starting with a digit. |
| `description` | `""` | Note on the field, such as the values it takes. |
| `when_missing` | `"empty"` | Value when a data row has none: `"empty"` (empty text), `"required"` (the row does not print, see below), or `{"default": "<text>"}`. Previews use the default when there is one. |

A required field has no value when the row lacks it, or holds `null`, empty
text or only white space. Such a row renders but does not print:

- Text shows the placeholder, `{{ room }}`, in place of the value, and its
  source where a filter or operator cannot take text. Barcodes, QR codes and
  images stay blank.
- Previews draw a red frame with a light red fill over the box of each
  affected element.
- Rendering and validation report a `missing_value` error per affected
  element.
- A print job with such a row is refused as a whole, before anything is sent.

Older files may contain a `label` in a field. Reading ignores it; saving
does not write it.

## Coordinates

`x` runs to the right and `y` down in the design view, from the top-left
corner of the printable canvas:

| Media | Canvas | `x` = 0 | `y` = 0 |
|-------|--------|---------|---------|
| Horizontal tape | `length` minus margins wide, `printable.size` high | End of the leading margin | Top of the printable band |
| Vertical tape | `printable.size` wide, `length` minus margins high | Left of the printable band | End of the leading margin |
| Label, page | `width` and `height` minus the margins | Inside the left margin | Inside the top margin |
| Label sheet | Usable area of one label | Inside the left label margin | Inside the top label margin |

A horizontal medium feeds left to right, a vertical one top to bottom. A
child's position is relative to the top-left corner of its parent frame,
so moving a frame moves its children.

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

On tape darker than its ink (white on black, gold on black, white on red), the barcode prints inverted so scanners see dark bars on a light ground: ink fills the quiet zones and the spaces, the bars stay tape-coloured, and the human-readable text prints in ink as usual.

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

On tape darker than its ink, the QR code prints inverted: ink fills the quiet zone and the light modules, the dark modules stay tape-coloured, and a `quiet_zone` of 0 gives a `missing_quiet_zone` warning.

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
| `direction` | required | `horizontal`: a row, left to right. `vertical`: a column, top to bottom. |
| `gap` | `0` | Space between consecutive children along the direction. |
| `padding` | all `0` | Space between the frame's box and its children: `left`, `right`, `top`, `bottom`. |
| `justify` | `"start"` | Distribution along the direction: `start`, `center`, `end`, `space_between` (first child at the start, last at the end, equal space between; `gap` is the least space). Takes effect when the frame has space left. |
| `align` | `"start"` | Position of each child across the direction: `start`, `center`, `end`; in a `horizontal` layout also `baseline` (first text baselines on one line). |

## Rendering

The renderer binds each data row and lays out the tree for that row, so
hugged content changes sizes and positions per row. With an auto tape
`length` the label length follows the laid-out content. `measure_labels` (MCP)
returns the per-row length and the resolved box of every element,
`{x, y, width, height}` in label coordinates, without drawing.

## Example

A room label. The outer frame has a fixed height, the printable size of
24 mm tape at 180 dpi, and centres the text block vertically. The `Lines`
column and the `Location` row hug their content, so the label length follows
the longest line.

```json
{
  "name": "Room label",
  "media": {
    "type": "tape",
    "size": 24,
    "printable": {"size": 18.06},
    "length": {"mode": "auto", "min": 20},
    "system": {"type": "brother_ptouch"}
  },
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
- `examples/address-labels.strip` with `examples/address-labels.csv`: label
  sheet of 3 × 8 labels (70 × 37 mm, A4), address in a vertical auto-layout
  frame; optional fields with `when_missing` `empty`.
