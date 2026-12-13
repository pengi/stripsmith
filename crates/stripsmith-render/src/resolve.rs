//! Layout resolution: hug, fill and auto layout of a bound template turned
//! into concrete bounds, measured at the render resolution.

use stripsmith_layout::{
    self as engine, Available, ContainerStyle, LayoutTree, Measured, NodeId, Rect, Sides,
};
use stripsmith_model::{
    CrossAlign, DeviceProfile, Element, ElementKind, FontSize, Justify, LayoutDirection, Rotation,
    SizeMode, Template,
};

use crate::barcode::qr_side_dots;
use crate::fonts::FontStore;
use crate::text::{SizeRule as TextSize, TextSpec, measure_text};

/// Measured text extents below this many pixels past a whole dot count as
/// that dot; matches the slack of fit-to-frame sizing.
const MEASURE_EPS_PX: f32 = 0.01;

/// Added to each measured size in dots before conversion to mm. Bounds edges
/// round to whole dots one by one, so a width of exactly `n` dots that comes
/// back as `n - 1e-13` would draw one dot short at a position ending in half
/// a dot; the slack keeps it at `n`.
const SIZE_SLACK_DOTS: f64 = 1e-6;

/// Returns whether any element has hug or fill sizing, size limits, or an
/// auto layout. Templates without any keep their stored bounds unchanged.
pub(crate) fn needs_layout(t: &Template) -> bool {
    t.walk()
        .any(|n| !n.element.sizing.is_fixed() || n.element.auto_layout().is_some())
}

/// Replaces the bounds of `t` by their resolved positions and sizes.
///
/// The root is a free container for the content area: it hugs its width
/// (along the tape) and is `content_height_mm` high. Bounds stay relative to the parent's
/// bounds origin; children of free containers keep their stored x and y, and
/// every element keeps its stored size on axes that resolve as fixed.
pub(crate) fn resolve(
    t: &mut Template,
    profile: &DeviceProfile,
    content_height_mm: f64,
    fonts: &mut FontStore,
) {
    let resolved = {
        let mut b = Builder::default();
        let children: Vec<NodeId> = t
            .elements
            .iter()
            .map(|e| {
                let id = b.add(e, false);
                b.tree.set_position(id, e.bounds.x, e.bounds.y);
                id
            })
            .collect();
        let sizing = engine::Sizing::new(
            engine::SizeRule::hug(),
            engine::SizeRule::fixed(content_height_mm),
        );
        let root = b.tree.container(ContainerStyle::free(), sizing, children);
        let mut measure =
            |e: &&Element, available: Available| measure_leaf(e, available, profile, fonts);
        let available = Available::new(None, Some(content_height_mm));
        let layout = engine::compute(&b.tree, root, available, &mut measure);
        b.nodes
            .iter()
            .zip(&b.flexible)
            .map(|(id, &flexible)| Resolved {
                rect: id.and_then(|id| layout.rect(id)).unwrap_or_default(),
                flexible,
            })
            .collect::<Vec<_>>()
    };
    let mut next = 0;
    write_back(&mut t.elements, Rect::default(), true, &resolved, &mut next);
}

/// Resolved rectangle of an element, relative to the content origin.
struct Resolved {
    rect: Rect,
    /// Whether the width and height resolve as hug or fill, not fixed.
    flexible: [bool; 2],
}

/// Layout tree under construction, with each element's node and axis modes
/// in the order [`write_back`] visits them.
#[derive(Default)]
struct Builder<'a> {
    tree: LayoutTree<&'a Element>,
    nodes: Vec<Option<NodeId>>,
    flexible: Vec<[bool; 2]>,
}

impl<'a> Builder<'a> {
    /// Adds `e` and its subtree, recording nodes in depth-first draw order.
    fn add(&mut self, e: &'a Element, parent_auto: bool) -> NodeId {
        let slot = self.nodes.len();
        let (sizing, flexible) = sizing(e, parent_auto);
        // Containers are created after their children, so the node id is
        // known only once the subtree exists.
        self.nodes.push(None);
        self.flexible.push(flexible);
        let id = match &e.kind {
            ElementKind::Frame(g) => {
                let auto = g.layout.as_ref();
                let children: Vec<NodeId> = e
                    .children
                    .iter()
                    .map(|c| {
                        let id = self.add(c, auto.is_some());
                        if auto.is_none() {
                            self.tree.set_position(id, c.bounds.x, c.bounds.y);
                        }
                        id
                    })
                    .collect();
                let style = match auto {
                    Some(a) => ContainerStyle::auto(auto_layout(a)),
                    None => ContainerStyle::free(),
                };
                self.tree.container(style, sizing, children)
            }
            // Only frames have children; validation reports others.
            _ => self.tree.leaf(e, sizing),
        };
        self.nodes[slot] = Some(id);
        id
    }
}

/// Writes resolved bounds into `elements`, visiting them in the order of
/// [`Builder::add`]. `parent` is the parent's resolved rectangle.
fn write_back(
    elements: &mut [Element],
    parent: Rect,
    parent_free: bool,
    resolved: &[Resolved],
    next: &mut usize,
) {
    for e in elements {
        let Some(r) = resolved.get(*next) else {
            return;
        };
        *next += 1;
        // A free parent places children at their stored position; keeping
        // it avoids round-off from subtracting the parent's origin.
        if !parent_free {
            e.bounds.x = r.rect.x - parent.x;
            e.bounds.y = r.rect.y - parent.y;
        }
        if r.flexible[0] {
            e.bounds.w = r.rect.width;
        }
        if r.flexible[1] {
            e.bounds.h = r.rect.height;
        }
        if e.is_frame() {
            let free = e.auto_layout().is_none();
            write_back(&mut e.children, r.rect, free, resolved, next);
        }
    }
}

/// Maps the element's sizing to the engine's, with whether each axis is
/// flexible. Hug on an element without a natural size, and fill outside an
/// auto layout parent, become the stored bounds size. Limits apply to hug
/// and fill only.
fn sizing(e: &Element, parent_auto: bool) -> (engine::Sizing, [bool; 2]) {
    let natural = e.has_natural_size();
    let rule = |r: &stripsmith_model::SizeRule, stored: f64| {
        let mode = match r.mode {
            SizeMode::Hug if natural => engine::SizeMode::Hug,
            SizeMode::Fill if parent_auto => engine::SizeMode::Fill,
            SizeMode::Fixed | SizeMode::Hug | SizeMode::Fill => {
                return (engine::SizeRule::fixed(stored), false);
            }
        };
        let rule = engine::SizeRule {
            mode,
            min: r.min_mm,
            max: r.max_mm,
        };
        (rule, true)
    };
    let (horizontal, h) = rule(&e.sizing.width, e.bounds.w);
    let (vertical, v) = rule(&e.sizing.height, e.bounds.h);
    (engine::Sizing::new(horizontal, vertical), [h, v])
}

fn auto_layout(a: &stripsmith_model::AutoLayout) -> engine::AutoLayout {
    engine::AutoLayout {
        direction: match a.direction {
            LayoutDirection::Horizontal => engine::Direction::Horizontal,
            LayoutDirection::Vertical => engine::Direction::Vertical,
        },
        gap: a.gap_mm,
        padding: Sides {
            left: a.padding.left_mm,
            right: a.padding.right_mm,
            top: a.padding.top_mm,
            bottom: a.padding.bottom_mm,
        },
        justify: match a.justify {
            Justify::Start => engine::Justify::Start,
            Justify::Center => engine::Justify::Center,
            Justify::End => engine::Justify::End,
            Justify::SpaceBetween => engine::Justify::SpaceBetween,
        },
        align: match a.align {
            CrossAlign::Start => engine::Align::Start,
            CrossAlign::Center => engine::Align::Center,
            CrossAlign::End => engine::Align::End,
            CrossAlign::Baseline => engine::Align::Baseline,
        },
    }
}

/// Returns whole dots covering `px` measured pixels.
fn whole_dots(px: f32) -> f64 {
    f64::from((px - MEASURE_EPS_PX).ceil().max(0.0))
}

/// Measures a leaf's content in mm: text with a point size and QR codes
/// with a fixed module size as drawn, everything else as its stored bounds.
/// Text gets a first baseline when unrotated.
fn measure_leaf(
    e: &Element,
    available: Available,
    profile: &DeviceProfile,
    fonts: &mut FontStore,
) -> Measured {
    let x_mm = |dots: f64| profile.x_dots_to_mm(dots + SIZE_SLACK_DOTS);
    let y_mm = |dots: f64| profile.y_dots_to_mm(dots + SIZE_SLACK_DOTS);
    let stored = Measured::new(e.bounds.w, e.bounds.h);
    match &e.kind {
        ElementKind::Text(p) => {
            let FontSize::Points { pt } = p.size else {
                return stored;
            };
            let spec = TextSpec {
                element: &e.id,
                content: &p.content,
                font: &p.font,
                size: TextSize::Fixed(pt),
                align_h: p.align_h,
                align_v: p.align_v,
                line_spacing: p.line_spacing,
                px_per_pt: f64::from(profile.dpi_y) / 72.0,
            };
            let Some(extent) = measure_text(fonts, &spec) else {
                return stored;
            };
            let (w, h) = (whole_dots(extent.width_px), whole_dots(extent.height_px));
            match e.bounds.rotation {
                Rotation::R0 => {
                    // A fixed height moves the block by its vertical
                    // alignment, and the baseline with it.
                    let area_h = available
                        .height
                        .map_or(h, |mm| profile.y_mm_to_dots(mm).round());
                    let baseline = extent.first_baseline_px(area_h as f32, p.align_v);
                    Measured::new(x_mm(w), y_mm(h))
                        .with_baseline(profile.y_dots_to_mm(f64::from(baseline)))
                }
                // Upside-down or vertical lines have no baseline to share
                // with upright neighbours.
                Rotation::R180 => Measured::new(x_mm(w), y_mm(h)),
                Rotation::R90 | Rotation::R270 => Measured::new(x_mm(h), y_mm(w)),
            }
        }
        ElementKind::Qr(q) => match qr_side_dots(q) {
            Some(side) => {
                let side = side as f64;
                Measured::new(x_mm(side), y_mm(side))
            }
            None => stored,
        },
        ElementKind::Barcode(_)
        | ElementKind::Image(_)
        | ElementKind::Line(_)
        | ElementKind::Frame(_) => stored,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Map, Value, json};
    use stripsmith_model::{
        AutoLayout, Bounds, Color, Field, FontRef, FrameProps, LabelLength, Padding, QrProps,
        SizeRule, Sizing, TapeSpec, TextProps, pt_p750w,
    };

    use super::*;
    use crate::test_util::fixture_resources;
    use crate::{
        BoundsDots, FactsKind, MeasuredLabel, RenderIssueCode, RenderedLabel, Renderer,
        RendererOptions,
    };

    fn renderer() -> Renderer {
        Renderer::new(RendererOptions {
            system_fonts: false,
        })
    }

    fn sizing(width: SizeMode, height: SizeMode) -> Sizing {
        Sizing {
            width: SizeRule::new(width),
            height: SizeRule::new(height),
        }
    }

    fn text(id: &str, content: &str, pt: f64, weight: u16, italic: bool) -> Element {
        let mut e = Element::new(
            id,
            Bounds::new(0.0, 0.0, 1.0, 1.0),
            ElementKind::Text(TextProps {
                content: content.into(),
                font: FontRef {
                    weight,
                    italic,
                    ..FontRef::default()
                },
                size: FontSize::Points { pt },
                ..TextProps::default()
            }),
        );
        e.sizing = Sizing::hug();
        e
    }

    fn layout_frame(
        id: &str,
        bounds: Bounds,
        layout: AutoLayout,
        sizing: Sizing,
        stroke_mm: f64,
        children: Vec<Element>,
    ) -> Element {
        let mut e = Element::new(
            id,
            bounds,
            ElementKind::Frame(FrameProps {
                layout: Some(layout),
                stroke_mm,
                ..FrameProps::default()
            }),
        );
        e.sizing = sizing;
        e.children = children;
        e
    }

    fn template_24(fields: &[&str], elements: Vec<Element>) -> Template {
        let mut t = Template::new("t", TapeSpec::laminated(24.0, Color::White, Color::Black));
        t.length = LabelLength::Auto { min_mm: 0.0 };
        t.fields = fields.iter().map(|f| Field::new(*f)).collect();
        t.elements = elements;
        t
    }

    fn row(pairs: &[(&str, &str)]) -> Map<String, Value> {
        pairs
            .iter()
            .map(|(k, v)| ((*k).to_owned(), json!(v)))
            .collect()
    }

    fn bounds<'a>(m: &'a MeasuredLabel, id: &str) -> &'a crate::ElementBounds {
        m.bounds.iter().find(|f| f.element_id == id).unwrap()
    }

    fn dots<'a>(r: &'a RenderedLabel, id: &str) -> &'a BoundsDots {
        r.bounds.iter().find(|f| f.element_id == id).unwrap()
    }

    fn assert_no_overflow(r: &RenderedLabel) {
        let overflow: Vec<_> = r
            .issues
            .iter()
            .filter(|i| i.code == RenderIssueCode::TextOverflow)
            .collect();
        assert!(overflow.is_empty(), "{overflow:?}");
    }

    /// Returns the lowest inked pin inside the bounds, from the top of the
    /// printable area: the baseline of text without descenders.
    fn lowest_ink(r: &RenderedLabel, f: &BoundsDots) -> usize {
        let offset = r.geometry.tape_width.pin_offset as usize;
        let lines = f.x0.round() as usize..f.x1.round() as usize;
        (f.y0.round() as usize..f.y1.round() as usize)
            .rev()
            .find(|&y| lines.clone().any(|x| r.bitmap.get(x, offset + y)))
            .expect("ink in bounds")
    }

    /// Room name above rack and shelf on one baseline.
    fn case_f(shelf_pt: f64) -> Template {
        let room = text("room", "{{ room }}", 20.0, 700, false);
        let rack = text("rack", "{{ rack }}", 14.0, 400, true);
        let shelf = text("shelf", "{{ shelf }}", shelf_pt, 400, false);
        let line = layout_frame(
            "line",
            Bounds::new(0.0, 0.0, 1.0, 1.0),
            AutoLayout {
                gap_mm: 1.4,
                align: CrossAlign::Baseline,
                ..AutoLayout::default()
            },
            Sizing::hug(),
            0.0,
            vec![rack, shelf],
        );
        let stack = layout_frame(
            "stack",
            Bounds::new(0.0, 1.0, 1.0, 1.0),
            AutoLayout {
                direction: LayoutDirection::Vertical,
                gap_mm: 0.4,
                ..AutoLayout::default()
            },
            Sizing::hug(),
            0.0,
            vec![room, line],
        );
        template_24(&["room", "rack", "shelf"], vec![stack])
    }

    const CASE_F_ROWS: [[(&str, &str); 3]; 3] = [
        [
            ("room", "Server room"),
            ("rack", "Rack 14"),
            ("shelf", "Shelf 3"),
        ],
        [
            ("room", "Lab 3"),
            ("rack", "Cabinet A"),
            ("shelf", "Shelf 12, top"),
        ],
        [("room", "Store"), ("rack", "R2"), ("shelf", "S1")],
    ];

    #[test]
    fn stack_length_follows_longest_line() {
        let p = pt_p750w();
        let res = fixture_resources();
        let mut r = renderer();
        let t = case_f(14.0);
        let rows: Vec<_> = CASE_F_ROWS.iter().map(|pairs| row(pairs)).collect();
        let measured = r.measure_labels(&t, &rows, &p, &res);
        let mut lengths = Vec::new();
        for (data, m) in rows.iter().zip(measured) {
            let m = m.unwrap();
            let out = r.render(&t, data, &p, &res).unwrap();
            assert_no_overflow(&out);
            assert_eq!(out.length_mm, m.length_mm);
            let (stack, room, line) = (bounds(&m, "stack"), bounds(&m, "room"), bounds(&m, "line"));
            let margins = t.margins.leading_mm + t.margins.trailing_mm;
            assert!((m.length_mm - (margins + stack.w)).abs() < 1e-9);
            assert_eq!(stack.w, room.w.max(line.w));
            let (rack, shelf) = (bounds(&m, "rack"), bounds(&m, "shelf"));
            assert!((line.w - (rack.w + 1.4 + shelf.w)).abs() < 1e-9);
            assert!((line.y - (room.y + room.h + 0.4)).abs() < 1e-9);
            lengths.push(m.length_mm);
        }
        let room_first = r.measure_labels(&t, &rows[..1], &p, &res);
        let lab = r.measure_labels(&t, &rows[1..2], &p, &res);
        let wide = |m: &MeasuredLabel| (bounds(m, "room").w, bounds(m, "line").w);
        let (room_w, line_w) = wide(room_first[0].as_ref().unwrap());
        assert!(room_w > line_w, "room line sets the length");
        let (room_w, line_w) = wide(lab[0].as_ref().unwrap());
        assert!(line_w > room_w, "rack and shelf line sets the length");
        assert!(lengths[0] != lengths[1] && lengths[1] != lengths[2] && lengths[0] != lengths[2]);
    }

    /// Case F with the rack and shelf line filling the stack's width and
    /// spreading its texts apart.
    #[test]
    fn fill_line_spans_hugging_stack() {
        let p = pt_p750w();
        let res = fixture_resources();
        let mut r = renderer();
        let mut t = case_f(14.0);
        let line = &mut t.elements[0].children[1];
        line.sizing.width = SizeRule::new(SizeMode::Fill);
        if let ElementKind::Frame(f) = &mut line.kind {
            f.layout.as_mut().unwrap().justify = Justify::SpaceBetween;
        }
        let rows: Vec<_> = CASE_F_ROWS.iter().map(|pairs| row(pairs)).collect();
        let measured = r.measure_labels(&t, &rows, &p, &res);
        for m in &measured {
            let m = m.as_ref().unwrap();
            let (stack, room, line) = (bounds(m, "stack"), bounds(m, "room"), bounds(m, "line"));
            let (rack, shelf) = (bounds(m, "rack"), bounds(m, "shelf"));
            let content = rack.w + 1.4 + shelf.w;
            assert!((stack.w - room.w.max(content)).abs() < 1e-9);
            assert!((line.x - stack.x).abs() < 1e-9);
            assert!((line.w - stack.w).abs() < 1e-9);
            assert!((rack.x - line.x).abs() < 1e-9);
            assert!((shelf.x + shelf.w - (line.x + line.w)).abs() < 1e-9);
        }
        let wide = |k: usize| {
            let m = measured[k].as_ref().unwrap();
            (bounds(m, "room").w, bounds(m, "line").w)
        };
        let (room_w, line_w) = wide(0);
        assert_eq!(line_w, room_w, "line stretches to the room name");
        let (room_w, line_w) = wide(1);
        assert!(line_w > room_w, "line content sets the stack width");
    }

    #[test]
    fn baseline_row_aligns_drawn_baselines() {
        let p = pt_p750w();
        let res = fixture_resources();
        let mut r = renderer();
        // Rows without descenders: the lowest ink is the baseline.
        for shelf_pt in [14.0, 9.0] {
            let t = case_f(shelf_pt);
            for pairs in [&CASE_F_ROWS[0], &CASE_F_ROWS[2]] {
                let out = r.render(&t, &row(pairs), &p, &res).unwrap();
                assert_no_overflow(&out);
                let rack = lowest_ink(&out, dots(&out, "rack"));
                let shelf = lowest_ink(&out, dots(&out, "shelf"));
                assert!(
                    rack.abs_diff(shelf) <= 1,
                    "{shelf_pt} pt: {rack} vs {shelf}"
                );
            }
        }
        // The smaller shelf text sits lower to share the baseline.
        let out = r
            .render(&case_f(9.0), &row(&CASE_F_ROWS[0]), &p, &res)
            .unwrap();
        assert!(dots(&out, "shelf").y0 > dots(&out, "rack").y0);
    }

    /// Outlined row of a QR code, a name and an icon, as high as the tape.
    fn case_a() -> Template {
        let mut qr = Element::new(
            "qr",
            Bounds::new(0.0, 0.0, 1.0, 1.0),
            ElementKind::Qr(QrProps {
                data: "X-1".into(),
                module_dots: Some(2),
                ..QrProps::default()
            }),
        );
        qr.sizing = Sizing::hug();
        let name = text("name", "{{ name }}", 14.0, 400, false);
        let icon = Element::new(
            "icon",
            Bounds::new(0.0, 0.0, 5.0, 5.0),
            ElementKind::Frame(FrameProps {
                fill: true,
                ..FrameProps::default()
            }),
        );
        let height = pt_p750w().printable_height_mm(24.0).unwrap();
        let outer = layout_frame(
            "outer",
            Bounds::new(0.0, 0.0, 1.0, height),
            AutoLayout {
                gap_mm: 1.5,
                padding: Padding {
                    left_mm: 1.0,
                    right_mm: 1.0,
                    top_mm: 1.0,
                    bottom_mm: 1.0,
                },
                align: CrossAlign::Center,
                ..AutoLayout::default()
            },
            sizing(SizeMode::Hug, SizeMode::Fixed),
            0.3,
            vec![qr, name, icon],
        );
        template_24(&["name"], vec![outer])
    }

    #[test]
    fn resolved_bounds_outside_the_printable_area_give_issue() {
        let p = pt_p750w();
        let res = fixture_resources();
        let mut r = renderer();
        let child = |h: f64| {
            Element::new(
                "tall",
                Bounds::new(0.0, 0.0, 5.0, h),
                ElementKind::Frame(FrameProps {
                    stroke_mm: 0.5,
                    ..FrameProps::default()
                }),
            )
        };
        let row_with = |h: f64| {
            let bar = layout_frame(
                "bar",
                Bounds::new(0.0, 0.0, 20.0, 5.0),
                AutoLayout::default(),
                Sizing::default(),
                0.0,
                vec![child(h)],
            );
            template_24(&[], vec![bar])
        };
        let outside = |t: &Template, r: &mut Renderer| {
            r.render(t, &Map::new(), &p, &res)
                .unwrap()
                .issues
                .into_iter()
                .filter(|i| i.code == RenderIssueCode::OutsidePrintableArea)
                .collect::<Vec<_>>()
        };

        assert!(outside(&row_with(5.0), &mut r).is_empty());

        let issues = outside(&row_with(30.0), &mut r);
        assert_eq!(issues.len(), 1, "{issues:?}");
        assert_eq!(issues[0].element_id.as_deref(), Some("tall"));
        assert_eq!(issues[0].severity, stripsmith_model::Severity::Error);
        assert!(
            issues[0].message.starts_with(
                "Outside printable area: `tall` bottom edge at 30.00 mm, printable height "
            ),
            "{}",
            issues[0].message
        );
    }

    #[test]
    fn hugging_row_grows_with_text() {
        let p = pt_p750w();
        let res = fixture_resources();
        let mut r = renderer();
        let t = case_a();
        let rows = [row(&[("name", "Ada")]), row(&[("name", "Ada Lovelace")])];
        let mut lengths = Vec::new();
        for data in &rows {
            let out = r.render(&t, data, &p, &res).unwrap();
            assert!(out.issues.is_empty(), "{:?}", out.issues);
            let m = r.measure_labels(&t, std::slice::from_ref(data), &p, &res);
            let m = m[0].as_ref().unwrap();
            let (outer, qr, name, icon) = (
                bounds(m, "outer"),
                bounds(m, "qr"),
                bounds(m, "name"),
                bounds(m, "icon"),
            );
            // 21 modules + 2 x 4 quiet, 2 dots each.
            assert!((p.x_mm_to_dots(qr.w) - 58.0).abs() < 1e-3, "{}", qr.w);
            let FactsKind::Qr(facts) = &out
                .facts
                .iter()
                .find(|f| f.element_id == "qr")
                .unwrap()
                .kind
            else {
                panic!("expected qr facts")
            };
            assert_eq!(facts.module_dots, 2);
            assert!((qr.x - 1.0).abs() < 1e-9);
            assert!((name.x - (qr.x + qr.w + 1.5)).abs() < 1e-9);
            assert!((icon.x - (name.x + name.w + 1.5)).abs() < 1e-9);
            assert!((outer.w - (icon.x + icon.w + 1.0)).abs() < 1e-9);
            assert_eq!(outer.h, t.elements[0].bounds.h);
            assert!((qr.y - (outer.h - qr.h) / 2.0).abs() < 1e-9);
            assert!((icon.y - (outer.h - 5.0) / 2.0).abs() < 1e-9);
            lengths.push((m.length_mm, name.w));
        }
        let grow = lengths[1].0 - lengths[0].0;
        assert!(grow > 5.0);
        assert!((grow - (lengths[1].1 - lengths[0].1)).abs() < 1e-9);
    }

    #[test]
    fn fill_child_takes_remaining_width() {
        let p = pt_p750w();
        let res = fixture_resources();
        let mut r = renderer();
        let icon = |id: &str| {
            Element::new(
                id,
                Bounds::new(0.0, 0.0, 5.0, 5.0),
                ElementKind::Frame(FrameProps::rectangle()),
            )
        };
        let mut middle = Element::new(
            "middle",
            Bounds::new(0.0, 0.0, 10.0, 6.0),
            ElementKind::Text(TextProps {
                content: "Fills the middle".into(),
                ..TextProps::default()
            }),
        );
        middle.sizing = sizing(SizeMode::Fill, SizeMode::Fixed);
        let bar = layout_frame(
            "bar",
            Bounds::new(0.0, 0.0, 60.0, 10.0),
            AutoLayout {
                gap_mm: 1.0,
                ..AutoLayout::default()
            },
            Sizing::default(),
            0.0,
            vec![icon("left"), middle, icon("right")],
        );
        let t = template_24(&[], vec![bar]);
        let out = r.render(&t, &Map::new(), &p, &res).unwrap();
        assert!(out.issues.is_empty(), "{:?}", out.issues);
        let m = r.measure_labels(&t, &[Map::new()], &p, &res);
        let m = m[0].as_ref().unwrap();
        let middle = bounds(m, "middle");
        assert!((middle.x - 6.0).abs() < 1e-9);
        assert!((middle.w - 48.0).abs() < 1e-9);
        assert_eq!(middle.h, 6.0);
        assert!((bounds(m, "right").x - 55.0).abs() < 1e-9);
        assert!((m.length_mm - 64.0).abs() < 1e-9);
    }

    #[test]
    fn hugged_text_lines_and_rotation() {
        let p = pt_p750w();
        let res = fixture_resources();
        let mut r = renderer();
        let one = text("one", "Ab", 12.0, 400, false);
        let mut two = text("two", "Ab\nAb", 12.0, 400, false);
        two.bounds.x = 20.0;
        let mut turned = text("turned", "Ab", 12.0, 400, false);
        turned.bounds = Bounds {
            rotation: Rotation::R90,
            ..Bounds::new(30.0, 0.0, 1.0, 1.0)
        };
        let t = template_24(&[], vec![one, two, turned]);
        let out = r.render(&t, &Map::new(), &p, &res).unwrap();
        assert_no_overflow(&out);
        let m = r.measure_labels(&t, &[Map::new()], &p, &res);
        let m = m[0].as_ref().unwrap();
        let (one, two, turned) = (bounds(m, "one"), bounds(m, "two"), bounds(m, "turned"));
        // A second line adds one pitch: 12 pt at line spacing 1.
        assert_eq!(one.w, two.w);
        let pitch = two.h - one.h;
        assert!((p.y_mm_to_dots(pitch) - 30.0).abs() <= 1.0, "{pitch}");
        assert_eq!((turned.w, turned.h), (one.h, one.w));
        assert_eq!((one.x, two.x, turned.x), (0.0, 20.0, 30.0));
    }

    #[test]
    fn hug_on_empty_frame_keeps_bounds() {
        let p = pt_p750w();
        let mut r = renderer();
        let mut rect = Element::new(
            "rect",
            Bounds::new(1.5, 2.0, 7.25, 3.0),
            ElementKind::Frame(FrameProps::rectangle()),
        );
        rect.sizing = Sizing::hug();
        rect.sizing.width.max_mm = Some(4.0);
        let t = template_24(&[], vec![rect]);
        let m = r.measure_labels(&t, &[Map::new()], &p, &fixture_resources());
        let m = m[0].as_ref().unwrap();
        let f = bounds(m, "rect");
        assert_eq!((f.x, f.y, f.w, f.h), (1.5, 2.0, 7.25, 3.0));
        assert_eq!(m.length_mm, 2.0 + 8.75 + 2.0);
    }

    #[test]
    fn measure_matches_render() {
        let p = pt_p750w();
        let res = fixture_resources();
        let mut r = renderer();
        let t = case_f(14.0);
        let rows: Vec<_> = CASE_F_ROWS.iter().map(|pairs| row(pairs)).collect();
        let measured = r.measure_labels(&t, &rows, &p, &res);
        assert_eq!(measured.len(), 3);
        for (data, m) in rows.iter().zip(&measured) {
            let m = m.as_ref().unwrap();
            let out = r.render(&t, data, &p, &res).unwrap();
            assert_eq!(m.length_mm, out.length_mm);
            assert_eq!(m.bounds.len(), out.bounds.len());
            let lead = t.margins.leading_mm;
            for (f, d) in m.bounds.iter().zip(&out.bounds) {
                assert_eq!(f.element_id, d.element_id);
                assert_eq!(p.x_mm_to_dots(lead + f.x), d.x0);
                assert_eq!(p.y_mm_to_dots(f.y), d.y0);
                assert_eq!(p.x_mm_to_dots(lead + f.x + f.w), d.x1);
                assert_eq!(p.y_mm_to_dots(f.y + f.h), d.y1);
            }
        }
        // A row that fails to bind fails alone.
        let mixed = [row(&[("room", "A")]), rows[0].clone()];
        let out = r.measure_labels(&t, &mixed, &p, &res);
        assert!(out[0].is_err() && out[1].is_ok());
    }
}
