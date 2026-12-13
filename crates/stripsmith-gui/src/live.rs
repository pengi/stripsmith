//! Live re-render of the label while bounds are dragged.
//!
//! A drag renders an edited copy of the template, the drag's commands
//! applied, with the document's assets and embedded fonts
//! (`Workspace::render_template`); the document changes only when the drag
//! ends, by the same commands. The draft's resolved layout places the
//! outlines while the drag runs.

use std::time::Instant;

use eframe::egui::{self, ColorImage, TextureHandle, TextureOptions};
use stripsmith_model::{Command, Template};
use stripsmith_render::PreviewOptions;

use crate::mapping::LabelLayout;
use crate::resolved::Resolved;
use crate::state::Editor;

/// Render time of the document below which drags re-render live, ms.
pub const LIVE_LIMIT_MS: f32 = 15.0;

/// Draft render of a drag in progress.
#[derive(Default)]
pub struct LiveRender {
    /// Commands of the last draft render.
    commands: Vec<Command>,
    /// Preview of the draft with its layout, which differs from the
    /// document's when the drag changes an automatic label length.
    pub texture: Option<(TextureHandle, LabelLayout)>,
    /// Length and element bounds of the draft render.
    pub resolved: Option<Resolved>,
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

/// Returns the template with `commands` applied; `None` when one fails,
/// e.g. because an element no longer exists.
fn draft(template: &Template, commands: &[Command]) -> Option<Template> {
    let mut t = template.clone();
    for c in commands {
        c.apply(&mut t).ok()?;
    }
    Some(t)
}

/// Renders the document with the drag's `commands` applied into the draft
/// preview when the document renders fast enough. Returns whether a live
/// preview is showing.
pub fn update(ctx: &egui::Context, editor: &mut Editor, commands: &[Command]) -> bool {
    let fast = editor
        .preview
        .render_ms
        .is_some_and(|ms| ms < LIVE_LIMIT_MS);
    if editor.live.off || !fast || editor.live.commands == commands {
        return editor.live.is_showing();
    }
    let started = Instant::now();
    let Some(template) = draft(editor.template(), commands) else {
        editor.live.off = true;
        return editor.live.is_showing();
    };
    editor.live.commands = commands.to_vec();
    let data = editor.data.selected_data();
    let profile = editor.profile();
    let label = editor.ws().render_template(&editor.doc, &template, &data);
    let layout = label
        .as_ref()
        .ok()
        .zip(profile.as_ref())
        .and_then(|(l, p)| {
            LabelLayout::with_length(&template, p, l.length_mm)
                .map(|layout| (layout, Resolved::from_render(&template, l, p)))
        });
    let (Ok(label), Some((layout, resolved))) = (label, layout) else {
        editor.live.off = true;
        return editor.live.is_showing();
    };
    editor.live.resolved = Some(resolved);
    let img = label.preview(&PreviewOptions {
        scale: 1.0,
        show_printable_area: false,
        show_margins: false,
        show_bounds: false,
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
    use stripsmith_model::{Bounds, ElementKind, FrameProps};

    #[test]
    fn draft_applies_commands_and_rejects_unknown_ids() {
        let mut t = stripsmith_app::new_template("t", 12.0, 180);
        t.elements.push(stripsmith_model::Element::new(
            "rect-1",
            Bounds::new(0.0, 0.0, 5.0, 5.0),
            ElementKind::Frame(FrameProps::rectangle()),
        ));
        let moved = Bounds::new(3.0, 1.0, 5.0, 5.0);
        let set = |id: &str| Command::SetBounds {
            id: id.into(),
            bounds: moved,
        };
        let d = draft(&t, &[set("rect-1")]).unwrap();
        assert_eq!(d.elements[0].bounds, moved);
        assert_eq!(t.elements[0].bounds, Bounds::new(0.0, 0.0, 5.0, 5.0));
        assert!(draft(&t, &[set("nope")]).is_none());
    }
}
