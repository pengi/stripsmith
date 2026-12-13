//! Content sizing: how the content of an element relates to its box, per
//! element kind, independent of how the kind stores it.
//!
//! Editors and MCP clients read [`Node::content_sizing`] and write changes
//! with [`ContentSizing::patch`], an `update_element` merge patch, so
//! neither touches kind-specific fields.

use serde_json::{Map, Value, json};

use crate::element::{ElementKind, FontSize, ImageFit, ModuleSize, Node, QR_MAX_MODULE_SIZE};

/// Relation of an element's content to its box.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContentMode {
    /// The content keeps its own size; the box can hug it.
    Fixed,
    /// The content scales to the box.
    FitBox,
}

/// Content sizing of one element: the current mode with the options of its
/// kind. Frames and lines have none; a frame's content is its children.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum ContentSizing {
    Text(FontSize),
    Qr(ModuleSize),
    /// Scales to the box; no fixed size yet.
    Image {
        fit: ImageFit,
    },
    /// Scales to the box; no options.
    Barcode,
}

impl ContentSizing {
    /// Returns the current mode.
    pub fn mode(&self) -> ContentMode {
        match self {
            ContentSizing::Text(FontSize::Fixed(_)) | ContentSizing::Qr(ModuleSize::Fixed(_)) => {
                ContentMode::Fixed
            }
            ContentSizing::Text(FontSize::FitBox { .. })
            | ContentSizing::Qr(ModuleSize::FitBox)
            | ContentSizing::Image { .. }
            | ContentSizing::Barcode => ContentMode::FitBox,
        }
    }

    /// Returns the modes the kind offers, in display order.
    pub fn modes(&self) -> &'static [ContentMode] {
        match self {
            ContentSizing::Text(_) | ContentSizing::Qr(_) => {
                &[ContentMode::Fixed, ContentMode::FitBox]
            }
            ContentSizing::Image { .. } | ContentSizing::Barcode => &[ContentMode::FitBox],
        }
    }

    /// Returns whether hug can measure the content: only fixed content has
    /// a size of its own.
    pub fn has_natural_size(&self) -> bool {
        self.mode() == ContentMode::Fixed
    }

    /// Returns the sizing switched to `mode`, keeping the content's look.
    ///
    /// To Fixed, `fitted` is the size the content renders at now in the
    /// kind's unit (text: points, QR: dots per module), from render facts.
    /// Without it, text takes its maximum and QR one dot, the size of a
    /// code that does not fit the box. To Fit box, text keeps its point
    /// size as the maximum. A mode the kind does not offer, or the current
    /// mode, returns the sizing unchanged.
    pub fn with_mode(self, mode: ContentMode, fitted: Option<f64>) -> Self {
        let fitted = fitted.filter(|v| v.is_finite() && *v > 0.0);
        match (self, mode) {
            (ContentSizing::Text(FontSize::FitBox { max }), ContentMode::Fixed) => {
                ContentSizing::Text(FontSize::Fixed(fitted.unwrap_or(max)))
            }
            (ContentSizing::Text(FontSize::Fixed(pt)), ContentMode::FitBox) => {
                ContentSizing::Text(FontSize::FitBox { max: pt })
            }
            (ContentSizing::Qr(ModuleSize::FitBox), ContentMode::Fixed) => {
                let dots = fitted.map_or(1.0, f64::round);
                ContentSizing::Qr(ModuleSize::Fixed(
                    dots.clamp(1.0, f64::from(QR_MAX_MODULE_SIZE)) as u8,
                ))
            }
            (ContentSizing::Qr(ModuleSize::Fixed(_)), ContentMode::FitBox) => {
                ContentSizing::Qr(ModuleSize::FitBox)
            }
            (s, _) => s,
        }
    }

    /// Returns the `update_element` properties (a JSON merge patch) that
    /// give an element of the same kind this sizing. Empty for barcodes.
    pub fn patch(&self) -> Map<String, Value> {
        let (key, value) = match *self {
            ContentSizing::Text(size) => ("size", json!(size)),
            ContentSizing::Qr(size) => ("module_size", json!(size)),
            ContentSizing::Image { fit } => ("fit", json!(fit)),
            ContentSizing::Barcode => return Map::new(),
        };
        Map::from_iter([(key.to_owned(), value)])
    }
}

impl ElementKind {
    /// Returns the content sizing of the kind, `None` for frames and lines.
    pub fn content_sizing(&self) -> Option<ContentSizing> {
        Some(match self {
            ElementKind::Text(t) => ContentSizing::Text(t.size),
            ElementKind::Qr(q) => ContentSizing::Qr(q.module_size),
            ElementKind::Image(i) => ContentSizing::Image { fit: i.fit },
            ElementKind::Barcode(_) => ContentSizing::Barcode,
            ElementKind::Frame(_) | ElementKind::Line(_) => return None,
        })
    }
}

impl Node {
    /// Returns the content sizing of the node, `None` for frames and lines.
    pub fn content_sizing(&self) -> Option<ContentSizing> {
        self.kind.content_sizing()
    }

    /// Returns whether hug can measure the node: fixed content (text with a
    /// fixed font size, QR with a fixed module size) or a frame with
    /// children. Hug on any other node acts as fixed at its `min`, or 0.
    pub fn has_natural_size(&self) -> bool {
        match self.content_sizing() {
            Some(c) => c.has_natural_size(),
            None => self.is_frame() && !self.children().is_empty(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::element::{
        Arrangement, BarcodeProps, FrameProps, ImageProps, LineProps, QrProps, TextProps,
    };
    use crate::placement::{FreeChild, FreeRule, Point, Size};
    use crate::{Command, Template};

    fn node(kind: ElementKind) -> Node {
        Node::new("e", kind)
    }

    /// Applies `c.patch()` to `n` through `update_element`; returns the
    /// node's content sizing afterwards.
    fn round_trip(n: &Node, c: ContentSizing) -> Option<ContentSizing> {
        let mut t = Template::new("t", crate::Media::default());
        t.elements.push(FreeChild {
            position: Point::default(),
            size: Size::<FreeRule>::fixed(10.0, 5.0),
            node: n.clone(),
        });
        Command::UpdateElement {
            id: n.id.clone(),
            properties: c.patch(),
        }
        .apply(&mut t)
        .unwrap();
        t.node(&n.id).unwrap().content_sizing()
    }

    fn text(size: FontSize) -> Node {
        node(ElementKind::Text(TextProps {
            size,
            ..TextProps::default()
        }))
    }

    fn qr(module_size: ModuleSize) -> Node {
        node(ElementKind::Qr(QrProps {
            module_size,
            ..QrProps::default()
        }))
    }

    #[test]
    fn text_round_trips_both_modes() {
        let n = text(FontSize::FitBox { max: 40.0 });
        assert_eq!(
            n.content_sizing(),
            Some(ContentSizing::Text(FontSize::FitBox { max: 40.0 }))
        );
        for c in [
            ContentSizing::Text(FontSize::Fixed(12.5)),
            ContentSizing::Text(FontSize::FitBox { max: 30.0 }),
        ] {
            assert_eq!(round_trip(&n, c), Some(c));
            assert_eq!(round_trip(&text(FontSize::Fixed(9.0)), c), Some(c));
        }
    }

    #[test]
    fn qr_round_trips_both_modes() {
        for c in [
            ContentSizing::Qr(ModuleSize::Fixed(3)),
            ContentSizing::Qr(ModuleSize::FitBox),
        ] {
            assert_eq!(round_trip(&qr(ModuleSize::FitBox), c), Some(c));
            assert_eq!(round_trip(&qr(ModuleSize::Fixed(2)), c), Some(c));
        }
    }

    #[test]
    fn image_and_barcode_round_trip() {
        let image = node(ElementKind::Image(ImageProps::default()));
        let cover = ContentSizing::Image {
            fit: ImageFit::Cover,
        };
        assert_eq!(round_trip(&image, cover), Some(cover));
        let barcode = node(ElementKind::Barcode(BarcodeProps::default()));
        assert!(ContentSizing::Barcode.patch().is_empty());
        assert_eq!(
            round_trip(&barcode, ContentSizing::Barcode),
            Some(ContentSizing::Barcode)
        );
    }

    #[test]
    fn frames_and_lines_have_no_content_sizing() {
        assert_eq!(
            node(ElementKind::Frame(FrameProps::default())).content_sizing(),
            None
        );
        assert_eq!(
            node(ElementKind::Line(LineProps::default())).content_sizing(),
            None
        );
    }

    #[test]
    fn with_mode_keeps_the_look() {
        let fit = ContentSizing::Text(FontSize::FitBox { max: 40.0 });
        assert_eq!(
            fit.with_mode(ContentMode::Fixed, Some(17.3)),
            ContentSizing::Text(FontSize::Fixed(17.3))
        );
        assert_eq!(
            fit.with_mode(ContentMode::Fixed, None),
            ContentSizing::Text(FontSize::Fixed(40.0))
        );
        assert_eq!(
            ContentSizing::Text(FontSize::Fixed(14.0)).with_mode(ContentMode::FitBox, None),
            ContentSizing::Text(FontSize::FitBox { max: 14.0 })
        );
        let qr = ContentSizing::Qr(ModuleSize::FitBox);
        assert_eq!(
            qr.with_mode(ContentMode::Fixed, Some(3.0)),
            ContentSizing::Qr(ModuleSize::Fixed(3))
        );
        assert_eq!(
            qr.with_mode(ContentMode::Fixed, Some(0.0)),
            ContentSizing::Qr(ModuleSize::Fixed(1))
        );
        assert_eq!(
            qr.with_mode(ContentMode::Fixed, Some(20.0)),
            ContentSizing::Qr(ModuleSize::Fixed(QR_MAX_MODULE_SIZE))
        );
        let image = ContentSizing::Image {
            fit: ImageFit::Contain,
        };
        assert_eq!(image.with_mode(ContentMode::Fixed, Some(2.0)), image);
        assert_eq!(image.modes(), &[ContentMode::FitBox]);
    }

    #[test]
    fn natural_size_follows_the_content_mode() {
        assert!(text(FontSize::Fixed(10.0)).has_natural_size());
        assert!(!text(FontSize::FitBox { max: 10.0 }).has_natural_size());
        assert!(qr(ModuleSize::Fixed(2)).has_natural_size());
        assert!(!qr(ModuleSize::FitBox).has_natural_size());
        assert!(!node(ElementKind::Image(ImageProps::default())).has_natural_size());
        assert!(!node(ElementKind::Barcode(BarcodeProps::default())).has_natural_size());
        assert!(!node(ElementKind::Line(LineProps::default())).has_natural_size());
        assert!(!node(ElementKind::Frame(FrameProps::default())).has_natural_size());
        let mut child = text(FontSize::Fixed(10.0));
        child.id = "child".into();
        let frame = node(ElementKind::Frame(FrameProps::container(
            Arrangement::Free {
                children: vec![FreeChild {
                    position: Point::default(),
                    size: Size::both(FreeRule::hug()),
                    node: child,
                }],
            },
        )));
        assert!(frame.has_natural_size());
    }
}
