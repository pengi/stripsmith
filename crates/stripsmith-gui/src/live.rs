//! Live re-render of the label while frames are dragged.
//!
//! `Workspace` renders only open documents, so a drag renders a hidden
//! draft document: a copy of the template and its assets, whose frames
//! follow the pointer. The draft closes when the drag ends. Documents with
//! embedded fonts stay on the texture-cut preview, since the draft cannot
//! carry their fonts.

use std::time::Instant;

use eframe::egui::{self, ColorImage, TextureHandle, TextureOptions};
use stripsmith_app::{DocId, Workspace};
use stripsmith_model::{Command, Frame};
use stripsmith_render::PreviewOptions;

use crate::mapping::LabelLayout;
use crate::state::Editor;

/// Render time of the document below which drags re-render live, ms.
pub const LIVE_LIMIT_MS: f32 = 15.0;

/// Draft render of a drag in progress.
#[derive(Default)]
pub struct LiveRender {
    draft: Option<DocId>,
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
        self.draft.is_some() && self.texture.is_some()
    }

    /// Closes the draft document and drops the preview.
    pub fn discard(&mut self, workspace: &mut Workspace) {
        if let Some(id) = self.draft.take() {
            // The draft was never saved; closing cannot lose work.
            let _ = workspace.close(&id);
        }
        *self = Self::default();
    }
}

/// Renders the drag's frames into the draft preview when the document
/// renders fast enough. Returns whether a live preview is showing.
pub fn update(ctx: &egui::Context, editor: &mut Editor, frames: &[(String, Frame)]) -> bool {
    let fast = editor
        .preview
        .render_ms
        .is_some_and(|ms| ms < LIVE_LIMIT_MS);
    if editor.live.off || !fast {
        return editor.live.is_showing();
    }
    if editor.live.frames == frames {
        return editor.live.is_showing();
    }
    let started = Instant::now();
    if editor.live.draft.is_none() && !open_draft(editor) {
        editor.live.off = true;
        return false;
    }
    let Some(draft) = editor.live.draft.clone() else {
        return false;
    };
    let commands = frames
        .iter()
        .map(|(id, frame)| Command::SetFrame {
            id: id.clone(),
            frame: *frame,
        })
        .collect();
    if editor.workspace.apply(&draft, commands).is_err() {
        editor.live.off = true;
        return editor.live.is_showing();
    }
    editor.live.frames = frames.to_vec();
    let label = match editor.workspace.render_labels(&draft, &[]) {
        Ok(mut labels) if !labels.is_empty() => labels.remove(0),
        _ => {
            editor.live.off = true;
            return editor.live.is_showing();
        }
    };
    let img = label.preview(&PreviewOptions {
        scale: 1.0,
        show_printable_area: false,
        show_margins: false,
    });
    let layout = match (
        editor.workspace.template(&draft),
        editor.workspace.profile(&draft),
    ) {
        (Ok(t), Ok(p)) => LabelLayout::new(t, &p),
        _ => None,
    };
    let Some(layout) = layout else {
        editor.live.off = true;
        return editor.live.is_showing();
    };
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

fn open_draft(editor: &mut Editor) -> bool {
    let Ok(doc) = editor.workspace.document(&editor.doc) else {
        return false;
    };
    if !doc.resources.fonts.is_empty() {
        return false;
    }
    let template = doc.template().clone();
    let assets = doc.resources.assets.clone();
    let draft = editor
        .workspace
        .new_document(template.tape.width_mm, &template.name);
    let ok = editor
        .workspace
        .apply(
            &draft,
            vec![Command::ReplaceTemplate {
                template: Box::new(template),
            }],
        )
        .is_ok()
        && assets
            .into_iter()
            .all(|(path, bytes)| editor.workspace.add_asset(&draft, &path, bytes).is_ok());
    if !ok {
        let _ = editor.workspace.close(&draft);
        return false;
    }
    editor.live.draft = Some(draft);
    true
}
