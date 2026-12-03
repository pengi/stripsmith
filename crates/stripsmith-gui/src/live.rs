//! Live re-render of the label while frames are dragged.
//!
//! A drag renders an edited copy of the template, whose frames follow the
//! pointer, with the document's assets and embedded fonts
//! (`Workspace::render_template`); the document changes only when the drag
//! ends.

use std::time::Instant;

use eframe::egui::{self, ColorImage, TextureHandle, TextureOptions};
use stripsmith_model::{Frame, Template};
use stripsmith_render::PreviewOptions;

use crate::mapping::LabelLayout;
use crate::state::Editor;

/// Render time of the document below which drags re-render live, ms.
pub const LIVE_LIMIT_MS: f32 = 15.0;

/// Draft render of a drag in progress.
#[derive(Default)]
pub struct LiveRender {
    /// Frames of the last draft render.
    frames: Vec<(String, Frame)>,
    /// Preview of the draft with its layout, which differs from the
    /// document's when the drag changes an automatic label length.
    pub texture: Option<(TextureHandle, LabelLayout)>,
    /// Live rendering failed or ran too slow during this drag.
    off: bool,
}

impl LiveRender {
    /// Returns whether a draft preview is ready to paint.
    pub fn is_showing(&self) -> bool {
        self.texture.is_some()
    }

    /// Drops the draft preview at the end of a drag.
    pub fn discard(&mut self) {
        *self = Self::default();
    }
}

/// Returns the template with the drag's frames applied; `None` when an
/// element no longer exists.
fn draft(template: &Template, frames: &[(String, Frame)]) -> Option<Template> {
    let mut t = template.clone();
    for (id, frame) in frames {
        t.elements.iter_mut().find(|e| e.id == *id)?.frame = *frame;
    }
    Some(t)
}

/// Renders the drag's frames into the draft preview when the document
/// renders fast enough. Returns whether a live preview is showing.
pub fn update(ctx: &egui::Context, editor: &mut Editor, frames: &[(String, Frame)]) -> bool {
    let fast = editor
        .preview
        .render_ms
        .is_some_and(|ms| ms < LIVE_LIMIT_MS);
    if editor.live.off || !fast || editor.live.frames == frames {
        return editor.live.is_showing();
    }
    let started = Instant::now();
    let Some(template) = draft(editor.template(), frames) else {
        editor.live.off = true;
        return editor.live.is_showing();
    };
    editor.live.frames = frames.to_vec();
    let data = editor.data.selected_data();
    let layout = editor
        .profile()
        .and_then(|profile| LabelLayout::new(&template, &profile));
    let label = editor.ws().render_template(&editor.doc, &template, &data);
    let (Ok(label), Some(layout)) = (label, layout) else {
        editor.live.off = true;
        return editor.live.is_showing();
    };
    let img = label.preview(&PreviewOptions {
        scale: 1.0,
        show_printable_area: false,
        show_margins: false,
        show_frames: false,
    });
    let size = [img.width() as usize, img.height() as usize];
    let image = ColorImage::from_rgba_unmultiplied(size, img.as_raw());
    match &mut editor.live.texture {
        Some((t, l)) => {
            t.set(image, TextureOptions::NEAREST);
            *l = layout;
        }
        None => {
            let t = ctx.load_texture("label-live", image, TextureOptions::NEAREST);
            editor.live.texture = Some((t, layout));
        }
    }
    // Slow frames (large images, many glyphs) fall back to the texture
    // cut for the rest of the drag.
    if started.elapsed().as_secs_f32() * 1000.0 > LIVE_LIMIT_MS * 2.0 {
        editor.live.off = true;
    }
    true
}

#[cfg(test)]
mod tests {
    use super::*;
    use stripsmith_model::{ElementKind, RectProps};

    #[test]
    fn draft_moves_frames_and_rejects_unknown_ids() {
        let mut t = stripsmith_app::new_template("t", 12.0, 180);
        t.elements.push(stripsmith_model::Element {
            id: "rect-1".into(),
            name: None,
            frame: Frame::new(0.0, 0.0, 5.0, 5.0),
            kind: ElementKind::Rect(RectProps::default()),
        });
        let moved = Frame::new(3.0, 1.0, 5.0, 5.0);
        let d = draft(&t, &[("rect-1".into(), moved)]).unwrap();
        assert_eq!(d.elements[0].frame, moved);
        assert_eq!(t.elements[0].frame, Frame::new(0.0, 0.0, 5.0, 5.0));
        assert!(draft(&t, &[("nope".into(), moved)]).is_none());
    }
}
