<img src="assets/icon/stripsmith-128.png" alt="stripsmith icon" width="64" align="left">

# stripsmith

Designs and prints labels on Brother P-touch label printers, and labels on sheets of adhesive paper on ordinary page printers. Supports the P-touch raster models listed in [docs/supported_devices.md](docs/supported_devices.md), tested on the PT-P750W over Wi-Fi. Templates carry a `media` object (tape size, resolution, material, margins and length), not a printer model. Brother P-touch tape in horizontal orientation and `page` and `label_sheet` media on ordinary page printers (over IPP, including CUPS queues; see [Page printers](#page-printers) and [Label sheets](#label-sheets)) render and print today; the format also describes labels, vertical orientation and other printer systems, which parse and save but report as unsupported. Printers are reached over the network only.

![The stripsmith editor with the asset-tag example: Layers, Fields, Data, Properties and Media panels docked around the canvas with rulers, the auto-layout frame selected with its Position & size table and Auto layout section in Properties, and three data rows with previews of different lengths](docs/screenshots/editor.png)

- Template editor with text, QR codes, barcodes, images, rectangles and lines.
- Placeholders such as `{{ item }}` take their values from data rows. Rows are typed in or loaded from CSV or JSON. A field's `when_missing` sets what a row without a value gets: empty text or a default. A row that lacks a required value still shows in previews, with the affected elements marked in red, but does not print.
- Dynamic layout: frames arrange their children in rows or columns, and text and QR codes hug their content, so each row's label length follows its data. See [docs/template_format.md](docs/template_format.md) and the `room-label` and `asset-tag` examples.
- Live preview of every row, with warnings for QR codes that are too small to scan; on dark tape, QR codes and barcodes print inverted so they scan.
- Target `media` picked by tape type, width and colour from the Brother tape catalogue, or searched by order code.
- Reads the loaded tape from the printer over the network: sets the template's `media` size, material and `resolution` from it in one click, warns in the editor when the template does not match it, and checks width, type, colour and resolution before printing.
- Half cut or full cut between labels, and chain printing to save tape.
- Label sheets: a grid of equal labels on A4, Letter or another paper size, one label per data row, with a reference sheet to check the alignment on the printer before the label sheet goes in.
- `stripsmith` command line for previews, validation and batch printing.
- `stripsmith-mcp` server that lets an AI assistant design, preview and print labels, either on the document open in the editor or through stdio.

![The print dialog with three asset tags of different lengths, cut and chain printing options, and a tape check that reports Ready](docs/screenshots/print-dialog.png)

![The Target tape section of the Media panel with the colour list open: swatches and order codes for 24 mm laminated tape](docs/screenshots/tape.png)

## Install

Download a package from the [Releases](https://github.com/pengi/stripsmith/releases) page.

```sh
# Ubuntu, Linux Mint, Debian
sudo apt install ./stripsmith_<version>_amd64.deb

# Fedora
sudo dnf install ./stripsmith-<version>-1.x86_64.rpm

# Any other distribution: extract the tarball and run the binaries from bin/
tar xzf stripsmith-<version>-linux-x86_64.tar.gz
```

Supported systems: x86_64 Linux with glibc 2.35 or later (Ubuntu 22.04, Linux Mint 21, Debian 12, Fedora 36 and newer).

Windows (x86_64, Windows 10 or later): run `stripsmith-<version>-windows-x86_64.msi`, which installs for all users into Program Files, adds **stripsmith** to the Start menu, opens `.strip` files in the editor and puts `stripsmith` and `stripsmith-mcp` on `PATH`. Without administrator rights, extract `stripsmith-<version>-windows-x86_64.zip` and run the executables from there. The builds are not signed: SmartScreen blocks the first start until **More info** → **Run anyway** is chosen.

macOS (11 or later, Apple silicon and Intel): open `stripsmith-<version>-macos-universal.dmg` and drag **stripsmith** to **Applications**. The builds are not signed with a Developer ID, so Gatekeeper blocks the first start: choose **Open Anyway** in System Settings → Privacy & Security (on macOS 14 and earlier, right-click → **Open** also works). At the first printer access macOS asks for Local Network permission; stripsmith needs it to find and reach printers. For terminal use, extract `stripsmith-<version>-macos-universal.tar.gz`, which holds `stripsmith` and `stripsmith-mcp`; `xattr -dr com.apple.quarantine <directory>` lets the downloaded binaries run.

## Quick start

Start the editor from the application menu or with `stripsmith-gui`. To open the example label with its data rows, run `stripsmith-gui examples/pantry.strip` and load `examples/pantry.csv` with **Load data...**.

Add the printer once. The name is free; the address is the printer's host name or IP address:

```sh
stripsmith printers add p750w tcp://<printer-address> --default
```

Adding probes the printer and stores the model it reports; `--device <id>` sets the model instead, e.g. for a printer that is off. `stripsmith printers list` shows each configured printer with its kind (`ptouch` or `page`), URI and model.

`stripsmith printers discover` browses mDNS and lists the local CUPS queues, one tab-separated line per printer configuration: name, kind, host, URI. Kinds:

- `ptouch`: a P-touch model from the device table, printed raw over `tcp://`.
- `page`: a driverless printer that takes PWG raster or PDF over IPP (`ipp://host:631/ipp/print`).
- `system` (`system default` for the default destination): a CUPS queue, `ipp://localhost:631/printers/<queue>`, printing through the system driver.

A printer that offers several configurations appears once per configuration. Configured printers appear in the print dialog of the editor.

Print one label per data row on the default P-touch printer, then feed and cut:

```sh
stripsmith auto examples/pantry.strip --data examples/pantry.csv
```

`stripsmith preview examples/pantry.strip --data examples/pantry.csv -o "row-{n}.png"` renders the rows to PNG files without a printer. `--scale` sets the pixels per printer dot: 4 by default for tape, which shows printer dots; for a page, the default renders its long side at 2000 px (never above 1 pixel per dot). `--pixels-per-mm` sets the size per mm instead (not with `--scale`). `--mode dots|smooth|auto` chooses what the image shows: `dots` draws printer dots as printed, `smooth` draws antialiased coverage at the preview scale and is fast for large pages, and `auto` (default) draws dots for tape, labels and raster pages at 1 or more pixels per dot, and smooth below that and for vector pages at every scale. `--overlays` outlines the printable area and the margins.

### Page printers

Templates with `page` media (A4, Letter, ...; see [docs/template_format.md](docs/template_format.md)) print on ordinary printers over IPP, one page per data row. Templates with `label_sheet` media print on them too: each data row fills one label, from the first label of a sheet on. The URI scheme sets the kind when adding:

```sh
stripsmith printers add office ipp://localhost:631/printers/<queue>
```

`stripsmith status` shows the state, model and loaded paper. `print` and `auto` send one job of all rows; sessions (`start`, `finish`, `print --finish`) and tape commands refuse page printers. Before sending, the printer must offer paper of the template's size (either orientation, within 0.5 mm); paper the printer reports as not loaded refuses unless `--allow-media-mismatch` (alias of `--allow-tape-mismatch`) is given. Page media with `output` `vector` (the default) go as a vector PDF, sharp at any printer resolution; a printer without PDF gets a raster instead, with a warning. With `output` `raster`, pages render at the template's resolution when the printer takes it, else at the printer's preferred resolution, with a warning; template margins narrower than the printer's also warn. Jobs ask the printer not to scale; a printer without that control prints anyway, with a warning. Only `ipp://` is supported, not `ipps://`.

#### Label sheets

![The editor with the address-labels example: the Media panel shows the Label sheet section with the sheet drawing, label size and margins, and the canvas shows one label with its rulers](docs/screenshots/label-sheet.png)

A `label_sheet` template designs one label of a sheet with a grid of equal labels; each data row prints one label, from the first label of a sheet on, left to right and then down. The Media panel of the editor chooses Tape, Paper or Label sheet. The example `examples/address-labels.strip` is an A4 sheet of 3 × 8 labels of 70 × 37 mm with 30 addresses, enough for one full sheet and part of a second.

The Preset dropdown at the top of the section applies a saved layout (paper size, orientation, grid, gap and margins; not resolution or output). "Save as preset…" stores the current layout under a name in `label_sheets.toml` in the configuration directory, for all templates of the user. A template keeps its own copy of the layout, so changing or deleting a preset does not change it. The dropdown shows "Custom" when no preset equals the layout.

`preview` draws whole sheets, with `--overlays` outlining every label; `--labels` writes one image per label instead:

```sh
stripsmith preview examples/address-labels.strip --data examples/address-labels.csv --overlays -o "sheet-{n}.png"
```

Before printing on a label sheet, print a reference sheet on normal paper and hold it against the label sheet. It shows the label borders, numbers and positions where the labels will print, with the paper, output and scaling of a label job, so a printer offset shows on it as on the labels. The "Print reference sheet" button of the Media panel does the same:

```sh
stripsmith reference-sheet examples/address-labels.strip
```

Print the labels as whole sheets, one label per data row, or only one row:

```sh
stripsmith auto examples/address-labels.strip --data examples/address-labels.csv
stripsmith print examples/address-labels.strip --data examples/address-labels.csv --row 3
```

![The print dialog with 30 address labels on two A4 sheets: a preview of each sheet and a paper check that reports Ready as vector PDF](docs/screenshots/label-sheet-print.png)

### AI assistants

To let an AI assistant work on the label open in the editor, turn on the MCP endpoint in the editor settings and register it:

```sh
claude mcp add --scope user --transport http stripsmith http://127.0.0.1:7413/mcp
```

Tools, stdio setup and print permissions are documented in [crates/stripsmith-mcp/README.md](crates/stripsmith-mcp/README.md). The assistant also reads and changes the rows of the editor's Data panel (`get_data_rows`, `set_data_rows`, `show_data_row`, `save_data_rows`); a change shows in the window at once. The tools cover page media and page printers as well: `new_template` with `page_size` or `label_sheet`, `list_page_sizes`, `render_preview` with `sheet` for a whole label sheet, and `printer_status`, `use_printer_paper` (paper size and margins of the printer), `print_labels`, `print_auto` and `print_reference_sheet` on `ipp://` printers.

## Dynamic layout

A `frame` element is a box with an optional outline (`stroke`) and fill; the rectangle tool draws one with an outline, and Group selection (Ctrl+G) wraps elements in one without. A frame holds child elements and can arrange them with an auto layout (`layout`): a horizontal row or a vertical column, with `gap`, `padding`, `justify` and `align` (including text baselines). Without `layout`, each child stores a `position`; in a frame with `layout`, the frame places its children and they have none. Each element has a `size` with a rule per axis: a number is fixed, `hug` takes the size of the content (text with a fixed font size, QR codes with a fixed `module_size`, frames with children) and `fill` takes the space the parent leaves. In a hugging parent a `fill` element counts with its content size, then spans the parent. The renderer lays out each data row, and an auto label `length` follows the content. In the Auto layout section of the Properties panel, the Horizontal and Vertical rows set the justification along the layout direction (start, centre, end or space between; disabled while the frame has no free space, with the reason on hover) and the alignment across it. The Position & size section is a table with a Width and a Height column: the position (or the auto-layout frame that places the element), a size mode per axis (Fixed with its size, or Hug content or Fill with the resulting size, min and max), and the Content of text, QR codes and images: Fixed keeps the content's own size (font size, dots per module) so the box can hug it; Fit box (`fit_box`) scales the content to the box (text up to a maximum size, images by Contain, Cover or Stretch). Hug content on fit-box content first switches it to Fixed at the size it shows, and Fixed or Fit box on a hugging element fixes the box at its shown size, each as one undo step. The examples `examples/room-label.strip` and `examples/asset-tag.strip` use it:

```sh
stripsmith preview examples/room-label.strip --data examples/room-label.csv -o "room-{n}.png"
```

The format is described in [docs/template_format.md](docs/template_format.md) and the editing commands in [docs/commands.md](docs/commands.md).

On the canvas, a click on nested content selects the top-level frame, and each further click selects the next level under the pointer; clicks on a sibling stay at that level. A double-click goes one level down. Shift+click adds to or removes from the selection by the same rule, and Ctrl+click (Cmd+click on macOS) selects the deepest element under the pointer. The outline selects exactly the clicked row.

## Build from source

Requires Rust stable 1.100 or later.

```sh
cargo build --release
```

The binaries are in `target/release/`. The build needs no system development packages; the editor loads X11, Wayland and OpenGL libraries at run time.

## Licence

GPL-2.0-or-later, see [LICENSE](LICENSE). Copyright 2026 Max Sikström.

The bundled Inter font is licensed under OFL-1.1, see [licenses/](licenses/).
