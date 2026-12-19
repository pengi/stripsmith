//! Scene building: turns laid-out elements into groups of drawing items,
//! with the issues and facts of each element.

use stripsmith_model::{Bounds, ElementKind, ElementRef, FontSize, Template};

use super::{Group, GroupContent, Item};
use crate::facts::{ElementFacts, FactsKind, TextFacts, round2};
use crate::fonts::FontStore;
use crate::issue::{RenderIssue, RenderIssueCode};
use crate::raster::DotBounds;
use crate::text::{BoxPx, SizeRule, TextSpec, layout_text};
use crate::{
    Dpi, MAX_CONTENT_DOTS, OVERFLOW_TOLERANCE_DOTS, Prepared, Resources, barcode, picture, shapes,
};

/// Content resolution derived from the design grid.
struct Scale {
    /// Content dots per mm.
    dots_per_mm: f64,
    px_per_pt: f64,
}

/// Where and how the elements of a label are drawn.
pub(crate) struct Canvas {
    /// Label origin from the canvas corner, mm (along, across).
    pub origin: (f64, f64),
    pub dpi: Dpi,
    /// Draws QR codes and barcodes inverted, for tape darker than its ink.
    pub inverted_codes: bool,
}

/// Issues and facts collected while building.
struct Found<'a> {
    issues: &'a mut Vec<RenderIssue>,
    facts: &'a mut Vec<ElementFacts>,
}

/// Builds the groups of every element of the prepared template and
/// returns them with the element facts; issues go to `issues`, among them
/// one per element with missing values and one per missing field no
/// element uses.
pub(crate) fn build_groups(
    fonts: &mut FontStore,
    source: &Template,
    prepared: &Prepared<'_>,
    canvas: &Canvas,
    resources: &dyn Resources,
    issues: &mut Vec<RenderIssue>,
) -> (Vec<Group>, Vec<ElementFacts>) {
    // Content dots are square at the across-tape resolution.
    let scale = Scale {
        dots_per_mm: f64::from(canvas.dpi.y) / 25.4,
        px_per_pt: f64::from(canvas.dpi.y) / 72.0,
    };
    let mut facts = Vec::new();
    let mut groups = Vec::new();
    // Binding keeps the element tree, so the walks of the bound and the
    // source template visit the same elements in the same order.
    let t = &prepared.template;
    for ((node, src), b) in t.walk().zip(source.walk()).zip(&prepared.boxes) {
        let mut found = Found {
            issues: &mut *issues,
            facts: &mut facts,
        };
        let element = Element {
            element: node.element,
            bounds: b,
            source: src.element,
            missing: prepared
                .incomplete
                .get(node.element.id())
                .map_or(&[], Vec::as_slice),
        };
        groups.extend(build_element(
            fonts, &element, canvas, &scale, resources, &mut found,
        ));
    }
    for field in &prepared.missing {
        if !prepared
            .incomplete
            .values()
            .any(|used| used.contains(field))
        {
            issues.push(RenderIssue::missing_value(
                None,
                std::slice::from_ref(field),
            ));
        }
    }
    (groups, facts)
}

/// Bound element with its resolved box in label coordinates and the
/// element before binding.
struct Element<'a> {
    element: ElementRef<'a>,
    bounds: &'a Bounds,
    source: ElementRef<'a>,
    /// Missing required fields the element references; empty when it has
    /// all values.
    missing: &'a [String],
}

/// Builds the group of one element; `None` when it draws nothing, except
/// that an element with missing values always has a group, which marks its
/// box. A frame draws only its own stroke and fill; its children are
/// groups of their own.
fn build_element(
    fonts: &mut FontStore,
    e: &Element<'_>,
    canvas: &Canvas,
    scale: &Scale,
    resources: &dyn Resources,
    out: &mut Found<'_>,
) -> Option<Group> {
    let element = e.element;
    if let ElementKind::Frame(g) = element.kind()
        && !g.fill
        && g.stroke.is_none_or(|s| s.width <= 0.0)
    {
        // Invisible: nothing to draw, so no size limit applies either.
        return None;
    }
    let id = element.id();
    if !e.missing.is_empty() {
        out.issues
            .push(RenderIssue::missing_value(Some(id), e.missing));
    }
    let (origin, dpi, f) = (canvas.origin, canvas.dpi, e.bounds);
    let edges = [
        dpi.x_mm_to_dots(origin.0 + f.x),
        dpi.y_mm_to_dots(origin.1 + f.y),
        dpi.x_mm_to_dots(origin.0 + f.right()),
        dpi.y_mm_to_dots(origin.1 + f.bottom()),
    ];
    if !edges.iter().all(|v| v.is_finite()) {
        // Validation reports non-finite sizes and positions.
        return None;
    }
    let bounds = DotBounds {
        x0: edges[0].round() as i64,
        y0: edges[1].round() as i64,
        x1: edges[2].round() as i64,
        y1: edges[3].round() as i64,
        rotation: element.node().rotation(),
    };
    let content = if e.missing.is_empty() {
        let items = build_items(fonts, e, bounds, canvas, scale, resources, out);
        if items.is_empty() {
            return None;
        }
        GroupContent::Complete(items)
    } else {
        let stand_in = match element.kind() {
            ElementKind::Text(_) => build_items(fonts, e, bounds, canvas, scale, resources, out),
            // A code of stand-in text would scan as real content, and no
            // asset has its name.
            _ => Vec::new(),
        };
        GroupContent::Incomplete {
            missing: e.missing.to_vec(),
            stand_in,
        }
    };
    Some(Group {
        element_id: id.to_owned(),
        bounds,
        content,
    })
}

/// Builds the items of one element in its box; empty when it draws
/// nothing.
fn build_items(
    fonts: &mut FontStore,
    e: &Element<'_>,
    bounds: DotBounds,
    canvas: &Canvas,
    scale: &Scale,
    resources: &dyn Resources,
    out: &mut Found<'_>,
) -> Vec<Item> {
    let element = e.element;
    let id = element.id();
    let issues = &mut *out.issues;
    let mut items = Vec::new();
    let (cw, ch) = bounds.content_size();
    if cw == 0 || ch == 0 {
        return items;
    }
    if cw.saturating_mul(ch) > MAX_CONTENT_DOTS {
        issues.push(RenderIssue::new(
            RenderIssueCode::ElementTooLarge,
            Some(id),
            format!(
                "Invalid size of `{id}`: {cw} x {ch} dots, expected at most {MAX_CONTENT_DOTS} dots"
            ),
        ));
        return items;
    }
    let push = |issues: &mut Vec<RenderIssue>, (code, msg): (RenderIssueCode, String)| {
        issues.push(RenderIssue::new(code, Some(id), msg));
    };
    let mut fact = |kind: FactsKind| {
        out.facts.push(ElementFacts {
            element_id: id.to_owned(),
            kind,
        });
    };
    let cross = |items: &mut Vec<Item>| items.extend(shapes::cross(cw, ch).map(Item::Path));
    match element.kind() {
        ElementKind::Text(p) => {
            let spec = TextSpec {
                element: id,
                content: &p.content,
                font: &p.font,
                size: match p.size {
                    FontSize::Fixed(pt) => SizeRule::Fixed(pt),
                    FontSize::FitBox { max } => SizeRule::Fit(max),
                },
                align_h: p.align.horizontal,
                align_v: p.align.vertical,
                line_spacing: p.line_spacing,
                px_per_pt: scale.px_per_pt,
            };
            let area = BoxPx {
                x: 0.0,
                y: 0.0,
                w: cw as f32,
                h: ch as f32,
            };
            let (out, runs) = layout_text(fonts, area, &spec);
            items.extend(runs.into_iter().map(Item::Glyphs));
            for note in out.notes {
                push(issues, note);
            }
            // Zero when no font resolved; the issue says why.
            if out.size_pt > 0.0 {
                fact(FactsKind::Text(TextFacts {
                    size_pt: round2(out.size_pt),
                }));
            }
            let (ow, oh) = out.overflow_px;
            let mm = |px: f32| f64::from(px) / scale.dots_per_mm;
            let mut parts = Vec::new();
            if ow > OVERFLOW_TOLERANCE_DOTS {
                parts.push(format!("{:.1} mm too wide", mm(ow)));
            }
            if oh > OVERFLOW_TOLERANCE_DOTS {
                parts.push(format!("{:.1} mm too tall", mm(oh)));
            }
            if !parts.is_empty() {
                push(
                    issues,
                    (
                        RenderIssueCode::TextOverflow,
                        format!(
                            "Cannot fit text of `{id}` in bounds at {:.1} pt: {}",
                            out.size_pt,
                            parts.join(", ")
                        ),
                    ),
                );
            }
        }
        ElementKind::Barcode(p) => {
            match barcode::build_barcode(
                fonts,
                (cw, ch),
                p,
                scale.px_per_pt,
                scale.dots_per_mm,
                id,
                canvas.inverted_codes,
            ) {
                Ok((notes, facts, symbol)) => {
                    notes.into_iter().for_each(|n| push(issues, n));
                    fact(FactsKind::Barcode(facts));
                    items.extend(symbol);
                }
                Err((note, facts)) => {
                    push(issues, note);
                    facts.into_iter().for_each(|f| fact(FactsKind::Barcode(f)));
                    cross(&mut items);
                }
            }
        }
        ElementKind::Qr(p) => {
            match barcode::build_qr((cw, ch), p, scale.dots_per_mm, id, canvas.inverted_codes) {
                Ok((notes, facts, modules)) => {
                    notes.into_iter().for_each(|n| push(issues, n));
                    fact(FactsKind::Qr(facts));
                    items.push(Item::Modules(modules));
                }
                Err((note, facts)) => {
                    push(issues, note);
                    facts.into_iter().for_each(|f| fact(FactsKind::Qr(f)));
                    cross(&mut items);
                }
            }
        }
        ElementKind::Image(p) => {
            // An empty path, typically an optional field left blank,
            // means no image, as empty content means no text.
            if p.asset.trim().is_empty() {
                return items;
            }
            let result = match resources.asset(&p.asset) {
                Some(data) => picture::image_item(p, data, cw, ch, id),
                None => Err((
                    RenderIssueCode::MissingAsset,
                    missing_asset_message(&p.asset, e.source.kind(), id),
                )),
            };
            match result {
                Ok(image) => items.extend(image.map(Item::Image)),
                Err(note) => {
                    push(issues, note);
                    cross(&mut items);
                }
            }
        }
        ElementKind::Frame(p) => {
            items.extend(shapes::rect(cw, ch, p, scale.dots_per_mm).map(Item::Path));
        }
        ElementKind::Line(p) => {
            items.extend(shapes::line(cw, ch, p, scale.dots_per_mm).map(Item::Path));
        }
    }
    items
}

/// Names the resolved path and, when a placeholder produced it, the
/// expression it came from.
fn missing_asset_message(resolved: &str, source: &ElementKind, id: &str) -> String {
    match source {
        ElementKind::Image(src) if src.asset != resolved => {
            format!(
                "Missing asset `{resolved}` (from `{}`) for `{id}`",
                src.asset
            )
        }
        _ => format!("Missing asset `{resolved}` for `{id}`"),
    }
}
