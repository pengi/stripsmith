//! Palette tools and element creation: default content and bounds per
//! kind, bounds from a creation drag, and image assets added from files.

use std::path::Path;

use stripsmith_model::{
    BarcodeProps, Bounds, Command, ElementKind, FrameProps, ImageProps, LineDirection, LineProps,
    QrProps, Size, SizeRule, TextProps,
};

use crate::state::{Editor, round_mm};

/// Tool of the left palette.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum Tool {
    #[default]
    Select,
    Text,
    Barcode,
    Qr,
    Image,
    Rect,
    Line,
}

impl Tool {
    /// Palette order.
    pub const ALL: [Tool; 7] = [
        Tool::Select,
        Tool::Text,
        Tool::Barcode,
        Tool::Qr,
        Tool::Image,
        Tool::Rect,
        Tool::Line,
    ];

    /// Returns the palette button tooltip, also its accessibility label.
    pub fn tooltip(self) -> &'static str {
        match self {
            Tool::Select => "Select (Esc)",
            Tool::Text => "Text tool",
            Tool::Barcode => "Barcode tool",
            Tool::Qr => "QR code tool",
            Tool::Image => "Image tool",
            Tool::Rect => "Rectangle tool",
            Tool::Line => "Line tool",
        }
    }

    pub fn icon(self) -> &'static str {
        use egui_phosphor::regular as icon;
        match self {
            Tool::Select => icon::CURSOR,
            Tool::Text => icon::TEXT_T,
            Tool::Barcode => icon::BARCODE,
            Tool::Qr => icon::QR_CODE,
            Tool::Image => icon::IMAGE,
            Tool::Rect => icon::RECTANGLE,
            Tool::Line => icon::LINE_SEGMENT,
        }
    }
}

/// Smallest drag extent, mm, below which a creation drag counts as a
/// click and produces a default-size element.
const MIN_DRAG_MM: f64 = 1.0;
/// Thickness of a line element's bounds across the line, mm.
const LINE_BOUNDS_MM: f64 = 1.0;
/// Quiet zone of QR codes the QR tool creates, modules.
pub const NEW_QR_QUIET_ZONE: u8 = 2;
/// Image file extensions the renderer decodes.
pub const IMAGE_EXTENSIONS: [&str; 5] = ["png", "jpg", "jpeg", "svg", "svgz"];

/// Returns the element kind a tool creates; `None` for select and image
/// (images need an asset first).
pub fn default_kind(tool: Tool) -> Option<ElementKind> {
    Some(match tool {
        Tool::Select | Tool::Image => return None,
        Tool::Text => ElementKind::Text(TextProps {
            content: "Text".to_owned(),
            ..TextProps::default()
        }),
        Tool::Barcode => ElementKind::Barcode(BarcodeProps {
            data: "12345678".to_owned(),
            ..BarcodeProps::default()
        }),
        // Narrow quiet zone: the tape's unprinted edges add to it, and the
        // modules get more of the bounds.
        Tool::Qr => ElementKind::Qr(QrProps {
            data: "stripsmith".to_owned(),
            quiet_zone: NEW_QR_QUIET_ZONE,
            ..QrProps::default()
        }),
        Tool::Rect => ElementKind::Frame(FrameProps::rectangle()),
        Tool::Line => ElementKind::Line(LineProps::default()),
    })
}

/// Returns the default bounds of a tool's element with its top-left corner
/// at `(x, y)`, kept inside the printable height `ph` and right of the
/// leading margin. QR codes get a square of the printable height.
pub fn default_bounds(tool: Tool, x: f64, y: f64, ph: f64) -> Bounds {
    let (w, h) = match tool {
        Tool::Text => (20.0, ph.min(6.0)),
        Tool::Barcode => (25.0, ph.min(8.0)),
        Tool::Qr => (ph, ph),
        Tool::Image => (ph.min(10.0), ph.min(10.0)),
        Tool::Rect => (12.0, ph.min(6.0)),
        Tool::Line => (15.0, LINE_BOUNDS_MM),
        Tool::Select => (10.0, ph.min(5.0)),
    };
    let tenth = |v: f64| (v * 10.0).round() / 10.0;
    let x = tenth(x.max(0.0));
    let y = tenth(y.clamp(0.0, (ph - h).max(0.0)));
    Bounds::new(round_mm(x), round_mm(y), round_mm(w), round_mm(h))
}

/// Returns the bounds and, for lines, the direction of a creation drag from
/// `a` to `b` (mm), or `None` when the drag is too short to count.
pub fn drag_bounds(tool: Tool, a: (f64, f64), b: (f64, f64)) -> Option<(Bounds, LineDirection)> {
    let (dx, dy) = (b.0 - a.0, b.1 - a.1);
    if dx.abs() < MIN_DRAG_MM && dy.abs() < MIN_DRAG_MM {
        return None;
    }
    let rect = |x0: f64, y0: f64, x1: f64, y1: f64| {
        Bounds::new(
            round_mm(x0.min(x1)),
            round_mm(y0.min(y1)),
            round_mm((x1 - x0).abs().max(0.5)),
            round_mm((y1 - y0).abs().max(0.5)),
        )
    };
    if tool != Tool::Line {
        return Some((rect(a.0, a.1, b.0, b.1), LineDirection::Horizontal));
    }
    // A drag within about 27° of an axis draws an axis-parallel line along
    // the start point; steeper drags span the box diagonally.
    let half = LINE_BOUNDS_MM / 2.0;
    Some(if dy.abs() * 2.0 < dx.abs() {
        (
            rect(a.0, a.1 - half, b.0, a.1 + half),
            LineDirection::Horizontal,
        )
    } else if dx.abs() * 2.0 < dy.abs() {
        (
            rect(a.0 - half, a.1, a.0 + half, b.1),
            LineDirection::Vertical,
        )
    } else if (dx > 0.0) == (dy > 0.0) {
        (rect(a.0, a.1, b.0, b.1), LineDirection::DiagonalDown)
    } else {
        (rect(a.0, a.1, b.0, b.1), LineDirection::DiagonalUp)
    })
}

/// Creates the element of `tool` in `bounds` as one undo step, selects it
/// and returns to the select tool. The image tool first asks for a file.
pub fn create(editor: &mut Editor, tool: Tool, bounds: Bounds, direction: LineDirection) {
    editor.tool = Tool::Select;
    let kind = match tool {
        Tool::Image => {
            let Some(path) = (editor.image_picker)() else {
                return;
            };
            match add_image_asset(editor, &path) {
                Ok(asset) => ElementKind::Image(ImageProps {
                    asset,
                    ..ImageProps::default()
                }),
                Err(e) => {
                    editor.report(e);
                    return;
                }
            }
        }
        Tool::Line => ElementKind::Line(LineProps {
            direction,
            ..LineProps::default()
        }),
        other => match default_kind(other) {
            Some(kind) => kind,
            None => return,
        },
    };
    let cmd = Command::AddElement {
        kind,
        size: Size::<SizeRule>::fixed(bounds.width, bounds.height),
        position: Some(bounds.position()),
        name: None,
        id: None,
        index: None,
        parent: None,
    };
    if let Some(ids) = editor.apply_ids(vec![cmd]) {
        editor.selection = ids;
    }
}

/// Returns the bundle path for a file name: `assets/` plus the name with
/// characters outside `[A-Za-z0-9._-]` replaced by `_`.
pub fn asset_path_for(file_name: &str) -> String {
    let clean: String = file_name
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '-') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let clean = clean.trim_start_matches('.');
    let clean = if clean.is_empty() { "image" } else { clean };
    format!("assets/{clean}")
}

/// Reads an image file into the document's assets and returns its bundle
/// path. An asset of the same name and other content gets a numbered name
/// (`logo-2.png`); identical content reuses the existing asset. Adding an
/// asset is not an undo step.
pub fn add_image_asset(editor: &mut Editor, path: &Path) -> Result<String, String> {
    let ext_ok = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| IMAGE_EXTENSIONS.contains(&e.to_ascii_lowercase().as_str()));
    if !ext_ok {
        return Err(format!(
            "[image error]: Unsupported image type `{}`, expected PNG, JPEG or SVG",
            path.display()
        ));
    }
    let bytes = std::fs::read(path)
        .map_err(|e| format!("[io error]: Cannot read `{}`: {e}", path.display()))?;
    let name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_default();
    let base = asset_path_for(&name);
    let mut ws = editor.ws();
    let assets = &ws
        .document(&editor.doc)
        .map_err(|e| e.to_string())?
        .resources
        .assets;
    let (stem, ext) = match base.rfind('.') {
        Some(i) if i > "assets/".len() => (&base[..i], &base[i..]),
        _ => (base.as_str(), ""),
    };
    let mut candidate = base.clone();
    let mut n = 2;
    loop {
        match assets.get(&candidate) {
            Some(existing) if *existing == bytes => return Ok(candidate),
            Some(_) => {
                candidate = format!("{stem}-{n}{ext}");
                n += 1;
            }
            None => break,
        }
    }
    ws.add_asset(&editor.doc, &candidate, bytes)
        .map_err(|e| e.to_string())?;
    drop(ws);
    editor.refresh();
    Ok(candidate)
}

/// Opens the native file dialog for an image.
pub fn pick_image_dialog() -> Option<std::path::PathBuf> {
    rfd::FileDialog::new()
        .add_filter("Image", &IMAGE_EXTENSIONS)
        .pick_file()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn drag_bounds_from_points() {
        assert!(drag_bounds(Tool::Rect, (1.0, 1.0), (1.5, 1.2)).is_none());
        let (f, _) = drag_bounds(Tool::Rect, (10.0, 5.0), (4.0, 1.0)).unwrap();
        assert_eq!((f.x, f.y, f.width, f.height), (4.0, 1.0, 6.0, 4.0));
        let (f, d) = drag_bounds(Tool::Line, (2.0, 3.0), (12.0, 4.0)).unwrap();
        assert_eq!(d, LineDirection::Horizontal);
        assert_eq!((f.x, f.y, f.width, f.height), (2.0, 2.5, 10.0, 1.0));
        let (_, d) = drag_bounds(Tool::Line, (2.0, 3.0), (2.5, 8.0)).unwrap();
        assert_eq!(d, LineDirection::Vertical);
        let (_, d) = drag_bounds(Tool::Line, (0.0, 8.0), (6.0, 2.0)).unwrap();
        assert_eq!(d, LineDirection::DiagonalUp);
    }

    #[test]
    fn default_bounds_stays_printable() {
        let f = default_bounds(Tool::Qr, -3.0, 8.0, 9.9);
        assert_eq!((f.x, f.y, f.width, f.height), (0.0, 0.0, 9.9, 9.9));
        let f = default_bounds(Tool::Image, 1.0, 8.0, 15.8);
        assert_eq!((f.x, f.y, f.width, f.height), (1.0, 5.8, 10.0, 10.0));
        let f = default_bounds(Tool::Text, 4.04, 2.0, 9.0);
        assert_eq!((f.x, f.y), (4.0, 2.0));
    }

    #[test]
    fn asset_names() {
        assert_eq!(asset_path_for("my logo.png"), "assets/my_logo.png");
        assert_eq!(asset_path_for(".."), "assets/image");
    }
}
