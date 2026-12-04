//! Direct execute() tests for the six built-in tools against temp directories.

use std::path::PathBuf;
use std::sync::{Arc, Mutex};

use michin::tools::{
    BashTimeouts, BashTool, EditTool, FffFindTool, FffGrepTool, ReadTool, ToolContext,
    TruncationLimits, WriteTool, truncate_output,
};
use michin_agent_core::types::{AgentTool, ToolResult};
use michin_ai::ContentBlock;
use tempfile::TempDir;

fn ctx_for(dir: &TempDir) -> ToolContext {
    ToolContext::new(dir.path().to_path_buf())
}

fn text_of(result: &ToolResult) -> String {
    result
        .content
        .iter()
        .filter_map(|b| match b {
            ContentBlock::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n")
}

async fn write_file(dir: &TempDir, name: &str, content: &str) -> PathBuf {
    let path = dir.path().join(name);
    tokio::fs::write(&path, content).await.unwrap();
    path
}

// ── read ───────────────────────────────────────────────────────────

#[tokio::test]
async fn read_returns_full_small_file() {
    let dir = TempDir::new().unwrap();
    write_file(&dir, "a.txt", "one\ntwo\nthree").await;

    let tool = ReadTool::new(ctx_for(&dir));
    let result = tool
        .execute("t1", serde_json::json!({"path": "a.txt"}), None, None)
        .await
        .unwrap();

    assert!(!result.is_error);
    assert!(text_of(&result).contains("one"));
    assert!(text_of(&result).contains("three"));
}

#[tokio::test]
async fn read_respects_offset_and_limit() {
    let dir = TempDir::new().unwrap();
    let content = (1..=10)
        .map(|i| format!("line{i}"))
        .collect::<Vec<_>>()
        .join("\n");
    write_file(&dir, "a.txt", &content).await;

    let tool = ReadTool::new(ctx_for(&dir));
    let result = tool
        .execute(
            "t1",
            serde_json::json!({"path": "a.txt", "offset": 3, "limit": 2}),
            None,
            None,
        )
        .await
        .unwrap();

    let text = text_of(&result);
    assert!(text.contains("line3"));
    assert!(text.contains("line4"));
    assert!(!text.contains("line2\n"));
    assert!(!text.contains("line5"));
}

#[tokio::test]
async fn read_offset_beyond_eof_returns_empty() {
    let dir = TempDir::new().unwrap();
    write_file(&dir, "a.txt", "only\nlines").await;

    let tool = ReadTool::new(ctx_for(&dir));
    let result = tool
        .execute(
            "t1",
            serde_json::json!({"path": "a.txt", "offset": 100}),
            None,
            None,
        )
        .await
        .unwrap();

    assert!(!result.is_error);
}

#[tokio::test]
async fn read_missing_file_is_clear_error() {
    let dir = TempDir::new().unwrap();
    let tool = ReadTool::new(ctx_for(&dir));
    let err = tool
        .execute("t1", serde_json::json!({"path": "nope.txt"}), None, None)
        .await
        .unwrap_err();

    let msg = err.to_string();
    assert!(msg.contains("path not found"), "unexpected error: {msg}");
}

async fn read_binary_error(name: &str) -> String {
    let dir = TempDir::new().unwrap();
    tokio::fs::write(
        dir.path().join(name),
        [0x25u8, 0x50, 0xff, 0xfe, 0x00, 0x80],
    )
    .await
    .unwrap();
    let tool = ReadTool::new(ctx_for(&dir));
    tool.execute("t1", serde_json::json!({"path": name}), None, None)
        .await
        .unwrap_err()
        .to_string()
}

#[tokio::test]
async fn read_binary_pdf_suggests_pdftotext_via_bash() {
    let msg = read_binary_error("doc.pdf").await;
    for needle in [
        "binary .pdf",
        "`bash`",
        "pdftotext",
        "if `command -v pdftotext` finds it",
    ] {
        assert!(msg.contains(needle), "missing {needle:?} in: {msg}");
    }
}

#[tokio::test]
async fn read_binary_unknown_ext_suggests_bash_extraction() {
    let msg = read_binary_error("blob.xyz").await;
    for needle in ["binary .xyz", "Use `bash` to extract its text"] {
        assert!(msg.contains(needle), "missing {needle:?} in: {msg}");
    }
    assert!(!msg.contains("pdftotext"), "unexpected pdf hint: {msg}");
}

#[tokio::test]
async fn read_image_returns_image_block() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("pic.png");
    tokio::fs::write(&path, [0x89u8, 0x50, 0x4e, 0x47])
        .await
        .unwrap();

    let tool = ReadTool::new(ctx_for(&dir));
    let result = tool
        .execute("t1", serde_json::json!({"path": "pic.png"}), None, None)
        .await
        .unwrap();

    assert!(matches!(
        result.content.first(),
        Some(ContentBlock::Image { media_type, .. }) if media_type == "image/png"
    ));
}

#[tokio::test]
async fn read_truncates_huge_file_keeping_tail() {
    let dir = TempDir::new().unwrap();
    let content = (1..=3000)
        .map(|i| format!("line{i}"))
        .collect::<Vec<_>>()
        .join("\n");
    write_file(&dir, "big.txt", &content).await;

    let tool = ReadTool::new(ctx_for(&dir));
    let result = tool
        .execute("t1", serde_json::json!({"path": "big.txt"}), None, None)
        .await
        .unwrap();

    let text = text_of(&result);
    assert!(text.contains("output truncated"));
    assert!(text.contains("line3000"), "tail must be kept");
    assert!(!text.contains("line1\n"), "head must be dropped");
}

// ── write ──────────────────────────────────────────────────────────

#[tokio::test]
async fn write_creates_file_and_parent_dirs() {
    let dir = TempDir::new().unwrap();
    let tool = WriteTool::new(ctx_for(&dir));
    let result = tool
        .execute(
            "t1",
            serde_json::json!({"path": "sub/deep/new.txt", "content": "hello"}),
            None,
            None,
        )
        .await
        .unwrap();

    assert!(!result.is_error);
    let written = tokio::fs::read_to_string(dir.path().join("sub/deep/new.txt"))
        .await
        .unwrap();
    assert_eq!(written, "hello");
}

#[tokio::test]
async fn write_overwrites_existing_file() {
    let dir = TempDir::new().unwrap();
    write_file(&dir, "a.txt", "old").await;

    let tool = WriteTool::new(ctx_for(&dir));
    tool.execute(
        "t1",
        serde_json::json!({"path": "a.txt", "content": "new"}),
        None,
        None,
    )
    .await
    .unwrap();

    let written = tokio::fs::read_to_string(dir.path().join("a.txt"))
        .await
        .unwrap();
    assert_eq!(written, "new");
}

#[tokio::test]
async fn write_relative_traversal_is_clamped_to_working_dir() {
    let dir = TempDir::new().unwrap();
    let tool = WriteTool::new(ctx_for(&dir));
    // ../../escape resolves outside working_dir → clamped back to working_dir
    // itself, which fails as a directory write rather than escaping.
    let result = tool
        .execute(
            "t1",
            serde_json::json!({"path": "../../escape.txt", "content": "x"}),
            None,
            None,
        )
        .await;

    let escaped = dir.path().parent().unwrap().parent().unwrap();
    assert!(
        !escaped.join("escape.txt").exists(),
        "write must not escape working dir via relative traversal"
    );
    // Either an error (write to dir path fails) or a clamped write is fine;
    // the invariant is no file outside working_dir.
    let _ = result;
}

// ── edit ───────────────────────────────────────────────────────────

#[tokio::test]
async fn edit_applies_unique_exact_match() {
    let dir = TempDir::new().unwrap();
    write_file(&dir, "a.txt", "fn main() {\n    old();\n}\n").await;

    let tool = EditTool::new(ctx_for(&dir));
    let result = tool
        .execute(
            "t1",
            serde_json::json!({
                "path": "a.txt",
                "edits": [{"oldText": "    old();", "newText": "    new();"}]
            }),
            None,
            None,
        )
        .await
        .unwrap();

    assert!(!result.is_error);
    assert!(text_of(&result).contains("Successfully applied 1 edit(s)"));
    let content = tokio::fs::read_to_string(dir.path().join("a.txt"))
        .await
        .unwrap();
    assert!(content.contains("new();"));
    assert!(!content.contains("old();"));
}

#[tokio::test]
async fn edit_not_found_is_error() {
    let dir = TempDir::new().unwrap();
    write_file(&dir, "a.txt", "actual content").await;

    let tool = EditTool::new(ctx_for(&dir));
    let err = tool
        .execute(
            "t1",
            serde_json::json!({
                "path": "a.txt",
                "edits": [{"oldText": "missing content", "newText": "x"}]
            }),
            None,
            None,
        )
        .await
        .unwrap_err();

    assert!(err.to_string().contains("not found"));
}

#[tokio::test]
async fn edit_ambiguous_match_is_error() {
    let dir = TempDir::new().unwrap();
    write_file(&dir, "a.txt", "dup\nother\ndup\n").await;

    let tool = EditTool::new(ctx_for(&dir));
    let err = tool
        .execute(
            "t1",
            serde_json::json!({
                "path": "a.txt",
                "edits": [{"oldText": "dup", "newText": "x"}]
            }),
            None,
            None,
        )
        .await
        .unwrap_err();

    let msg = err.to_string();
    assert!(msg.contains("must be unique"), "unexpected error: {msg}");
}

#[tokio::test]
async fn edit_applies_multiple_sequential_edits() {
    let dir = TempDir::new().unwrap();
    write_file(&dir, "a.txt", "alpha\nbeta\n").await;

    let tool = EditTool::new(ctx_for(&dir));
    let result = tool
        .execute(
            "t1",
            serde_json::json!({
                "path": "a.txt",
                "edits": [
                    {"oldText": "alpha", "newText": "first"},
                    {"oldText": "beta", "newText": "second"}
                ]
            }),
            None,
            None,
        )
        .await
        .unwrap();

    assert!(text_of(&result).contains("Successfully applied 2 edit(s)"));
    let content = tokio::fs::read_to_string(dir.path().join("a.txt"))
        .await
        .unwrap();
    assert_eq!(content, "first\nsecond\n");
}

#[tokio::test]
async fn edit_success_content_includes_diff() {
    let dir = TempDir::new().unwrap();
    write_file(&dir, "a.txt", "keep\nchange me\nkeep too\n").await;

    let tool = EditTool::new(ctx_for(&dir));
    let result = tool
        .execute(
            "t1",
            serde_json::json!({
                "path": "a.txt",
                "edits": [{"oldText": "change me", "newText": "changed"}]
            }),
            None,
            None,
        )
        .await
        .unwrap();

    let text = text_of(&result);
    assert!(text.contains("@@"), "diff hunk must be in content: {text}");
    assert!(text.contains("-change me"));
    assert!(text.contains("+changed"));
}

#[tokio::test]
async fn edit_ambiguous_match_error_lists_line_numbers() {
    let dir = TempDir::new().unwrap();
    write_file(&dir, "a.txt", "dup\nother\ndup\n").await;

    let tool = EditTool::new(ctx_for(&dir));
    let err = tool
        .execute(
            "t1",
            serde_json::json!({
                "path": "a.txt",
                "edits": [{"oldText": "dup", "newText": "x"}]
            }),
            None,
            None,
        )
        .await
        .unwrap_err();

    let msg = err.to_string();
    assert!(msg.contains("lines 1, 3"), "unexpected error: {msg}");
}

#[tokio::test]
async fn edit_whitespace_mismatch_error_shows_near_match_excerpt() {
    let dir = TempDir::new().unwrap();
    write_file(&dir, "a.txt", "fn main() {\n\tindented_with_tab();\n}\n").await;

    let tool = EditTool::new(ctx_for(&dir));
    // Model reproduces the line with spaces instead of the real tab.
    let err = tool
        .execute(
            "t1",
            serde_json::json!({
                "path": "a.txt",
                "edits": [{"oldText": "    indented_with_tab();", "newText": "    x();"}]
            }),
            None,
            None,
        )
        .await
        .unwrap_err();

    let msg = err.to_string();
    assert!(
        msg.contains("near-match with different whitespace"),
        "unexpected error: {msg}"
    );
    assert!(msg.contains("starts at line 2"), "unexpected error: {msg}");
    assert!(
        msg.contains("\tindented_with_tab();"),
        "must show verbatim file bytes: {msg}"
    );
    // The file must be untouched — near-match is display-only.
    let content = tokio::fs::read_to_string(dir.path().join("a.txt"))
        .await
        .unwrap();
    assert!(content.contains("\tindented_with_tab();"));
}

// ── bash ───────────────────────────────────────────────────────────

#[tokio::test]
async fn bash_captures_stdout_and_succeeds() {
    let dir = TempDir::new().unwrap();
    let tool = BashTool::new(ctx_for(&dir), false);
    let result = tool
        .execute("t1", serde_json::json!({"command": "echo hi"}), None, None)
        .await
        .unwrap();

    assert!(!result.is_error);
    assert!(text_of(&result).contains("hi"));
}

#[tokio::test]
async fn bash_nonzero_exit_is_error() {
    let dir = TempDir::new().unwrap();
    let tool = BashTool::new(ctx_for(&dir), false);
    let result = tool
        .execute("t1", serde_json::json!({"command": "exit 3"}), None, None)
        .await
        .unwrap();

    assert!(result.is_error);
    assert_eq!(
        result.details.as_ref().unwrap()["exit_code"],
        serde_json::json!(3)
    );
}

#[tokio::test]
async fn bash_stderr_only_is_labeled() {
    let dir = TempDir::new().unwrap();
    let tool = BashTool::new(ctx_for(&dir), false);
    let result = tool
        .execute(
            "t1",
            serde_json::json!({"command": "echo oops >&2"}),
            None,
            None,
        )
        .await
        .unwrap();

    let text = text_of(&result);
    assert!(text.contains("[stderr]"));
    assert!(text.contains("oops"));
}

#[tokio::test]
async fn bash_runs_in_working_dir_and_strips_cd_prefix() {
    let dir = TempDir::new().unwrap();
    write_file(&dir, "marker.txt", "x").await;

    let tool = BashTool::new(ctx_for(&dir), false);
    let cwd = dir.path().to_string_lossy();
    let result = tool
        .execute(
            "t1",
            serde_json::json!({"command": format!("cd {cwd} && ls")}),
            None,
            None,
        )
        .await
        .unwrap();

    assert!(!result.is_error);
    assert!(text_of(&result).contains("marker.txt"));
    // The stripped command is what gets recorded in details.
    assert_eq!(
        result.details.as_ref().unwrap()["command"],
        serde_json::json!("ls")
    );
}

#[tokio::test]
async fn bash_content_includes_exit_code() {
    let dir = TempDir::new().unwrap();
    let tool = BashTool::new(ctx_for(&dir), false);

    let ok = tool
        .execute("t1", serde_json::json!({"command": "echo hi"}), None, None)
        .await
        .unwrap();
    assert!(text_of(&ok).contains("[exit code: 0]"));

    let fail = tool
        .execute("t2", serde_json::json!({"command": "exit 3"}), None, None)
        .await
        .unwrap();
    assert!(text_of(&fail).contains("[exit code: 3]"));
}

#[tokio::test]
async fn read_paginated_output_has_line_numbers_and_footer() {
    let dir = TempDir::new().unwrap();
    let content = (1..=10)
        .map(|i| format!("line{i}"))
        .collect::<Vec<_>>()
        .join("\n");
    write_file(&dir, "a.txt", &content).await;

    let tool = ReadTool::new(ctx_for(&dir));
    let result = tool
        .execute(
            "t1",
            serde_json::json!({"path": "a.txt", "offset": 3, "limit": 2}),
            None,
            None,
        )
        .await
        .unwrap();

    let text = text_of(&result);
    assert!(text.contains("     3\tline3"), "line numbers: {text}");
    assert!(
        text.contains(
            "[Showing lines 3-4 of 10 total. Call `read` again with offset=5 to continue.]"
        ),
        "pagination footer: {text}"
    );
}

#[tokio::test]
async fn read_full_file_has_no_pagination_footer() {
    let dir = TempDir::new().unwrap();
    write_file(&dir, "a.txt", "one\ntwo").await;

    let tool = ReadTool::new(ctx_for(&dir));
    let result = tool
        .execute("t1", serde_json::json!({"path": "a.txt"}), None, None)
        .await
        .unwrap();

    let text = text_of(&result);
    assert!(text.contains("     1\tone"));
    assert!(
        !text.contains("Showing lines"),
        "no footer expected: {text}"
    );
}

fn bash_with_timeouts(dir: &TempDir, timeouts: BashTimeouts) -> BashTool {
    let mut ctx = ctx_for(dir);
    ctx.bash_timeouts = timeouts;
    BashTool::new(ctx, false)
}

#[tokio::test]
async fn bash_wall_clock_timeout_kills_command_and_reports_partial_output() {
    let dir = TempDir::new().unwrap();
    let tool = bash_with_timeouts(
        &dir,
        BashTimeouts {
            default_ms: Some(300),
            max_ms: 900_000,
            idle_ms: None,
        },
    );

    let start = std::time::Instant::now();
    let result = tool
        .execute(
            "t1",
            serde_json::json!({"command": "echo started; sleep 30; echo never"}),
            None,
            None,
        )
        .await
        .unwrap();

    assert!(result.is_error);
    let text = text_of(&result);
    assert!(text.contains("timed out after 300ms"), "got: {text}");
    assert!(text.contains("started"), "partial output kept: {text}");
    assert!(!text.contains("never"));
    let details = result.details.as_ref().unwrap();
    assert_eq!(details["timed_out"], serde_json::json!(true));
    assert_eq!(details["kill_reason"], serde_json::json!("wall_clock"));
    // 300ms timeout + 2s kill grace — must not run anywhere near 30s.
    assert!(
        start.elapsed() < std::time::Duration::from_secs(10),
        "command was not killed in time: {:?}",
        start.elapsed()
    );
}

#[tokio::test]
async fn bash_no_timeout_when_disabled() {
    let dir = TempDir::new().unwrap();
    let tool = bash_with_timeouts(
        &dir,
        BashTimeouts {
            default_ms: None,
            max_ms: 900_000,
            idle_ms: None,
        },
    );
    let result = tool
        .execute(
            "t1",
            serde_json::json!({"command": "sleep 0.2; echo done"}),
            None,
            None,
        )
        .await
        .unwrap();

    assert!(!result.is_error);
    assert!(text_of(&result).contains("done"));
}

#[tokio::test]
async fn bash_per_call_timeout_is_clamped_to_max() {
    let dir = TempDir::new().unwrap();
    // Model asks for 60s, but config max is 800ms — the clamp must win.
    let tool = bash_with_timeouts(
        &dir,
        BashTimeouts {
            default_ms: None,
            max_ms: 800,
            idle_ms: None,
        },
    );
    let result = tool
        .execute(
            "t1",
            serde_json::json!({"command": "sleep 30", "timeout_ms": 60_000}),
            None,
            None,
        )
        .await
        .unwrap();

    assert!(result.is_error);
    assert!(
        text_of(&result).contains("timed out after 800ms"),
        "got: {}",
        text_of(&result)
    );
}

#[tokio::test]
async fn bash_per_call_timeout_extends_past_default() {
    let dir = TempDir::new().unwrap();
    // Default would kill at 300ms, but the model declared a bigger budget.
    let tool = bash_with_timeouts(
        &dir,
        BashTimeouts {
            default_ms: Some(300),
            max_ms: 900_000,
            idle_ms: None,
        },
    );
    let result = tool
        .execute(
            "t1",
            serde_json::json!({"command": "sleep 0.6; echo survived", "timeout_ms": 5_000}),
            None,
            None,
        )
        .await
        .unwrap();

    assert!(!result.is_error, "got: {}", text_of(&result));
    assert!(text_of(&result).contains("survived"));
}

#[tokio::test]
async fn bash_idle_timeout_kills_silent_command() {
    let dir = TempDir::new().unwrap();
    let tool = bash_with_timeouts(
        &dir,
        BashTimeouts {
            default_ms: None,
            max_ms: 900_000,
            idle_ms: Some(400),
        },
    );
    let start = std::time::Instant::now();
    let result = tool
        .execute("t1", serde_json::json!({"command": "sleep 30"}), None, None)
        .await
        .unwrap();

    assert!(result.is_error);
    let text = text_of(&result);
    assert!(text.contains("no output"), "got: {text}");
    assert_eq!(
        result.details.as_ref().unwrap()["kill_reason"],
        serde_json::json!("idle")
    );
    assert!(
        start.elapsed() < std::time::Duration::from_secs(10),
        "idle kill too slow: {:?}",
        start.elapsed()
    );
}

#[tokio::test]
async fn bash_idle_timeout_spares_command_that_keeps_printing() {
    let dir = TempDir::new().unwrap();
    // Total runtime (~1s) far exceeds the idle limit (400ms), but output
    // every ~150ms keeps resetting the idle clock.
    let tool = bash_with_timeouts(
        &dir,
        BashTimeouts {
            default_ms: None,
            max_ms: 900_000,
            idle_ms: Some(400),
        },
    );
    let result = tool
        .execute(
            "t1",
            serde_json::json!({"command": "for i in 1 2 3 4 5 6; do echo tick$i; sleep 0.15; done; echo finished"}),
            None,
            None,
        )
        .await
        .unwrap();

    assert!(!result.is_error, "got: {}", text_of(&result));
    assert!(text_of(&result).contains("finished"));
}

#[tokio::test]
async fn bash_explicit_timeout_disables_idle_kill() {
    let dir = TempDir::new().unwrap();
    // Silent for 500ms — would trip the 200ms idle kill, but the explicit
    // timeout_ms replaces both limits.
    let tool = bash_with_timeouts(
        &dir,
        BashTimeouts {
            default_ms: None,
            max_ms: 900_000,
            idle_ms: Some(200),
        },
    );
    let result = tool
        .execute(
            "t1",
            serde_json::json!({"command": "sleep 0.5; echo done", "timeout_ms": 5_000}),
            None,
            None,
        )
        .await
        .unwrap();

    assert!(!result.is_error, "got: {}", text_of(&result));
    assert!(text_of(&result).contains("done"));
}

#[tokio::test]
async fn bash_background_child_does_not_stall_the_tool() {
    let dir = TempDir::new().unwrap();
    // The backgrounded sleep inherits stdout and holds the pipe open long
    // after bash exits. The bounded drain must return promptly anyway.
    let tool = bash_with_timeouts(
        &dir,
        BashTimeouts {
            default_ms: Some(60_000),
            max_ms: 900_000,
            idle_ms: Some(60_000),
        },
    );
    let start = std::time::Instant::now();
    let result = tool
        .execute(
            "t1",
            serde_json::json!({"command": "sleep 20 & echo started"}),
            None,
            None,
        )
        .await
        .unwrap();

    assert!(!result.is_error);
    let text = text_of(&result);
    assert!(text.contains("started"));
    assert!(
        text.contains("background process is still holding the output pipe"),
        "model must be told capture stopped: {text}"
    );
    assert!(
        start.elapsed() < std::time::Duration::from_secs(8),
        "tool stalled on background child's pipe: {:?}",
        start.elapsed()
    );
}

#[tokio::test]
async fn bash_description_states_configured_limits() {
    let dir = TempDir::new().unwrap();
    let tool = bash_with_timeouts(&dir, BashTimeouts::default());
    let desc = tool.description();
    assert!(desc.contains("180s with NO output"), "got: {desc}");
    assert!(desc.contains("300s total"), "got: {desc}");
    assert!(desc.contains("up to 3600s"), "got: {desc}");
    assert!(
        desc.contains("do not poll with repeated short calls"),
        "got: {desc}"
    );

    let none_tool = bash_with_timeouts(
        &dir,
        BashTimeouts {
            default_ms: None,
            max_ms: 3_600_000,
            idle_ms: None,
        },
    );
    assert!(
        none_tool
            .description()
            .contains("No execution timeout is enforced")
    );
}

// ── find / grep (uninitialized index fallbacks) ────────────────────

#[tokio::test]
async fn fff_find_without_index_reports_fallback() {
    let handle = Arc::new(Mutex::new(None));
    let tool = FffFindTool::new(handle);
    let result = tool
        .execute("t1", serde_json::json!({"query": "lib.rs"}), None, None)
        .await
        .unwrap();

    assert!(result.is_error);
    assert!(text_of(&result).contains("not initialized"));
}

#[tokio::test]
async fn fff_grep_without_index_reports_fallback() {
    let handle = Arc::new(Mutex::new(None));
    let tool = FffGrepTool::new(handle);
    let result = tool
        .execute(
            "t1",
            serde_json::json!({"query": "fn main", "path": "."}),
            None,
            None,
        )
        .await
        .unwrap();

    assert!(result.is_error);
    assert!(text_of(&result).contains("not initialized"));
}

// ── truncate_output boundaries ─────────────────────────────────────

fn text_result(text: &str) -> ToolResult {
    ToolResult {
        tool_call_id: "t1".into(),
        tool_name: "test".into(),
        content: vec![ContentBlock::Text { text: text.into() }],
        details: None,
        is_error: false,
    }
}

#[test]
fn truncate_noop_when_exactly_at_limits() {
    let limits = TruncationLimits {
        max_lines: 3,
        max_bytes: 1000,
    };
    let mut result = text_result("a\nb\nc");
    truncate_output(&mut result, &limits);
    let text = text_of(&result);
    assert_eq!(text, "a\nb\nc");
    assert!(!text.contains("truncated"));
}

#[test]
fn truncate_drops_head_lines_when_over_limit() {
    let limits = TruncationLimits {
        max_lines: 2,
        max_bytes: 1000,
    };
    let mut result = text_result("first\nsecond\nthird");
    truncate_output(&mut result, &limits);
    let text = text_of(&result);
    assert!(!text.contains("first"));
    assert!(text.contains("second"));
    assert!(text.contains("third"));
    assert!(text.contains("output truncated"));
}

#[test]
fn truncate_respects_utf8_boundaries_on_byte_trim() {
    let limits = TruncationLimits {
        max_lines: 1000,
        max_bytes: 10,
    };
    // Multibyte chars: trimming must land on a char boundary, not panic.
    let mut result = text_result("éééééééééééééééé");
    truncate_output(&mut result, &limits);
    let text = text_of(&result);
    assert!(text.contains("output truncated"));
}
