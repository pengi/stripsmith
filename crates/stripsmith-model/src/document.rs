use crate::command::Command;
use crate::error::ModelError;
use crate::template::Template;

/// Step of the undo or redo stack: the inverse command and the label of the
/// edit it reverts or restores.
#[derive(Debug, Clone, PartialEq)]
pub struct HistoryEntry {
    pub command: Command,
    /// Short description for undo and redo menus, e.g. `AI: add logo`.
    pub label: Option<String>,
}

/// Template under edit with undo/redo history.
///
/// Both stacks hold inverse commands: undoing applies the top of `undo` and
/// pushes its inverse onto `redo`, and vice versa. The label moves with the
/// step between the stacks.
#[derive(Debug, Clone, PartialEq)]
pub struct Document {
    pub template: Template,
    pub undo: Vec<HistoryEntry>,
    pub redo: Vec<HistoryEntry>,
    revision: u64,
    /// Depth of `undo` at the last save; `None` when that state is no longer
    /// reachable through the history.
    saved_depth: Option<usize>,
}

impl Document {
    /// Returns a clean document without history.
    pub fn new(template: Template) -> Self {
        Self {
            template,
            undo: Vec::new(),
            redo: Vec::new(),
            revision: 0,
            saved_depth: Some(0),
        }
    }

    /// Applies a command, records its inverse and clears the redo stack.
    pub fn execute(&mut self, cmd: Command) -> Result<(), ModelError> {
        self.execute_labelled(cmd, None)
    }

    /// Applies a command like [`Document::execute`] and records `label`
    /// with its undo step.
    pub fn execute_labelled(
        &mut self,
        cmd: Command,
        label: Option<String>,
    ) -> Result<(), ModelError> {
        let inverse = cmd.apply(&mut self.template)?;
        if self.saved_depth.is_some_and(|d| d > self.undo.len()) {
            // The saved state lay on the redo stack, which is now discarded.
            self.saved_depth = None;
        }
        self.undo.push(HistoryEntry {
            command: inverse,
            label,
        });
        self.redo.clear();
        self.revision += 1;
        Ok(())
    }

    /// Reverts the last command. Returns `false` when there is nothing to
    /// undo.
    pub fn undo(&mut self) -> Result<bool, ModelError> {
        let Some(entry) = self.undo.pop() else {
            return Ok(false);
        };
        match entry.command.apply(&mut self.template) {
            Ok(inverse) => {
                self.redo.push(HistoryEntry {
                    command: inverse,
                    label: entry.label,
                });
                self.revision += 1;
                Ok(true)
            }
            Err(e) => {
                self.undo.push(entry);
                Err(e)
            }
        }
    }

    /// Re-applies the last undone command. Returns `false` when there is
    /// nothing to redo.
    pub fn redo(&mut self) -> Result<bool, ModelError> {
        let Some(entry) = self.redo.pop() else {
            return Ok(false);
        };
        match entry.command.apply(&mut self.template) {
            Ok(inverse) => {
                self.undo.push(HistoryEntry {
                    command: inverse,
                    label: entry.label,
                });
                self.revision += 1;
                Ok(true)
            }
            Err(e) => {
                self.redo.push(entry);
                Err(e)
            }
        }
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    /// Returns the label of the step [`Document::undo`] reverts next.
    pub fn undo_label(&self) -> Option<&str> {
        self.undo.last().and_then(|e| e.label.as_deref())
    }

    /// Returns the label of the step [`Document::redo`] restores next.
    pub fn redo_label(&self) -> Option<&str> {
        self.redo.last().and_then(|e| e.label.as_deref())
    }

    /// Returns a counter that increases on every change, undo and redo
    /// included; views use it to invalidate caches.
    pub fn revision(&self) -> u64 {
        self.revision
    }

    /// Returns whether the template differs from the last saved state.
    pub fn is_dirty(&self) -> bool {
        self.saved_depth != Some(self.undo.len())
    }

    /// Marks the current state as saved.
    pub fn mark_saved(&mut self) {
        self.saved_depth = Some(self.undo.len());
    }
}
