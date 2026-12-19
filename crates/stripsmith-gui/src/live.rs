//! Live re-render of the label while bounds are dragged or text is edited
//! on the canvas.
//!
//! An edit in progress renders an edited copy of the template, the edit's
//! commands applied, with the document's assets and embedded fonts, on the
//! preview worker ([`crate::preview_worker::Job::Draft`]); the document
//! changes only when the edit ends, by the same commands. The draft's
//! resolved layout places the outlines while the edit runs. Once the edit
//! applies, the last draft stays on the canvas until the document's
//! preview reaches the new revision, so the canvas never shows the state
//! before the edit in between.

use eframe::egui;
use stripsmith_model::{Command, Template};

use crate::mapping::LabelLayout;
use crate::preview::PreviewImage;
use crate::preview_worker::{Job, Reply, SceneKey, Slot};
use crate::resolved::Resolved;
use crate::state::Editor;

/// Rendered draft of an edit.
#[derive(Debug, Clone)]
pub struct Draft {
    pub image: PreviewImage,
    /// Layout of the draft's preview, which differs from the document's
    /// when the edit changes an automatic label length.
    pub layout: LabelLayout,
    /// Length and element bounds of the draft.
    pub resolved: Resolved,
}

/// State of the live render.
#[derive(Debug, Default)]
enum State {
    #[default]
    Idle,
    /// An edit shows drafts, the last one requested of `commands`;
    /// replies of drafts before `first` belong to an earlier edit.
    Drafting {
        first: u64,
        commands: Vec<Command>,
        shown: Option<Draft>,
    },
    /// The edit applied as `revision`; its draft shows until the canvas
    /// preview reaches that revision.
    Settling { revision: u64, shown: Draft },
}

/// Draft render of an edit in progress.
#[derive(Debug, Default)]
pub struct LiveRender {
    state: State,
    /// Number of the next draft.
    next: u64,
}

impl LiveRender {
    /// Returns whether a draft preview is ready to paint.
    pub fn is_showing(&self) -> bool {
        self.shown(true).is_some()
    }

    /// Returns the draft to paint: during an edit when `editing` holds
    /// (the canvas shows drafts), and while settling.
    pub fn shown(&self, editing: bool) -> Option<&Draft> {
        match &self.state {
            State::Drafting { shown, .. } if editing => shown.as_ref(),
            State::Settling { shown, .. } => Some(shown),
            State::Idle | State::Drafting { .. } => None,
        }
    }

    /// Returns the draft of an edit that applied, while it settles.
    pub fn settling(&self) -> Option<&Draft> {
        match &self.state {
            State::Settling { shown, .. } => Some(shown),
            State::Idle | State::Drafting { .. } => None,
        }
    }

    /// Drops the draft preview: the edit ended without a change.
    pub fn discard(&mut self) {
        self.state = State::Idle;
    }

    /// Ends the edit, which moved the document from revision `before` to
    /// `after`: the last draft shows until the preview reaches `after`.
    pub fn settle(&mut self, before: u64, after: u64) {
        self.state = match std::mem::take(&mut self.state) {
            State::Drafting {
                shown: Some(shown), ..
            } if after != before => State::Settling {
                revision: after,
                shown,
            },
            _ => State::Idle,
        };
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

/// Takes the worker's newest draft reply and ends settling once the
/// canvas preview shows the applied revision, or the document moved on.
pub fn poll(editor: &mut Editor) {
    if let Some(Reply::Scene {
        scene,
        image: Some(Ok(image)),
    }) = editor.previews.take(Slot::Live)
        && let (SceneKey::Draft { doc, draft }, Ok(built)) = (&scene.key, &scene.built)
        && *doc == editor.doc
    {
        let profile = editor.profile();
        let layout = LabelLayout::of(
            editor.template(),
            profile.as_ref(),
            built.resolved.length_mm,
        );
        if let State::Drafting { first, shown, .. } = &mut editor.live.state
            && draft >= first
            && let Some(layout) = layout
        {
            *shown = Some(Draft {
                image,
                layout,
                resolved: built.resolved.clone(),
            });
        }
    }
    if let State::Settling { revision, .. } = editor.live.state
        && (editor.info().revision != revision || editor.preview.shows_revision(revision))
    {
        editor.live.state = State::Idle;
    }
}

/// Requests a draft of the document with the edit's `commands` applied
/// when they changed since the last request. Returns whether a draft
/// preview is showing.
pub fn update(ctx: &egui::Context, editor: &mut Editor, commands: &[Command]) -> bool {
    poll(editor);
    let same = matches!(&editor.live.state, State::Drafting { commands: c, .. } if c == commands);
    if same {
        return editor.live.is_showing();
    }
    let Some(region) = crate::canvas::view_region(ctx, editor) else {
        return editor.live.is_showing();
    };
    let Some(template) = draft(editor.template(), commands) else {
        return editor.live.is_showing();
    };
    let number = editor.live.next;
    editor.live.next += 1;
    editor.live.state = match std::mem::take(&mut editor.live.state) {
        State::Drafting { first, shown, .. } => State::Drafting {
            first,
            commands: commands.to_vec(),
            shown,
        },
        State::Idle | State::Settling { .. } => State::Drafting {
            first: number,
            commands: commands.to_vec(),
            shown: None,
        },
    };
    editor.previews.submit(
        Slot::Live,
        Job::Draft {
            doc: editor.doc.clone(),
            draft: number,
            template: Box::new(template),
            data: editor.data.selected_data(),
            region,
        },
    );
    poll(editor);
    editor.live.is_showing()
}

#[cfg(test)]
mod tests {
    use super::*;
    use stripsmith_model::Point;

    #[test]
    fn draft_applies_commands_and_rejects_unknown_ids() {
        let mut t = crate::test_tree::template(12.0);
        t.elements
            .push(crate::test_tree::rect("rect-1", [0.0, 0.0, 5.0, 5.0]));
        let moved = Point::new(3.0, 1.0);
        let set = |id: &str| Command::SetPosition {
            id: id.into(),
            position: moved,
        };
        let d = draft(&t, &[set("rect-1")]).unwrap();
        assert_eq!(d.elements[0].position, moved);
        assert_eq!(t.elements[0].position, Point::default());
        assert!(draft(&t, &[set("nope")]).is_none());
    }
}
