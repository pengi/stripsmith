# stripsmith-mcp

MCP server for designing, previewing and printing stripsmith label
templates. Built on the `rmcp` SDK. It runs as a stdio binary, or inside
the stripsmith editor over streamable HTTP.

## Editor endpoint (GUI)

The editor serves the same tools on `http://127.0.0.1:7413/mcp`, on the
document open in its window: the AI's edits appear live and the user
undoes them there.

1. Start the editor (`stripsmith-gui`).
2. In its settings, turn on the MCP endpoint (port 7413 by default).
   Optionally allow the AI to print and confine its file paths to a folder.
3. Register the endpoint with Claude Code once:

   ```sh
   claude mcp add --scope user --transport http stripsmith http://127.0.0.1:7413/mcp
   ```

   `--scope user` registers the server for all projects; the default
   `local` scope registers it only for the current directory.

Start the editor before the AI session, so the client finds the endpoint
when it connects at session start.

"Allow AI to print" and the root folder apply to connected sessions
without reconnecting: the server adds or removes the printer tools and
sends `notifications/tools/list_changed`, so the client's tool list
updates. Changing the port restarts the endpoint and ends open sessions.

## Registration (stdio)

```sh
cargo build --release -p stripsmith-mcp
claude mcp add stripsmith -- /path/to/target/release/stripsmith-mcp
claude mcp add stripsmith -- /path/to/target/release/stripsmith-mcp --allow-print --printer NAME
```

Options:

| Option | Effect |
| --- | --- |
| `--allow-print` | Offers the printer tools. Without it the server can design and preview but not spend tape. |
| `--printer NAME\|URI` | Default printer of the printer tools. |
| `--root DIR` | Confines the paths of `open_template`, `save_template`, `list_templates`, `add_asset`, `set_data_rows` and `save_data_rows` to `DIR`; relative paths start there. |

Units are mm. x runs along the tape, y across it, from the top-left of the printable area. An element in a free parent (the top level, a frame without `layout`) has a `position`; every element has a `size`.

## Tools

Documents: `open_template {path}`, `new_template {size | page_size | label_sheet, resolution?, name?}`,
`save_template {doc, path?}`, `close_template {doc}`, `list_documents`,
`list_templates {dir}`, `get_template {doc}`, `get_schema {which}`
(`template` or `command`). `open_template` returns a document of the same
file that is open without unsaved changes (`already_open` true) instead of
reading the file again; with unsaved changes in that document the file
opens as a new document. `new_template`, `get_template` and
`render_preview` report the printable area (`layout`: `printable_height`
in mm, `printable_dots`, `resolution`, `content_length` of a fixed-length
label). `size` is the tape size across the feed in mm; `resolution` is 180
or 360 and defaults to the default printer's, else 180. The template's
`media` object holds the tape (see
[docs/template_format.md](../../docs/template_format.md#media)). Instead of
`size`, `new_template {page_size, landscape?, resolution?, output?}` creates a page
template for an ordinary page printer: `page_size` is a common name
(`A4`, `Letter`), a PWG media name or `<W>x<H>mm`; the default is 5 mm
margins at 300 dpi (`resolution` 72 to 1200) with `output` `vector` (a PDF
of outlines) instead of `raster`, and `layout` is the area inside the
margins; `update_media` with `output` changes it later. `update_media` with `type` `page` converts a template.

`new_template {label_sheet, resolution?, output?}` creates a template for one
label of a sheet of equal labels on a page printer. `label_sheet` holds
`page_size` (as above), `landscape?`, `columns?`, `rows?`, `gap? {x, y}`,
`sheet_margins?` and `label_margins?` (`{left, right, top, bottom}`), in mm and
in the design view after `landscape`. Defaults: 3 × 8 labels (8 × 3 in
landscape), no gap, no sheet margins, 5 mm label margins; a side left out of
given margins is 0. `layout` is the area inside the margins of one label.
`size`, `page_size` and `label_sheet` exclude each other, and the top-level
`landscape` applies to `page_size` only.

```json
{"label_sheet": {"page_size": "A4", "columns": 2, "rows": 7, "gap": {"x": 2.5},
                 "sheet_margins": {"left": 5, "right": 5, "top": 15, "bottom": 15}}}
```

Saved layouts: `list_label_sheet_presets` lists the user's presets (paper
size, grid, gap, margins; not resolution or output), `save_label_sheet_preset
{doc, name, replace?}` stores the layout of a `label_sheet` document (an
existing name needs `replace`), `delete_label_sheet_preset {name}` removes
one, and `use_label_sheet_preset {doc, name, expected_revision?}` applies one
as a single undo step. New templates take `{"label_sheet": {"preset":
"<name>"}}` instead of the grid keys. A preset is a copy: templates keep
their layout. The tools print nothing and need no print permission.

`update_media` changes single keys of a label sheet, e.g. `{"columns": 4}` or
`{"label_margins": {"top": 2}}`; a change between `page` and `label_sheet`
starts from the defaults of the new type and needs its required keys (see
[docs/commands.md](../../docs/commands.md#other-commands)).

Editing: `apply_commands {doc, commands, label?, expected_revision?, row?}`
(one undo step, all or nothing). `get_schema command` lists the commands
(see [docs/commands.md](../../docs/commands.md)): `add_element` with `size`
and `position`, `set_position`, `set_size`, `move_element {dx, dy}`,
`set_layout`, `move_to_parent`, `group_elements`, `ungroup`, `auto_layout`
and, for the tape, `update_media`, `set_media` and `convert_media`. Values
that depend on layout (`placements` of `set_layout`, `ungroup` and
`group_elements`, `position` and `size` of `move_to_parent`, `bounds` of
`auto_layout`) are optional: the server lays the label out for `row`
(`{field: value}`; fields without a value use their default, and a missing
required value counts as its placeholder text) and fills them in. Each step carries the undo label `AI: <label>`
(the server adds the prefix, once), or `AI edit` without one;
`expected_revision` refuses the change with `[conflict error]` when the
document is at another revision. `undo {doc}`,
`redo {doc}`.

Editor window: a host with an editor window (the GUI, `ServerOptions
{ host_editor: true }`) shows one document, listed with `pinned: true` and
the user's `selection`; the id `editor` names it in every tool.
`show_in_editor {doc, discard_data_rows?}` (only with `host_editor`) moves a
document into the window, and the previous document closes together with
its data rows. It is refused while the window's document has unsaved
changes, or data rows with values unless `discard_data_rows` is true.

Data rows: each open document has data rows beside its template, one label
per row. The rows of the `editor` document are those of the editor's Data
panel: the user sees a change at once, and the print dialog prints them.
Rows are session data: they are not saved with the template, do not mark
the document as changed and have no undo.

- `get_data_rows {doc}` returns `rows` (`[{field: value}]`; a field without
  value is absent), the template's `fields`, `row_count`, `shown_row`
  (1-based; the row shown on the label) and the `revision` of the rows,
  which is separate from the template's and increases on every change, also
  when another row is shown.
- `set_data_rows {doc, rows? | path?, mode?, shown_row?, expected_revision?}`
  takes the rows from `rows` or from a CSV or JSON file (exactly one).
  `mode` `replace` (default) replaces all rows, `append` adds rows at the
  end; rows without any value are placeholders, which appended rows
  replace. Columns that name no template field are dropped and returned as
  `ignored`; the call is refused when that leaves no value at all. Replacing rows that hold a value requires `expected_revision`;
  a missing or differing revision is refused, and an error changes nothing.
- `show_data_row {doc, row}` shows another row on the label.
- `save_data_rows {doc, path}` writes a `.csv` file with one column per
  template field.

`render_preview`, `validate`, `measure_labels` and the print tools take rows
per call and do not read the document's rows; pass those of `get_data_rows`.

Assets and fonts: `add_asset {doc, bundle_path, file}`, `list_fonts {search?}`,
`embed_fonts {doc}`.

Tapes: `list_tape_products {search?}` lists cassettes by order code
(built-in P-touch tape list plus `tapes.toml` in the configuration
directory); read-only, no printer contact. Pages: `list_page_sizes` lists
the common page sizes (name, PWG media name, size in mm) for
`new_template`; read-only, no printer contact. `use_printer_paper` (below)
sets the paper of a page printer.

Output: `render_preview {doc, data? | sheet?, scale?, pixels_per_mm?, mode?, overlays?}`
returns a PNG image. `scale` is the preview pixels per printer dot, above 0
and at most 32; it defaults to 4 for tape, which shows printer dots, and for
a page, a label of a sheet or a whole sheet to the scale that renders its
long side at 2000 pixels, at most 1.
`pixels_per_mm` sets the size per mm instead (A4 at 4 gives about
840 × 1188 pixels), with the limit of scale 32 on the media's grid; giving
both is an error. `mode` chooses what the image shows: `dots` draws printer
dots as printed (a page is rasterized at its full print resolution first),
`smooth` draws antialiased coverage at the preview scale with images in grey
levels and is fast for large pages, and `auto` (default) draws `dots` for
tape, labels and raster pages at 1 or more pixels per dot, and `smooth`
below that and for vector pages at every scale. The result's `mode` names
the look drawn. `overlays` outlines the printable area, the margins and the
resolved box of every element, also of elements that draw nothing, in both
modes
and a JSON block with `length` (mm), `width_px`, `height_px`, `mode`, issues, `bounds` (`element_id` and
`bounds {x, y, width, height}` in mm per element), `layout`, the resolved size of
each text, barcode and QR element (`elements`); `validate {doc, data?,
tape?}` returns `issues` and the element sizes per data row (`rows`);
`measure_labels {doc, rows?}` resolves the layout of each data row without
drawing and returns its `length` and the resolved boxes of every element
(`bounds`: `element_id` and `bounds {x, y, width, height}`, absolute mm from the end of the leading margin and the top of the
printable area), or `error` for a row that cannot render. Hugged text and
QR codes, and auto-layout frames, change bounds and length per row.

Whole label sheets: `sheet {rows?, number?}` shows sheet `number` (from 1,
default 1) of a `label_sheet` document with one label per row in the places
they print in; without `rows`, one label with field defaults.

```json
{"doc": "doc-1", "sheet": {"rows": [{"name": "Ada"}, {"name": "Grace"}], "number": 1}}
```

The JSON block then has `sheet` (the number), `sheets` (how many the rows
fill), `labels` (on all sheets), `rows` (the 1-based numbers of the rows on
this sheet), `length`, `width_px`, `height_px`, `mode`, the `issues` of the
rows on this sheet and the `layout` of one label; `measure_labels` has the
element boxes per row. `overlays` outlines every label of the sheet, used or
not, in place of the marks inside a label. `data` together with `sheet`,
`sheet` on other media and a number above `sheets` are errors.

Missing values: a field with `when_missing` `required` has no value when the
row lacks it, or holds `null` or blank text. `render_preview` still draws the
label: text shows the placeholder (`{{ name }}`), codes and images stay
blank, a red frame marks each affected element, and `issues` has one
`missing_value` error per element (without `element_id` for a field no
element uses). `validate` reports the same issues per row.
`measure_labels` returns the length and boxes for the placeholder text and
names the fields in `missing`. `print_labels` and `print_auto` refuse the
whole job, with the issues and their rows, before anything is sent.

Every tool has a `title`. `open_template`, `new_template`,
`get_template`, `apply_commands`, `show_in_editor`, `get_data_rows`,
`set_data_rows`, `show_data_row`, `list_documents`, `list_fonts`, `list_tape_products`, `list_page_sizes`, `list_label_sheet_presets`, `save_label_sheet_preset`, `delete_label_sheet_preset`, `use_label_sheet_preset`, `use_printer_paper`, `validate` and `measure_labels` declare an
`outputSchema` and return `structuredContent` besides the JSON text.
`render_preview` returns content only: some clients show only `structuredContent` when present, which would
drop the image.

Printer tools (listed and callable only while printing is allowed;
annotated destructive and open-world; a call while printing is not allowed
fails with `[mcp error]`): `printer_status` (state, reasons and the tape
detected from the printer's status block; for a page printer its state,
make and model, document formats, loaded paper and the supported paper
sizes with margins), `set_loaded_tape {product?, width_mm?, media?,
tape_color?, text_color?}` (fallback when no status block is served),
`use_loaded_tape {doc, printer?, scale?}` (probes the printer, then sets
the loaded tape and the printer's resolution on the document in one undo
step; refuses unconfirmed colours: call `set_loaded_tape` first),
`use_printer_paper {doc, printer?, expected_revision?}` (see below),
`start_session`,
`print_labels {doc, rows?, printer?, full_cut?, allow_tape_mismatch?,
finish?}`, `finish_session {printer?, defer?}`, `print_auto {doc, rows?,
printer?, allow_tape_mismatch?}`, `print_reference_sheet {doc, printer?,
allow_media_mismatch?}` (see below). In a session each job leaves its last
label in the printer for the next job; `print_labels` with `finish` true
ends the job with a feed and cut and ends the session, with no extra blank
piece (`job.ended_session` holds the final counters). `finish_session`
cuts a waiting label with a chained blank finish page; the blank stays in
the printer as lead-in of the next job and nothing comes out loose. A loaded tape with another print width refuses the
job; a different enforced tape type or colour (`tape_attribute_mismatch`,
a warning) refuses it unless `allow_tape_mismatch` is true, which the
client sets only after asking the user.

Page printers (`ipp://` URIs; see the main README) print through
`print_labels` or `print_auto` without a session: one page per data row,
or label sheets with one label per data row, as one job. The result's `job`
reports `pages` (printed pages or sheets), `labels` (label sheets only),
`media` (PWG paper name),
`output` (`vector` or `raster`), `dpi` (the design grid for `vector`), `format`, `state` and `reasons`. A template whose paper size the
printer does not report as loaded refuses (`[media mismatch]`) unless
`allow_media_mismatch` is true, which the client sets only after asking the
user. `start_session`, `finish_session`, `use_loaded_tape` and `finish` of
`print_labels` refuse page printers.

`print_reference_sheet` is "Print reference sheet" of the editor for
`label_sheet` documents. It prints one page on normal paper, which the user
holds against an unprinted label sheet: label borders, and in every label
its number, its column and row, and a box 5 mm inside its edge. The page
prints with the paper, output, resolution and scaling of a label job, with
the same refusal of unloaded paper, and ignores the data rows. The result
holds `notes` and `job` as for a page job of `print_labels`.

`use_printer_paper` is "Paper from printer" of the editor for `page` and
`label_sheet` documents. It reads the supported paper from the page printer
and prints nothing. It takes the printer's paper of the document's size
(either orientation, within 0.5 mm; paper with margins before borderless
paper), else the printer's default paper, and keeps the orientation,
`resolution` and `output`. A page gets the printer's margins. A label sheet
keeps its grid, gap and sheet margins, and its `label_margins` become, per
side, the part of the printer's margin that the sheet margin does not cover.
The change is one undo step, `AI: Paper from printer`. The result holds the
`paper` taken (as in `supported_media` of `printer_status`), `changed`,
`media`, `previous_media`, `layout`, `issues` and `revision`. Tape and label
media, P-touch printers and label sheets whose labels would keep no usable
area are refused.

```json
{"doc": "editor", "printer": "ipp://localhost:631/printers/office", "expected_revision": 12}
```

Failures are tool errors with text `[code]: message`, e.g.
`[workspace error]: Unknown document `doc-9``. Warnings that arose before
a failure of `print_labels`, `print_auto`, `print_reference_sheet`,
`set_loaded_tape`, `start_session` or `finish_session` follow the error, one per line, as the
CLI prints them.

## Embedding

`stripsmith_mcp::server(workspace, options)` returns a handler over a shared
`Arc<Mutex<Workspace>>`; serve it on any rmcp transport.
`serve_http(workspace, options, addr)` serves it over streamable HTTP.
Pass a `SharedOptions` (or take `HttpEndpoint::options()`) to change
`allow_print`, `printer` and `root` while the server runs; every session
reads them per call. The server declares `tools.listChanged` and notifies
initialized sessions, and `subscriptions/listen` streams (protocol
2026-07-28), when printing is toggled.
