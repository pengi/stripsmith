//! Result mapping and path confinement shared by the tools.

use std::fmt;
use std::path::{Path, PathBuf};

use rmcp::model::{CallToolResult, ContentBlock};
use serde::Serialize;
use stripsmith_app::{AppError, Failure};

/// Failure of a tool call; renders as `[code]: Headline`.
#[derive(Debug)]
pub enum ToolError {
    /// Library failure with the warnings and issues gathered before it;
    /// most operations gather none.
    App(Failure),
    /// Request-level problem outside the library: path confinement,
    /// unsupported combinations.
    Mcp(String),
}

impl fmt::Display for ToolError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::App(failure) => failure.error.fmt(f),
            Self::Mcp(m) => write!(f, "[mcp error]: {m}"),
        }
    }
}

impl From<AppError> for ToolError {
    fn from(e: AppError) -> Self {
        Self::App(Failure::from(e))
    }
}

impl From<Failure> for ToolError {
    fn from(f: Failure) -> Self {
        Self::App(f)
    }
}

pub type Res<T> = Result<T, ToolError>;

/// Returns the `is_error` result carrying `error`'s text. The notes
/// gathered before a library failure follow on their own lines, in the
/// order they arose and formatted as the CLI prints them; the error stays
/// the first line, which clients show as the headline. An unsupported
/// printer model adds the link that requests support for it.
pub fn error_result(error: &ToolError) -> CallToolResult {
    let mut text = error.to_string();
    if let ToolError::App(failure) = error {
        for note in &failure.notes {
            text.push_str(&format!("\n{note}"));
        }
        if let Some(url) = failure.error.issue_url() {
            text.push_str(&format!(
                "\nRequest support for this model (show the user this link): {url}"
            ));
        }
    }
    CallToolResult::error(vec![ContentBlock::text(text)])
}

/// Returns a result with `value` as pretty-printed JSON text.
pub fn json_content<T: Serialize>(value: &T) -> Res<ContentBlock> {
    serde_json::to_string_pretty(value)
        .map(ContentBlock::text)
        .map_err(|e| ToolError::Mcp(format!("Cannot serialize result: {e}")))
}

/// Maps a tool outcome to a JSON text result or an `is_error` result.
pub fn reply<T: Serialize>(outcome: Res<T>) -> CallToolResult {
    match outcome.and_then(|v| json_content(&v)) {
        Ok(content) => CallToolResult::success(vec![content]),
        Err(e) => error_result(&e),
    }
}

/// Maps a tool outcome to a result carrying `value` both as
/// `structuredContent` and, for clients without structured output, as JSON
/// text.
pub fn reply_structured<T: Serialize>(outcome: Res<T>) -> CallToolResult {
    let built = outcome.and_then(|value| {
        let value = serde_json::to_value(&value)
            .map_err(|e| ToolError::Mcp(format!("Cannot serialize result: {e}")))?;
        let mut result = CallToolResult::success(vec![json_content(&value)?]);
        result.structured_content = Some(value);
        Ok(result)
    });
    built.unwrap_or_else(|e| error_result(&e))
}

/// Maps a tool outcome that already holds content blocks.
pub fn reply_blocks(outcome: Res<Vec<ContentBlock>>) -> CallToolResult {
    match outcome {
        Ok(blocks) => CallToolResult::success(blocks),
        Err(e) => error_result(&e),
    }
}

/// Resolves a client-supplied path. Without `root` the path is used as
/// given. With `root`, relative paths start at the root and the result must
/// stay inside it after symlinks and `..` are resolved; the final component
/// may not exist yet (saving).
pub fn confine(root: Option<&Path>, path: &str) -> Res<PathBuf> {
    let Some(root) = root else {
        return Ok(PathBuf::from(path));
    };
    let outside = || ToolError::Mcp(format!("Invalid path `{path}`: outside root"));
    let joined = root.join(path);
    // A non-existent tail cannot be canonicalised; `file_name()` is `None`
    // for a trailing `..`, which rejects `..` inside the tail.
    let mut existing = joined.clone();
    let mut tail: Vec<std::ffi::OsString> = Vec::new();
    while !existing.exists() {
        let Some(name) = existing.file_name().map(ToOwned::to_owned) else {
            return Err(outside());
        };
        tail.push(name);
        if !existing.pop() {
            return Err(outside());
        }
    }
    let mut resolved = existing
        .canonicalize()
        .map_err(|e| AppError::io(&existing, e))?;
    resolved.extend(tail.iter().rev());
    let root = root.canonicalize().map_err(|e| AppError::io(root, e))?;
    if resolved.starts_with(&root) {
        Ok(resolved)
    } else {
        Err(outside())
    }
}
