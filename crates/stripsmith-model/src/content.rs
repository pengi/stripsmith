//! Content sizing: how the content of an element relates to its box, per
//! element kind, independent of how the kind stores it.
//!
//! Editors and MCP clients read [`Element::content_sizing`] and write
//! changes with [`ContentSizing::patch`], an `update_element` merge patch,
//! so neither touches kind-specific fields.

use serde_json::{Map, Value, json};

use crate::element::{
    Element, ElementKind, FontSize, ImageFit, QR_MAX_MODULE_DOTS, QrProps, TextProps,
};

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
    Text(TextSizing),
    Qr(QrSizing),
    /// Scales to the box; no fixed size yet.
    Image {
        fit: ImageFit,
    },
    /// Scales to the box; no options.
    Barcode,
}

/// Content sizing of text.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum TextSizing {
    /// Font size in points.
    Fixed { pt: f64 },
    /// Largest font size up to `max_pt` at which the text fits the box.
    FitBox { max_pt: f64 },
}

/// Content sizing of a QR code.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum QrSizing {
    /// Printer dots per module, 1 to [`QR_MAX_MODULE_DOTS`].
    Fixed { module_dots: u8 },
    /// Largest whole number of dots per module at which the code fits the
    /// box.
    FitBox,
}

impl ContentSizing {
    /// Returns the current mode.
    pub fn mode(&self) -> ContentMode {
        match self {
            ContentSizing::Text(TextSizing::Fixed { .. })
            | ContentSizing::Qr(QrSizing::Fixed { .. }) => ContentMode::Fixed,
            ContentSizing::Text(TextSizing::FitBox { .. })
            | ContentSizing::Qr(QrSizing::FitBox)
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
    /// kind's unit (text: pt, QR: dots per module), from render facts.
    /// Without it, text takes its maximum and QR one dot, the size of a
    /// code that does not fit the box. To Fit box, text keeps its point
    /// size as the maximum. A mode the kind does not offer, or the current
    /// mode, returns the sizing unchanged.
    pub fn with_mode(self, mode: ContentMode, fitted: Option<f64>) -> Self {
        let fitted = fitted.filter(|v| v.is_finite() && *v > 0.0);
        match (self, mode) {
            (ContentSizing::Text(TextSizing::FitBox { max_pt }), ContentMode::Fixed) => {
                ContentSizing::Text(TextSizing::Fixed {
                    pt: fitted.unwrap_or(max_pt),
                })
            }
            (ContentSizing::Text(TextSizing::Fixed { pt }), ContentMode::FitBox) => {
                ContentSizing::Text(TextSizing::FitBox { max_pt: pt })
            }
            (ContentSizing::Qr(QrSizing::FitBox), ContentMode::Fixed) => {
                let dots = fitted.map_or(1.0, f64::round);
                ContentSizing::Qr(QrSizing::Fixed {
                    module_dots: dots.clamp(1.0, f64::from(QR_MAX_MODULE_DOTS)) as u8,
                })
            }
            (ContentSizing::Qr(QrSizing::Fixed { .. }), ContentMode::FitBox) => {
                ContentSizing::Qr(QrSizing::FitBox)
            }
            (s, _) => s,
        }
    }

    /// Returns the `update_element` properties (a JSON merge patch) that
    /// give an element of the same kind this sizing. Empty for barcodes.
    pub fn patch(&self) -> Map<String, Value> {
        let value = match *self {
            ContentSizing::Text(TextSizing::Fixed { pt }) => {
                ("size", json!(FontSize::Points { pt }))
            }
            ContentSizing::Text(TextSizing::FitBox { max_pt }) => {
                ("size", json!(FontSize::FitFrame { max_pt }))
            }
            ContentSizing::Qr(QrSizing::Fixed { module_dots }) => {
                ("module_dots", json!(module_dots))
            }
            // Null removes the key; absent means fit the box.
            ContentSizing::Qr(QrSizing::FitBox) => ("module_dots", Value::Null),
            ContentSizing::Image { fit } => ("fit", json!(fit)),
            ContentSizing::Barcode => return Map::new(),
        };
        Map::from_iter([(value.0.to_owned(), value.1)])
    }
}

impl TextProps {
    /// Returns the content sizing of the text.
    pub fn content_sizing(&self) -> TextSizing {
        match self.size {
            FontSize::Points { pt } => TextSizing::Fixed { pt },
            FontSize::FitFrame { max_pt } => TextSizing::FitBox { max_pt },
        }
    }
}

impl QrProps {
    /// Returns the content sizing of the QR code.
    pub fn content_sizing(&self) -> QrSizing {
        match self.module_dots {
            Some(module_dots) => QrSizing::Fixed { module_dots },
            None => QrSizing::FitBox,
        }
    }
}

impl ElementKind {
    /// Returns the content sizing of the kind, `None` for frames and lines.
    pub fn content_sizing(&self) -> Option<ContentSizing> {
        Some(match self {
            ElementKind::Text(t) => ContentSizing::Text(t.content_sizing()),
            ElementKind::Qr(q) => ContentSizing::Qr(q.content_sizing()),
            ElementKind::Image(i) => ContentSizing::Image { fit: i.fit },
            ElementKind::Barcode(_) => ContentSizing::Barcode,
            ElementKind::Frame(_) | ElementKind::Line(_) => return None,
        })
    }
}

impl Element {
    /// Returns the content sizing of the element, `None` for frames and
    /// lines.
    pub fn content_sizing(&self) -> Option<ContentSizing> {
        self.kind.content_sizing()
    }

    /// Returns whether [`SizeMode::Hug`](crate::SizeMode::Hug) can measure
    /// the element: fixed content (text in points, QR with `module_dots`)
    /// or a frame with children. An empty frame has no content size.
    pub fn has_natural_size(&self) -> bool {
        match self.content_sizing() {
            Some(c) => c.has_natural_size(),
            None => self.is_frame() && !self.children.is_empty(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::element::{
        BarcodeProps, Bounds, FrameProps, ImageProps, LineProps, Sizing, TextProps,
    };
    use crate::{Command, Template};

    fn element(kind: ElementKind) -> Element {
        Element::new("e", Bounds::new(0.0, 0.0, 10.0, 5.0), kind)
    }

    /// Applies `c.patch()` to `e` through `update_element`; returns the
    /// element's content sizing afterwards.
    fn round_trip(e: &Element, c: ContentSizing) -> Option<ContentSizing> {
        let mut t = Template::new("t", crate::TapeSpec::default());
        t.elements.push(e.clone());
        Command::UpdateElement {
            id: e.id.clone(),
            properties: c.patch(),
        }
        .apply(&mut t)
        .unwrap();
        t.element(&e.id).unwrap().content_sizing()
    }

    fn text(size: FontSize) -> Element {
        element(ElementKind::Text(TextProps {
            size,
            ..TextProps::default()
        }))
    }

    fn qr(module_dots: Option<u8>) -> Element {
        element(ElementKind::Qr(QrProps {
            module_dots,
            ..QrProps::default()
        }))
    }

    #[test]
    fn text_round_trips_both_modes() {
        let e = text(FontSize::FitFrame { max_pt: 40.0 });
        assert_eq!(
            e.content_sizing(),
            Some(ContentSizing::Text(TextSizing::FitBox { max_pt: 40.0 }))
        );
        for c in [
            ContentSizing::Text(TextSizing::Fixed { pt: 12.5 }),
            ContentSizing::Text(TextSizing::FitBox { max_pt: 30.0 }),
        ] {
            assert_eq!(round_trip(&e, c), Some(c));
            assert_eq!(round_trip(&text(FontSize::Points { pt: 9.0 }), c), Some(c));
        }
    }

    #[test]
    fn qr_round_trips_both_modes() {
        for c in [
            ContentSizing::Qr(QrSizing::Fixed { module_dots: 3 }),
            ContentSizing::Qr(QrSizing::FitBox),
        ] {
            assert_eq!(round_trip(&qr(None), c), Some(c));
            assert_eq!(round_trip(&qr(Some(2)), c), Some(c));
        }
    }

    #[test]
    fn image_and_barcode_round_trip() {
        let image = element(ElementKind::Image(ImageProps::default()));
        let cover = ContentSizing::Image {
            fit: ImageFit::Cover,
        };
        assert_eq!(round_trip(&image, cover), Some(cover));
        let barcode = element(ElementKind::Barcode(BarcodeProps::default()));
        assert!(ContentSizing::Barcode.patch().is_empty());
        assert_eq!(
            round_trip(&barcode, ContentSizing::Barcode),
            Some(ContentSizing::Barcode)
        );
    }

    #[test]
    fn frames_and_lines_have_no_content_sizing() {
        assert_eq!(
            element(ElementKind::Frame(FrameProps::default())).content_sizing(),
            None
        );
        assert_eq!(
            element(ElementKind::Line(LineProps::default())).content_sizing(),
            None
        );
    }

    #[test]
    fn with_mode_keeps_the_look() {
        let fit = ContentSizing::Text(TextSizing::FitBox { max_pt: 40.0 });
        assert_eq!(
            fit.with_mode(ContentMode::Fixed, Some(17.3)),
            ContentSizing::Text(TextSizing::Fixed { pt: 17.3 })
        );
        assert_eq!(
            fit.with_mode(ContentMode::Fixed, None),
            ContentSizing::Text(TextSizing::Fixed { pt: 40.0 })
        );
        assert_eq!(
            ContentSizing::Text(TextSizing::Fixed { pt: 14.0 })
                .with_mode(ContentMode::FitBox, None),
            ContentSizing::Text(TextSizing::FitBox { max_pt: 14.0 })
        );
        let qr = ContentSizing::Qr(QrSizing::FitBox);
        assert_eq!(
            qr.with_mode(ContentMode::Fixed, Some(3.0)),
            ContentSizing::Qr(QrSizing::Fixed { module_dots: 3 })
        );
        assert_eq!(
            qr.with_mode(ContentMode::Fixed, Some(0.0)),
            ContentSizing::Qr(QrSizing::Fixed { module_dots: 1 })
        );
        assert_eq!(
            qr.with_mode(ContentMode::Fixed, Some(20.0)),
            ContentSizing::Qr(QrSizing::Fixed {
                module_dots: QR_MAX_MODULE_DOTS
            })
        );
        let image = ContentSizing::Image {
            fit: ImageFit::Contain,
        };
        assert_eq!(image.with_mode(ContentMode::Fixed, Some(2.0)), image);
        assert_eq!(image.modes(), &[ContentMode::FitBox]);
    }

    #[test]
    fn natural_size_follows_the_content_mode() {
        assert!(text(FontSize::Points { pt: 10.0 }).has_natural_size());
        assert!(!text(FontSize::FitFrame { max_pt: 10.0 }).has_natural_size());
        assert!(qr(Some(2)).has_natural_size());
        assert!(!qr(None).has_natural_size());
        assert!(!element(ElementKind::Image(ImageProps::default())).has_natural_size());
        assert!(!element(ElementKind::Barcode(BarcodeProps::default())).has_natural_size());
        assert!(!element(ElementKind::Line(LineProps::default())).has_natural_size());
        let mut frame = element(ElementKind::Frame(FrameProps::default()));
        assert!(!frame.has_natural_size());
        let mut child = text(FontSize::Points { pt: 10.0 });
        child.id = "child".into();
        child.sizing = Sizing::hug();
        frame.children.push(child);
        assert!(frame.has_natural_size());
    }
}
