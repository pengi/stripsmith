# stripsmith-mcp

MCP server (stdio) for designing, previewing and printing stripsmith label
templates. Built on the `rmcp` SDK.

## Registration

```sh
cargo build --release -p stripsmith-mcp
claude mcp add stripsmith -- /path/to/target/release/stripsmith-mcp
claude mcp add stripsmith -- /path/to/target/release/stripsmith-mcp --allow-print --printer NAME
```

Options:

| Option | Effect |
| --- | --- |
| `--allow-print` | Registers the printer tools. Without it the server can design and preview but not spend tape. |
| `--printer NAME\|URI` | Default printer of the printer tools. |
| `--root DIR` | Confines the paths of `open_template`, `save_template`, `list_templates` and `add_asset` to `DIR`; relative paths start there. |

Units are mm. x runs along the tape, y across it.

## Tools

Documents: `open_template {path}`, `new_template {tape_width_mm, name?}`,
`save_template {doc, path?}`, `close_template {doc}`, `list_documents`,
`list_templates {dir}`, `get_template {doc}`, `get_schema {which}`
(`template` or `command`). `new_template`, `get_template` and
`render_preview` report the printable area (`layout`: height in mm and
dots, dpi, content length of a fixed-length label).

Editing: `apply_commands {doc, commands, label?, expected_revision?}` (one
undo step, all or nothing). Each step carries the undo label `AI: <label>`,
or `AI edit` without one; `expected_revision` refuses the change with
`[conflict error]` when the document is at another revision. `undo {doc}`,
`redo {doc}`.

Editor window: a host with an editor window (the GUI, `ServerOptions
{ host_editor: true }`) shows one document, listed with `pinned: true` and
the user's `selection`; the id `editor` names it in every tool.
`show_in_editor {doc}` (only with `host_editor`) moves a document into the
window; it is refused while the window's document has unsaved changes, and
the previous document closes.

Assets and fonts: `add_asset {doc, bundle_path, file}`, `list_fonts {search?}`,
`embed_fonts {doc}`.

Tapes: `list_tape_products {search?}` lists cassettes by order code
(built-in P-touch tape list plus `tapes.toml` in the configuration
directory); read-only, no printer contact.

Output: `render_preview {doc, data?, scale?, overlays?}` returns a PNG image
and a JSON block with `length_mm`, issues, `layout` and the resolved size of
each text, barcode and QR element (`elements`); `validate {doc, data?,
tape?}` returns `issues` and the element sizes per data row (`rows`).

Every tool has a `title`. `list_documents`, `list_fonts`,
`list_tape_products` and `validate` declare an `outputSchema` and return
`structuredContent` besides the JSON text. `render_preview` returns content
only: some clients show only `structuredContent` when present, which would
drop the image.

Printer tools (only with `--allow-print`; annotated destructive and
open-world): `printer_status` (state, reasons and the tape detected from
the printer's status block), `set_loaded_tape {product?, width_mm?, media?,
tape_color?, text_color?}` (fallback when no status block is served),
`start_session`,
`print_labels {doc, rows?, printer?, full_cut?}`, `finish_session
{printer?, defer?}`, `print_auto {doc, rows?, printer?}`.

Failures are tool errors with text `[code]: message`, e.g.
`[workspace error]: Unknown document `doc-9``.

## Embedding

`stripsmith_mcp::server(workspace, options)` returns a handler over a shared
`Arc<Mutex<Workspace>>`; serve it on any rmcp transport.
