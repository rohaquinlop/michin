//! edit tool: performs exact text replacements in a file.

use async_trait::async_trait;
use michin_agent_core::error::AgentError;
use michin_agent_core::types::{AgentTool, ToolExecutionMode, ToolResult, ToolUpdateSender};
use michin_ai::ContentBlock;
use similar::TextDiff;
use tokio_util::sync::CancellationToken;

use super::{ToolContext, format_path_io_error, resolve_path};

const MAX_DIFF_HUNKS: usize = 6;
const MAX_DIFF_CHARS: usize = 6000;

pub fn make_diff_preview(path: &str, original: &str, modified: &str) -> String {
    let full = TextDiff::from_lines(original, modified)
        .unified_diff()
        .header(&format!("a/{path}"), &format!("b/{path}"))
        .context_radius(3)
        .to_string();

    // Keep header + first N hunks for readable, contextual preview.
    let mut kept = String::new();
    let mut hunk_count = 0usize;
    for line in full.lines() {
        if line.starts_with("@@") {
            hunk_count += 1;
            if hunk_count > MAX_DIFF_HUNKS {
                break;
            }
        }
        kept.push_str(line);
        kept.push('\n');
    }

    if hunk_count > MAX_DIFF_HUNKS {
        kept.push_str("... (diff hunks truncated)\n");
    }

    if kept.chars().count() > MAX_DIFF_CHARS {
        let truncated: String = kept.chars().take(MAX_DIFF_CHARS).collect();
        return format!("{truncated}\n... (diff truncated)");
    }

    kept
}

/// 1-indexed line number containing the given byte offset.
fn line_of_offset(text: &str, offset: usize) -> usize {
    text[..offset].bytes().filter(|&b| b == b'\n').count() + 1
}

/// Collapse runs of horizontal whitespace to a single space and trim ends.
fn normalize_ws(line: &str) -> String {
    let mut out = String::with_capacity(line.len());
    let mut in_ws = false;
    for ch in line.chars() {
        if ch == ' ' || ch == '\t' {
            if !in_ws {
                out.push(' ');
                in_ws = true;
            }
        } else {
            in_ws = false;
            out.push(ch);
        }
    }
    out.trim().to_string()
}

const NEAR_MATCH_MAX_FILE_LINES: usize = 100_000;
const NEAR_MATCH_MAX_EXCERPT_CHARS: usize = 2000;

/// Locate a unique whitespace-normalized match for `old_text` in `file`.
/// Returns the 1-indexed start line and the verbatim file excerpt so the
/// model can copy the real bytes. Display-only: the file is never modified
/// from a near-match — exact-match semantics stay unchanged.
fn find_near_match(file: &str, old_text: &str) -> Option<(usize, String)> {
    let old_norm: Vec<String> = old_text.lines().map(normalize_ws).collect();
    if old_norm.is_empty() {
        return None;
    }
    let file_lines: Vec<&str> = file.lines().collect();
    let k = old_norm.len();
    if file_lines.len() < k || file_lines.len() > NEAR_MATCH_MAX_FILE_LINES {
        return None;
    }
    let file_norm: Vec<String> = file_lines.iter().map(|l| normalize_ws(l)).collect();

    let mut found: Option<usize> = None;
    for start in 0..=(file_lines.len() - k) {
        if file_norm[start..start + k] == old_norm[..] {
            if found.is_some() {
                return None; // ambiguous — a hint would be a guess
            }
            found = Some(start);
        }
    }
    found.map(|start| {
        let mut excerpt = file_lines[start..start + k].join("\n");
        if excerpt.chars().count() > NEAR_MATCH_MAX_EXCERPT_CHARS {
            excerpt = excerpt.chars().take(NEAR_MATCH_MAX_EXCERPT_CHARS).collect();
            excerpt.push_str("\n... (excerpt truncated)");
        }
        (start + 1, excerpt)
    })
}

pub struct EditTool {
    ctx: ToolContext,
}

impl EditTool {
    pub fn new(ctx: ToolContext) -> Self {
        Self { ctx }
    }
}

#[async_trait]
impl AgentTool for EditTool {
    fn name(&self) -> &str {
        "edit"
    }

    fn description(&self) -> &str {
        "Edit a single file using exact text replacement. Every edits[].oldText must match \
         a unique, non-overlapping region of the original file, including exact whitespace \
         and indentation. If two changes affect the same block or nearby lines, merge them \
         into one edit instead of emitting overlapping edits. Do not include large unchanged \
         regions just to connect distant changes. If an edit fails (oldText not found, or \
         matches more than once), do not guess — call `read` on the file again to see its \
         current exact content, then retry with oldText copied verbatim from that output, \
         adding a few more surrounding lines if needed to make it unique."
    }

    fn label(&self) -> &str {
        "edit"
    }

    fn parameters(&self) -> serde_json::Value {
        serde_json::json!({
            "type": "object",
            "required": ["path", "edits"],
            "properties": {
                "path": {
                    "type": "string",
                    "description": "Path to the file to edit (relative or absolute)"
                },
                "edits": {
                    "type": "array",
                    "description": "One or more targeted replacements.",
                    "items": {
                        "type": "object",
                        "required": ["oldText", "newText"],
                        "properties": {
                            "oldText": {
                                "type": "string",
                                "description": "Exact text to replace (must be unique in file). Do NOT include the line-number prefix shown by `read` output — copy only the actual file content after the tab."
                            },
                            "newText": {
                                "type": "string",
                                "description": "Replacement text"
                            }
                        }
                    }
                }
            }
        })
    }

    fn execution_mode(&self) -> ToolExecutionMode {
        ToolExecutionMode::Sequential
    }

    async fn execute(
        &self,
        tool_call_id: &str,
        args: serde_json::Value,
        _signal: Option<CancellationToken>,
        _on_update: Option<ToolUpdateSender>,
    ) -> Result<ToolResult, AgentError> {
        let path = args["path"]
            .as_str()
            .ok_or_else(|| AgentError::ToolExecution {
                tool_name: "edit".into(),
                message: "missing required 'path' parameter".into(),
            })?;
        let edits = args["edits"]
            .as_array()
            .ok_or_else(|| AgentError::ToolExecution {
                tool_name: "edit".into(),
                message: "missing required 'edits' array parameter".into(),
            })?;

        let file_path = resolve_path(&self.ctx, path);

        let original =
            tokio::fs::read_to_string(&file_path)
                .await
                .map_err(|e| AgentError::ToolExecution {
                    tool_name: "edit".into(),
                    message: format_path_io_error("read file", &file_path, &e),
                })?;

        let mut modified = original.clone();
        let mut changes = 0u64;

        for (i, edit) in edits.iter().enumerate() {
            let old_text = edit["oldText"]
                .as_str()
                .ok_or_else(|| AgentError::ToolExecution {
                    tool_name: "edit".into(),
                    message: format!("edit[{i}]: missing 'oldText'"),
                })?;
            let new_text = edit["newText"]
                .as_str()
                .ok_or_else(|| AgentError::ToolExecution {
                    tool_name: "edit".into(),
                    message: format!("edit[{i}]: missing 'newText'"),
                })?;

            // Check oldText is unique.
            let occurrences: Vec<_> = modified.match_indices(old_text).collect();
            if occurrences.is_empty() {
                // A whitespace-only mismatch is the most common weak-model
                // failure; show the real file bytes so the retry can succeed.
                let message = match find_near_match(&modified, old_text) {
                    Some((line, excerpt)) => format!(
                        "edit[{i}]: oldText not found in file (exact match required, \
                         including whitespace). A near-match with different whitespace \
                         starts at line {line}. Actual file content there:\n{excerpt}\n\
                         Copy the exact text from this excerpt into oldText and retry."
                    ),
                    None => format!(
                        "edit[{i}]: oldText not found in file: {old_text:?}. \
                         Re-read the file and copy the exact current text into oldText."
                    ),
                };
                return Err(AgentError::ToolExecution {
                    tool_name: "edit".into(),
                    message,
                });
            }
            if occurrences.len() > 1 {
                let lines: Vec<String> = occurrences
                    .iter()
                    .map(|(offset, _)| line_of_offset(&modified, *offset).to_string())
                    .collect();
                return Err(AgentError::ToolExecution {
                    tool_name: "edit".into(),
                    message: format!(
                        "edit[{i}]: oldText matches {n} places in file (lines {lines}) — \
                         must be unique. Include more surrounding lines in oldText to \
                         disambiguate.",
                        n = occurrences.len(),
                        lines = lines.join(", "),
                    ),
                });
            }

            modified = modified.replacen(old_text, new_text, 1);
            changes += 1;
        }

        tokio::fs::write(&file_path, &modified)
            .await
            .map_err(|e| AgentError::ToolExecution {
                tool_name: "edit".into(),
                message: format_path_io_error("write file", &file_path, &e),
            })?;

        let diff_preview = make_diff_preview(path, &original, &modified);

        super::touch_fff_frecency(&self.ctx, &file_path);

        Ok(ToolResult {
            tool_call_id: tool_call_id.into(),
            tool_name: "edit".into(),
            content: vec![ContentBlock::Text {
                // Include the diff so the model can verify what actually
                // changed without a follow-up read. Already capped by
                // MAX_DIFF_HUNKS / MAX_DIFF_CHARS.
                text: format!("Successfully applied {changes} edit(s) to {path}\n\n{diff_preview}"),
            }],
            details: Some(serde_json::json!({
                "changes": changes,
                "path": file_path.to_string_lossy().to_string(),
                "file_size": modified.len(),
                "diff": diff_preview,
            })),
            is_error: false,
        })
    }
}
