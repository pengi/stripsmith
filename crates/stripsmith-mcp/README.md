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
(`template` or `command`).

Editing: `apply_commands {doc, commands}` (one undo step, all or nothing),
`undo {doc}`, `redo {doc}`.

Assets and fonts: `add_asset {doc, bundle_path, file}`, `list_fonts {search?}`,
`embed_fonts {doc}`.

Tapes: `list_tape_products {search?}` lists cassettes by order code
(built-in P-touch tape list plus `tapes.toml` in the configuration
directory); read-only, no printer contact.

Output: `render_preview {doc, data?, scale?, overlays?}` returns a PNG image
and a text block with `length_mm` and issues; `validate {doc, data?, tape?}`.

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
