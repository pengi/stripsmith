//! Layout of a bound template: the element tree as a [`LayoutTree`],
//! leaves measured at the render resolution, resolved to boxes in label
//! coordinates.

use stripsmith_layout::{
    self as engine, Available, ContainerStyle, LayoutTree, Measured, NodeId, Sides,
};
use stripsmith_model::{
    Axis, Bounds, CrossAlign, ElementKind, ElementRef, Elements, FontSize, Justify,
    LayoutDirection, Limits, Rotation, SizeRule, Template,
};

use crate::Dpi;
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

/// Lays out `t` and returns the box of every element in label coordinates,
/// in the order of [`Template::walk`].
///
/// The root is a free container for the canvas: `canvas_width` wide, or
/// hugging its width (along the tape) when `None`, and `canvas_height`
/// high. Free parents place children at their stored position, auto-layout
/// frames by their layout.
pub(crate) fn resolve(
    t: &Template,
    dpi: Dpi,
    canvas_width: Option<f64>,
    canvas_height: f64,
    fonts: &mut FontStore,
) -> Vec<Bounds> {
    let mut b = Builder::default();
    let children = b.add_children(t.top_level());
    let sizing = engine::Sizing::new(
        canvas_width.map_or_else(engine::SizeRule::hug, engine::SizeRule::fixed),
        engine::SizeRule::fixed(canvas_height),
    );
    let root = b.tree.container(ContainerStyle::free(), sizing, children);
    let mut measure =
        |e: &ElementRef<'_>, available: Available| measure_leaf(*e, available, dpi, fonts);
    let available = Available::new(canvas_width, Some(canvas_height));
    let layout = engine::compute(&b.tree, root, available, &mut measure);
    b.nodes
        .iter()
        .map(|id| {
            let r = id.and_then(|id| layout.rect(id)).unwrap_or_default();
            Bounds::new(r.x, r.y, r.width, r.height)
        })
        .collect()
}

/// Layout tree under construction, with each element's node in the order
/// of [`Template::walk`].
#[derive(Default)]
struct Builder<'a> {
    tree: LayoutTree<ElementRef<'a>>,
    nodes: Vec<Option<NodeId>>,
}

impl<'a> Builder<'a> {
    /// Adds the subtrees of `children`, each at its stored position when
    /// the parent is free.
    fn add_children(&mut self, children: Elements<'a>) -> Vec<NodeId> {
        children
            .iter()
            .map(|c| {
                let id = self.add(c);
                if let Some(p) = c.position() {
                    self.tree.set_position(id, p.x, p.y);
                }
                id
            })
            .collect()
    }

    /// Adds `e` and its subtree, recording nodes in depth-first draw order.
    fn add(&mut self, e: ElementRef<'a>) -> NodeId {
        let slot = self.nodes.len();
        // Containers are created after their children, so the node id is
        // known only once the subtree exists.
        self.nodes.push(None);
        let sizing = sizing(e);
        let id = match e.kind() {
            ElementKind::Frame(f) => {
                let children = self.add_children(f.arrangement.children());
                let style = match f.arrangement.layout() {
                    Some(a) => ContainerStyle::auto(auto_layout(a)),
                    None => ContainerStyle::free(),
                };
                self.tree.container(style, sizing, children)
            }
            _ => self.tree.leaf(e, sizing),
        };
        self.nodes[slot] = Some(id);
        id
    }
}

/// Maps the element's size rules to the engine's. Hug on an element
/// without natural size is fixed at its `min`, or 0; validation reports it.
fn sizing(e: ElementRef<'_>) -> engine::Sizing {
    let rule = |axis| {
        if let Some(v) = e.known_size(axis) {
            return engine::SizeRule::fixed(v);
        }
        let (mode, limits) = match e.size_rule(axis) {
            SizeRule::Fill(l) => (engine::SizeMode::Fill, l),
            SizeRule::Hug(l) => (engine::SizeMode::Hug, l),
            // `known_size` covers fixed rules.
            SizeRule::Fixed(v) => return engine::SizeRule::fixed(v),
        };
        let Limits { min, max } = limits;
        engine::SizeRule { mode, min, max }
    };
    engine::Sizing::new(rule(Axis::X), rule(Axis::Y))
}

/// Returns the size of an element on `axis` when nothing measures it: the
/// fixed size, else the `min` of hug or fill, else 0.
fn fallback_size(e: ElementRef<'_>, axis: Axis) -> f64 {
    match e.size_rule(axis) {
        SizeRule::Fixed(v) => v,
        SizeRule::Hug(l) | SizeRule::Fill(l) => l.min.unwrap_or(0.0),
    }
}

fn auto_layout(a: &stripsmith_model::AutoLayout) -> engine::AutoLayout {
    let padding = a.padding();
    engine::AutoLayout {
        direction: match a.direction() {
            LayoutDirection::Horizontal => engine::Direction::Horizontal,
            LayoutDirection::Vertical => engine::Direction::Vertical,
        },
        gap: a.gap(),
        padding: Sides {
            left: padding.left,
            right: padding.right,
            top: padding.top,
            bottom: padding.bottom,
        },
        justify: match a.justify() {
            Justify::Start => engine::Justify::Start,
            Justify::Center => engine::Justify::Center,
            Justify::End => engine::Justify::End,
            Justify::SpaceBetween => engine::Justify::SpaceBetween,
        },
        align: match a.align() {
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

/// Measures a leaf's content in mm: text with a fixed font size and QR
/// codes with a fixed module size as drawn, everything else by
/// [`fallback_size`]. Text gets a first baseline when unrotated.
fn measure_leaf(
    e: ElementRef<'_>,
    available: Available,
    dpi: Dpi,
    fonts: &mut FontStore,
) -> Measured {
    let x_mm = |dots: f64| dpi.x_dots_to_mm(dots + SIZE_SLACK_DOTS);
    let y_mm = |dots: f64| dpi.y_dots_to_mm(dots + SIZE_SLACK_DOTS);
    let fallback = Measured::new(fallback_size(e, Axis::X), fallback_size(e, Axis::Y));
    match e.kind() {
        ElementKind::Text(p) => {
            let FontSize::Fixed(pt) = p.size else {
                return fallback;
            };
            let spec = TextSpec {
                element: e.id(),
                content: &p.content,
                font: &p.font,
                size: TextSize::Fixed(pt),
                align_h: p.align.horizontal,
                align_v: p.align.vertical,
                line_spacing: p.line_spacing,
                px_per_pt: f64::from(dpi.y) / 72.0,
            };
            let Some(extent) = measure_text(fonts, &spec) else {
                return fallback;
            };
            let (w, h) = (whole_dots(extent.width_px), whole_dots(extent.height_px));
            match p.rotation {
                Rotation::R0 => {
                    // A fixed height moves the block by its vertical
                    // alignment, and the baseline with it.
                    let area_h = available
                        .height
                        .map_or(h, |mm| dpi.y_mm_to_dots(mm).round());
                    let baseline = extent.first_baseline_px(area_h as f32, p.align.vertical);
                    Measured::new(x_mm(w), y_mm(h))
                        .with_baseline(dpi.y_dots_to_mm(f64::from(baseline)))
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
            None => fallback,
        },
        ElementKind::Barcode(_)
        | ElementKind::Image(_)
        | ElementKind::Line(_)
        | ElementKind::Frame(_) => fallback,
    }
}

#[cfg(test)]
mod tests {
    use serde_json::{Map, Value, json};
    use stripsmith_model::{
        Arrangement, AutoChild, AutoLayout, Cassette, Color, ColumnAlign, Field, FontRef,
        FrameProps, FreeChild, FreeRule, Media, ModuleSize, Node, Padding, Point, QrProps,
        RowAlign, Size, Stroke, TapeMedia, TextProps, mm_to_dots, pt_p750w,
    };

    use super::*;
    use crate::test_util::fixture_resources;
    use crate::{
        FactsKind, MeasuredLabel, RenderIssueCode, RenderedLabel, Renderer, RendererOptions,
    };

    fn renderer() -> Renderer {
        Renderer::new(RendererOptions {
            system_fonts: false,
        })
    }

    fn hug() -> Size<SizeRule> {
        Size::both(SizeRule::hug())
    }

    fn auto(node: Node, size: Size<SizeRule>) -> AutoChild {
        AutoChild { size, node }
    }

    fn free(node: Node, x: f64, y: f64, size: Size<FreeRule>) -> FreeChild {
        FreeChild {
            position: Point::new(x, y),
            size,
            node,
        }
    }

    fn text_props(content: &str, pt: f64, weight: u16, italic: bool) -> TextProps {
        TextProps {
            content: content.into(),
            font: FontRef {
                weight,
                italic,
                ..FontRef::default()
            },
            size: FontSize::Fixed(pt),
            ..TextProps::default()
        }
    }

    fn text(id: &str, content: &str, pt: f64, weight: u16, italic: bool) -> Node {
        Node::new(
            id,
            ElementKind::Text(text_props(content, pt, weight, italic)),
        )
    }

    fn layout_frame(
        id: &str,
        layout: AutoLayout,
        stroke: Option<f64>,
        children: Vec<AutoChild>,
    ) -> Node {
        Node::new(
            id,
            ElementKind::Frame(FrameProps {
                stroke: stroke.map(Stroke::new),
                arrangement: Arrangement::Auto { layout, children },
                ..FrameProps::default()
            }),
        )
    }

    fn template_24(fields: &[&str], elements: Vec<FreeChild>) -> Template {
        let cassette = Cassette::laminated(24.0, Color::White, Color::Black);
        let media = Media::Tape(TapeMedia::brother(cassette, 180).unwrap());
        let mut t = Template::new("t", media);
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

    fn bounds(m: &MeasuredLabel, id: &str) -> Bounds {
        m.bounds_of(id).unwrap()
    }

    /// Element box in dots, unrounded: lines from the start of the label,
    /// pins from the top of the printable area.
    struct Dots {
        x0: f64,
        y0: f64,
        x1: f64,
        y1: f64,
    }

    fn dots(r: &RenderedLabel, id: &str) -> Dots {
        let b = r.bounds_of(id).unwrap();
        let g = r.geometry.as_tape().unwrap();
        let x = |mm: f64| mm_to_dots(g.margins.leading + mm, g.dpi_x);
        let y = |mm: f64| mm_to_dots(mm, g.dpi_y);
        Dots {
            x0: x(b.x),
            y0: y(b.y),
            x1: x(b.right()),
            y1: y(b.bottom()),
        }
    }

    fn assert_no_overflow(r: &RenderedLabel) {
        let overflow: Vec<_> = r
            .issues
            .iter()
            .filter(|i| i.code == RenderIssueCode::TextOverflow)
            .collect();
        assert!(overflow.is_empty(), "{overflow:?}");
    }

    /// Returns the lowest inked pin inside the box, from the top of the
    /// printable area: the baseline of text without descenders.
    fn lowest_ink(r: &RenderedLabel, f: &Dots) -> usize {
        let offset = r.geometry.as_tape().unwrap().tape_width.pin_offset as usize;
        let lines = f.x0.round() as usize..f.x1.round() as usize;
        (f.y0.round() as usize..f.y1.round() as usize)
            .rev()
            .find(|&y| lines.clone().any(|x| r.bitmap.get(x, offset + y)))
            .expect("ink in box")
    }

    /// Room name above rack and shelf on one baseline. `line_width` and
    /// `justify` set up the rack and shelf line.
    fn case_f_with(shelf_pt: f64, line_width: SizeRule, justify: Justify) -> Template {
        let room = text("room", "{{ room }}", 20.0, 700, false);
        let rack = text("rack", "{{ rack }}", 14.0, 400, true);
        let shelf = text("shelf", "{{ shelf }}", shelf_pt, 400, false);
        let line = layout_frame(
            "line",
            AutoLayout::row(1.4, justify, RowAlign::Baseline),
            None,
            vec![auto(rack, hug()), auto(shelf, hug())],
        );
        let stack = layout_frame(
            "stack",
            AutoLayout::column(0.4, Justify::Start, ColumnAlign::Start),
            None,
            vec![
                auto(room, hug()),
                auto(
                    line,
                    Size {
                        width: line_width,
                        height: SizeRule::hug(),
                    },
                ),
            ],
        );
        template_24(
            &["room", "rack", "shelf"],
            vec![free(stack, 0.0, 1.0, Size::both(FreeRule::hug()))],
        )
    }

    fn case_f(shelf_pt: f64) -> Template {
        case_f_with(shelf_pt, SizeRule::hug(), Justify::Start)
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

    fn margins(t: &Template) -> f64 {
        let m = t.media.as_tape().unwrap().margins;
        m.leading + m.trailing
    }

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
            assert_eq!(out.length_mm, m.length);
            let (stack, room, line) = (bounds(&m, "stack"), bounds(&m, "room"), bounds(&m, "line"));
            assert!((m.length - (margins(&t) + stack.width)).abs() < 1e-9);
            assert_eq!(stack.width, room.width.max(line.width));
            let (rack, shelf) = (bounds(&m, "rack"), bounds(&m, "shelf"));
            assert!((line.width - (rack.width + 1.4 + shelf.width)).abs() < 1e-9);
            assert!((line.y - (room.y + room.height + 0.4)).abs() < 1e-9);
            assert_eq!((stack.x, stack.y), (0.0, 1.0));
            lengths.push(m.length);
        }
        let room_first = r.measure_labels(&t, &rows[..1], &p, &res);
        let lab = r.measure_labels(&t, &rows[1..2], &p, &res);
        let wide = |m: &MeasuredLabel| (bounds(m, "room").width, bounds(m, "line").width);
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
        let t = case_f_with(14.0, SizeRule::fill(), Justify::SpaceBetween);
        let rows: Vec<_> = CASE_F_ROWS.iter().map(|pairs| row(pairs)).collect();
        let measured = r.measure_labels(&t, &rows, &p, &res);
        for m in &measured {
            let m = m.as_ref().unwrap();
            let (stack, room, line) = (bounds(m, "stack"), bounds(m, "room"), bounds(m, "line"));
            let (rack, shelf) = (bounds(m, "rack"), bounds(m, "shelf"));
            let content = rack.width + 1.4 + shelf.width;
            assert!((stack.width - room.width.max(content)).abs() < 1e-9);
            assert!((line.x - stack.x).abs() < 1e-9);
            assert!((line.width - stack.width).abs() < 1e-9);
            assert!((rack.x - line.x).abs() < 1e-9);
            assert!((shelf.right() - line.right()).abs() < 1e-9);
        }
        let wide = |k: usize| {
            let m = measured[k].as_ref().unwrap();
            (bounds(m, "room").width, bounds(m, "line").width)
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
                let rack = lowest_ink(&out, &dots(&out, "rack"));
                let shelf = lowest_ink(&out, &dots(&out, "shelf"));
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
    fn case_a(height: f64) -> Template {
        let qr = Node::new(
            "qr",
            ElementKind::Qr(QrProps {
                data: "X-1".into(),
                module_size: ModuleSize::Fixed(2),
                ..QrProps::default()
            }),
        );
        let name = text("name", "{{ name }}", 14.0, 400, false);
        let icon = Node::new(
            "icon",
            ElementKind::Frame(FrameProps {
                fill: true,
                ..FrameProps::default()
            }),
        );
        let outer = layout_frame(
            "outer",
            AutoLayout::Horizontal(stripsmith_model::LineLayout {
                gap: 1.5,
                padding: Padding::uniform(1.0),
                justify: Justify::Start,
                align: RowAlign::Center,
            }),
            Some(0.3),
            vec![
                auto(qr, hug()),
                auto(name, hug()),
                auto(icon, Size::<SizeRule>::fixed(5.0, 5.0)),
            ],
        );
        let size = Size {
            width: FreeRule::hug(),
            height: FreeRule::Fixed(height),
        };
        template_24(&["name"], vec![free(outer, 0.0, 0.0, size)])
    }

    #[test]
    fn resolved_bounds_outside_the_printable_area_give_issue() {
        let p = pt_p750w();
        let res = fixture_resources();
        let mut r = renderer();
        let row_with = |h: f64| {
            let tall = Node::new(
                "tall",
                ElementKind::Frame(FrameProps {
                    stroke: Some(Stroke::new(0.5)),
                    ..FrameProps::default()
                }),
            );
            let bar = layout_frame(
                "bar",
                AutoLayout::default(),
                None,
                vec![auto(tall, Size::<SizeRule>::fixed(5.0, h))],
            );
            template_24(
                &[],
                vec![free(bar, 0.0, 0.0, Size::<FreeRule>::fixed(20.0, 5.0))],
            )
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
    fn stored_boxes_outside_are_left_to_validation() {
        let p = pt_p750w();
        let mut r = renderer();
        let rect = Node::new("rect", ElementKind::Frame(FrameProps::rectangle()));
        let t = template_24(
            &[],
            vec![free(rect, 0.0, 10.0, Size::<FreeRule>::fixed(5.0, 30.0))],
        );
        let out = r.render(&t, &Map::new(), &p, &fixture_resources()).unwrap();
        assert!(out.issues.is_empty(), "{:?}", out.issues);
    }

    #[test]
    fn hugging_row_grows_with_text() {
        let p = pt_p750w();
        let res = fixture_resources();
        let mut r = renderer();
        let height = p.printable_height_mm(24.0).unwrap();
        let t = case_a(height);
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
            assert!(
                (p.x_mm_to_dots(qr.width) - 58.0).abs() < 1e-3,
                "{}",
                qr.width
            );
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
            assert!((name.x - (qr.right() + 1.5)).abs() < 1e-9);
            assert!((icon.x - (name.right() + 1.5)).abs() < 1e-9);
            assert!((outer.width - (icon.right() + 1.0)).abs() < 1e-9);
            assert_eq!(outer.height, height);
            assert!((qr.y - (outer.height - qr.height) / 2.0).abs() < 1e-9);
            assert!((icon.y - (outer.height - 5.0) / 2.0).abs() < 1e-9);
            lengths.push((m.length, name.width));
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
            auto(
                Node::new(id, ElementKind::Frame(FrameProps::rectangle())),
                Size::<SizeRule>::fixed(5.0, 5.0),
            )
        };
        let middle = Node::new(
            "middle",
            ElementKind::Text(TextProps {
                content: "Fills the middle".into(),
                ..TextProps::default()
            }),
        );
        let middle = auto(
            middle,
            Size {
                width: SizeRule::fill(),
                height: SizeRule::Fixed(6.0),
            },
        );
        let bar = layout_frame(
            "bar",
            AutoLayout::row(1.0, Justify::Start, RowAlign::Start),
            None,
            vec![icon("left"), middle, icon("right")],
        );
        let t = template_24(
            &[],
            vec![free(bar, 0.0, 0.0, Size::<FreeRule>::fixed(60.0, 10.0))],
        );
        let out = r.render(&t, &Map::new(), &p, &res).unwrap();
        assert!(out.issues.is_empty(), "{:?}", out.issues);
        let m = r.measure_labels(&t, &[Map::new()], &p, &res);
        let m = m[0].as_ref().unwrap();
        let middle = bounds(m, "middle");
        assert!((middle.x - 6.0).abs() < 1e-9);
        assert!((middle.width - 48.0).abs() < 1e-9);
        assert_eq!(middle.height, 6.0);
        assert!((bounds(m, "right").x - 55.0).abs() < 1e-9);
        assert!((m.length - 64.0).abs() < 1e-9);
    }

    #[test]
    fn hugged_text_lines_and_rotation() {
        let p = pt_p750w();
        let res = fixture_resources();
        let mut r = renderer();
        let hug = Size::both(FreeRule::hug());
        let one = text("one", "Ab", 12.0, 400, false);
        let two = text("two", "Ab\nAb", 12.0, 400, false);
        let turned = Node::new(
            "turned",
            ElementKind::Text(TextProps {
                rotation: Rotation::R90,
                ..text_props("Ab", 12.0, 400, false)
            }),
        );
        let t = template_24(
            &[],
            vec![
                free(one, 0.0, 0.0, hug),
                free(two, 20.0, 0.0, hug),
                free(turned, 30.0, 0.0, hug),
            ],
        );
        let out = r.render(&t, &Map::new(), &p, &res).unwrap();
        assert_no_overflow(&out);
        let m = r.measure_labels(&t, &[Map::new()], &p, &res);
        let m = m[0].as_ref().unwrap();
        let (one, two, turned) = (bounds(m, "one"), bounds(m, "two"), bounds(m, "turned"));
        // A second line adds one pitch: 12 pt at line spacing 1.
        assert_eq!(one.width, two.width);
        let pitch = two.height - one.height;
        assert!((p.y_mm_to_dots(pitch) - 30.0).abs() <= 1.0, "{pitch}");
        assert_eq!((turned.width, turned.height), (one.height, one.width));
        assert_eq!((one.x, two.x, turned.x), (0.0, 20.0, 30.0));
    }

    #[test]
    fn hug_without_natural_size_is_min_or_zero() {
        let p = pt_p750w();
        let mut r = renderer();
        let rect = Node::new("rect", ElementKind::Frame(FrameProps::rectangle()));
        let size = Size {
            width: FreeRule::Hug(stripsmith_model::Limits {
                min: Some(7.25),
                max: None,
            }),
            height: FreeRule::hug(),
        };
        let t = template_24(&[], vec![free(rect, 1.5, 2.0, size)]);
        let m = r.measure_labels(&t, &[Map::new()], &p, &fixture_resources());
        let m = m[0].as_ref().unwrap();
        assert_eq!(bounds(m, "rect"), Bounds::new(1.5, 2.0, 7.25, 0.0));
        assert_eq!(m.length, 2.0 + 8.75 + 2.0);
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
            assert_eq!(m.length, out.length_mm);
            assert_eq!(m.bounds, out.bounds);
        }
        // Missing values measure as their stand-ins and draw in those boxes.
        let partial = row(&[("room", "A"), ("shelf", " ")]);
        let filled = row(&[
            ("room", "A"),
            ("rack", "{{ rack }}"),
            ("shelf", "{{ shelf }}"),
        ]);
        let out = r.measure_labels(&t, &[partial.clone(), filled], &p, &res);
        let [partial_m, filled_m] = [0, 1].map(|i| out[i].as_ref().unwrap());
        assert_eq!(partial_m.missing, ["rack", "shelf"]);
        assert!(filled_m.missing.is_empty());
        assert_eq!(partial_m.bounds, filled_m.bounds);
        assert_eq!(partial_m.length, filled_m.length);
        let scene = r.scene(&t, &partial, &p, &res).unwrap();
        assert_eq!(scene.bounds, partial_m.bounds);
        // A row that cannot render fails alone.
        let mixed = [row(&[("room", &"W".repeat(1000))]), rows[0].clone()];
        let out = r.measure_labels(&t, &mixed, &p, &res);
        assert!(out[0].is_err() && out[1].is_ok());
    }
}
