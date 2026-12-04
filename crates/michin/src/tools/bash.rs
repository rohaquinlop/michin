//! bash tool: executes shell commands.

use std::process::Stdio;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use async_trait::async_trait;
use michin_agent_core::error::AgentError;
use michin_agent_core::types::{
    AgentTool, ToolExecutionMode, ToolResult, ToolUpdate, ToolUpdateSender, ToolUpdateStatus,
};
use michin_ai::ContentBlock;
use tokio::io::AsyncReadExt;
use tokio::process::Command;
use tokio_util::sync::CancellationToken;

use super::{ToolContext, TruncationLimits, truncate_output};

/// How long to wait for pipe EOF after the shell exits before giving up.
/// A backgrounded child that inherited stdout can hold the pipe open long
/// after the command itself finished — without this bound, `server &`
/// would stall the tool until the server dies.
const READER_DRAIN_GRACE: Duration = Duration::from_secs(2);

/// SIGTERM the whole process group, allow a grace period, then SIGKILL
/// stragglers. Shared by the cancellation and timeout paths.
async fn kill_process_group(pid: u32) {
    let _ = Command::new("sh")
        .arg("-c")
        .arg(format!("kill -15 -{pid} 2>/dev/null || true"))
        .output()
        .await;
    tokio::time::sleep(Duration::from_secs(2)).await;
    let _ = Command::new("sh")
        .arg("-c")
        .arg(format!("kill -9 -{pid} 2>/dev/null || true"))
        .output()
        .await;
}

/// Stream a child pipe into a shared buffer so partial output survives a
/// timeout kill, stamping `last_output_ms` (elapsed since command start)
/// on every chunk for idle detection.
fn spawn_pipe_reader<R>(
    mut pipe: R,
    buf: Arc<Mutex<Vec<u8>>>,
    start: Instant,
    last_output_ms: Arc<AtomicU64>,
) -> tokio::task::JoinHandle<()>
where
    R: tokio::io::AsyncRead + Unpin + Send + 'static,
{
    tokio::spawn(async move {
        let mut chunk = [0u8; 8192];
        loop {
            match pipe.read(&mut chunk).await {
                Ok(0) | Err(_) => break,
                Ok(n) => {
                    last_output_ms.store(start.elapsed().as_millis() as u64, Ordering::Relaxed);
                    if let Ok(mut guard) = buf.lock() {
                        guard.extend_from_slice(&chunk[..n]);
                    }
                }
            }
        }
    })
}

/// Await a pipe reader briefly; abort it if something (e.g. a background
/// child holding the pipe) keeps it from reaching EOF. Returns false if
/// the reader had to be aborted.
async fn drain_reader_bounded(task: Option<tokio::task::JoinHandle<()>>) -> bool {
    let Some(mut task) = task else { return true };
    if tokio::time::timeout(READER_DRAIN_GRACE, &mut task)
        .await
        .is_err()
    {
        task.abort();
        return false;
    }
    true
}

fn buffer_to_string(buf: &Arc<Mutex<Vec<u8>>>) -> String {
    buf.lock()
        .map(|g| String::from_utf8_lossy(&g).to_string())
        .unwrap_or_default()
}

fn combine_output(stdout: String, stderr: String) -> String {
    if stderr.is_empty() {
        stdout
    } else if stdout.is_empty() {
        format!("[stderr]\n{stderr}")
    } else {
        format!("{stdout}\n[stderr]\n{stderr}")
    }
}

/// Why a running command was killed by the harness.
enum KillReason {
    WallClock(u64),
    Idle(u64),
}

pub struct BashTool {
    ctx: ToolContext,
    description: String,
}

impl BashTool {
    /// `indexed_search` says whether the `find` and `grep` tools are registered.
    pub fn new(ctx: ToolContext, indexed_search: bool) -> Self {
        let description = build_description(&ctx, indexed_search);
        Self { ctx, description }
    }
}

/// Render the timeout policy into the tool description so the model knows
/// the real limits for this session (they are user-configurable). Built once
/// at construction — byte-stable per session for prefix caching.
fn build_description(ctx: &ToolContext, indexed_search: bool) -> String {
    let t = &ctx.bash_timeouts;
    let long_wait_text = format!(
        "For a long build, test, or download, make one call with a large timeout_ms \
         (up to {}s); do not poll with repeated short calls. ",
        t.max_ms / 1000
    );
    let timeout_text = match (t.default_ms, t.idle_ms) {
        (Some(d), Some(i)) => format!(
            "Commands are killed after {}s with NO output (presumed hung) or after {}s \
             total. {long_wait_text}An explicit timeout_ms replaces both limits. ",
            i / 1000,
            d / 1000
        ),
        (Some(d), None) => format!(
            "Commands are killed after {}s total. {long_wait_text}",
            d / 1000
        ),
        (None, Some(i)) => format!(
            "Commands are killed after {}s with NO output (presumed hung). \
             {long_wait_text}An explicit timeout_ms replaces that with a wall-clock cap. ",
            i / 1000
        ),
        (None, None) => "No execution timeout is enforced. ".to_string(),
    };
    let file_tools_text = if indexed_search {
        "Never use for file reading, writing, editing, or searching — use the `read`, \
         `write`, `edit`, `find`, and `grep` tools instead."
    } else {
        "Never use for file reading, writing, or editing — use the `read`, `write`, and \
         `edit` tools instead."
    };
    format!(
        "Execute a bash command. Use ONLY for: running tests (cargo test, npm test), \
         building (cargo build, npm run build), git operations (status, diff, log, \
         commit), package manager commands (cargo add, npm install), and other shell \
         commands that have no dedicated tool. The working directory is already set — \
         do NOT prefix commands with `cd`. Returns stdout and stderr. Output is \
         truncated to the last 2000 lines or 50KB (whichever is hit first); earlier \
         (head) output is dropped and NOT saved anywhere. If you need output that was \
         cut, re-run a narrower command (pipe through `grep`/`head`/`tail`) — do not \
         try to read a temp file. {timeout_text}Do not start servers or watchers in \
         the foreground — background them (`cmd &`) or ask the user to run them. \
         {file_tools_text}"
    )
}

#[async_trait]
impl AgentTool for BashTool {
    fn name(&self) -> &str {
        "bash"
    }

    fn description(&self) -> &str {
        &self.description
    }

    fn label(&self) -> &str {
        "bash"
    }

    fn parameters(&self) -> serde_json::Value {
        let t = &self.ctx.bash_timeouts;
        let default_text = match t.default_ms {
            Some(d) => format!("{d}ms"),
            None => "uncapped".to_string(),
        };
        serde_json::json!({
            "type": "object",
            "required": ["command"],
            "properties": {
                "command": {
                    "type": "string",
                    "description": "Bash command to execute"
                },
                "timeout_ms": {
                    "type": "number",
                    "description": format!(
                        "Wall-clock timeout in milliseconds for this command. Default: {} — \
                         set this for long builds or test suites. Clamped to {}ms max. \
                         Setting it replaces the no-output (idle) kill for this command.",
                        default_text, t.max_ms
                    )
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
        signal: Option<CancellationToken>,
        on_update: Option<ToolUpdateSender>,
    ) -> Result<ToolResult, AgentError> {
        let command = args["command"]
            .as_str()
            .ok_or_else(|| AgentError::ToolExecution {
                tool_name: "bash".into(),
                message: "missing required 'command' parameter".into(),
            })?;
        let raw_command = command.to_string();

        // Strip redundant leading `cd <working_dir> &&/;` — the tool already sets cwd.
        let cwd_str = self.ctx.working_dir.to_string_lossy();
        let stripped = raw_command
            .strip_prefix(&format!("cd {} && ", cwd_str))
            .or_else(|| raw_command.strip_prefix(&format!("cd {}; ", cwd_str)))
            .or_else(|| raw_command.strip_prefix(&format!("cd {}\n", cwd_str)))
            .or_else(|| raw_command.strip_prefix(&format!("cd {} &&", cwd_str)))
            .unwrap_or(&raw_command);
        let clean_command = stripped.trim();

        if let Some(ref update_sender) = on_update {
            update_sender(ToolUpdate {
                tool_call_id: tool_call_id.into(),
                tool_name: "bash".into(),
                status: ToolUpdateStatus::Running,
                output: Some(format!("running: {clean_command}")),
            });
        }

        // Effective timeout policy. An explicit timeout_ms from the model
        // replaces both limits: a declared budget covers silent phases
        // (long link steps) that the idle detector would misread as a hang.
        let policy = &self.ctx.bash_timeouts;
        let requested_ms = args["timeout_ms"].as_u64().filter(|&ms| ms > 0);
        let (total_ms, idle_ms) = match requested_ms {
            Some(req) => (
                Some(req.min(policy.max_ms).max(1_000.min(policy.max_ms))),
                None,
            ),
            None => (policy.default_ms, policy.idle_ms),
        };

        let mut child = Command::new("bash")
            .arg("-c")
            .arg(clean_command)
            .current_dir(&self.ctx.working_dir)
            .stdin(Stdio::null())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .process_group(0)
            .spawn()
            .map_err(|e| AgentError::ToolExecution {
                tool_name: "bash".into(),
                message: format!("failed to spawn command: {e}"),
            })?;

        let pid = child.id();
        let start = Instant::now();

        // Incremental capture: partial output must survive a timeout kill,
        // and each chunk stamps the idle clock.
        let last_output_ms = Arc::new(AtomicU64::new(0));
        let stdout_buf = Arc::new(Mutex::new(Vec::new()));
        let stderr_buf = Arc::new(Mutex::new(Vec::new()));
        let stdout_task = child.stdout.take().map(|pipe| {
            spawn_pipe_reader(
                pipe,
                Arc::clone(&stdout_buf),
                start,
                Arc::clone(&last_output_ms),
            )
        });
        let stderr_task = child.stderr.take().map(|pipe| {
            spawn_pipe_reader(
                pipe,
                Arc::clone(&stderr_buf),
                start,
                Arc::clone(&last_output_ms),
            )
        });

        // Spawn an abort watcher that kills the entire process group when the
        // cancel token fires. process_group(0) above sets the child as its
        // own process group leader, so -pid targets the whole tree.
        let abort_handle = if let (Some(token), Some(pid)) = (signal.clone(), pid) {
            Some(tokio::spawn(async move {
                token.cancelled().await;
                kill_process_group(pid).await;
            }))
        } else {
            None
        };

        // Wait for exit, or until the nearest deadline expires. The idle
        // deadline moves forward with every output chunk, so a command that
        // keeps printing is never idle-killed; only true silence trips it.
        // (tokio's Child::wait is cancel-safe, so re-polling it per
        // iteration of the select loop is sound.)
        let outcome: Result<std::io::Result<std::process::ExitStatus>, KillReason> = loop {
            let now = start.elapsed().as_millis() as u64;
            let mut next_deadline: Option<u64> = None;
            if let Some(total) = total_ms {
                if now >= total {
                    break Err(KillReason::WallClock(total));
                }
                next_deadline = Some(total);
            }
            if let Some(idle) = idle_ms {
                let idle_deadline = last_output_ms.load(Ordering::Relaxed) + idle;
                if now >= idle_deadline {
                    break Err(KillReason::Idle(idle));
                }
                next_deadline = Some(next_deadline.map_or(idle_deadline, |d| d.min(idle_deadline)));
            }
            match next_deadline {
                None => break Ok(child.wait().await),
                Some(deadline) => {
                    tokio::select! {
                        status = child.wait() => break Ok(status),
                        _ = tokio::time::sleep(Duration::from_millis(deadline - now)) => {}
                    }
                }
            }
        };

        // Abort watcher is no longer needed (child completed or is being killed).
        if let Some(handle) = abort_handle {
            handle.abort();
        }

        let status = match outcome {
            Err(reason) => {
                // Killed by the harness: terminate the process group, reap,
                // and report whatever output was captured so far.
                if let Some(pid) = pid {
                    kill_process_group(pid).await;
                }
                let _ = child.wait().await;
                let _ = drain_reader_bounded(stdout_task).await;
                let _ = drain_reader_bounded(stderr_task).await;

                let partial =
                    combine_output(buffer_to_string(&stdout_buf), buffer_to_string(&stderr_buf));
                let partial = if partial.is_empty() {
                    "(no output)".to_string()
                } else {
                    partial
                };

                let (explanation, reason_key, reason_ms) = match reason {
                    KillReason::WallClock(ms) => (
                        format!(
                            "Command timed out after {ms}ms of wall-clock time and was \
                             killed. If it legitimately needs longer (large build or \
                             test suite), re-run it with a larger timeout_ms (up to \
                             {}ms). Otherwise run a narrower command.",
                            policy.max_ms
                        ),
                        "wall_clock",
                        ms,
                    ),
                    KillReason::Idle(ms) => (
                        format!(
                            "Command killed after {ms}ms with no output — it appeared \
                             hung (waiting for input, a dead network call, or a \
                             foreground server). If it was a long silent computation, \
                             re-run it with an explicit timeout_ms (up to {}ms), which \
                             disables the no-output check. Never run commands that \
                             wait for user input.",
                            policy.max_ms
                        ),
                        "idle",
                        ms,
                    ),
                };

                let mut result = ToolResult {
                    tool_call_id: tool_call_id.into(),
                    tool_name: "bash".into(),
                    content: vec![ContentBlock::Text {
                        text: format!("{explanation} Output captured so far:\n{partial}"),
                    }],
                    details: Some(serde_json::json!({
                        "exit_code": serde_json::Value::Null,
                        "command": clean_command,
                        "timed_out": true,
                        "kill_reason": reason_key,
                        "timeout_ms": reason_ms,
                    })),
                    is_error: true,
                };
                truncate_output(&mut result, &TruncationLimits::default());
                return Ok(result);
            }
            Ok(status) => status.map_err(|e| AgentError::ToolExecution {
                tool_name: "bash".into(),
                message: format!("failed to wait for command: {e}"),
            })?,
        };

        // Bounded drain: a backgrounded child that inherited the pipes can
        // hold them open indefinitely after the shell exits.
        let stdout_drained = drain_reader_bounded(stdout_task).await;
        let stderr_drained = drain_reader_bounded(stderr_task).await;

        // Check if we were aborted (cancel token fired during execution).
        if let Some(ref token) = signal
            && token.is_cancelled()
        {
            return Err(AgentError::Aborted);
        }

        let exit_code = status.code();
        let mut combined =
            combine_output(buffer_to_string(&stdout_buf), buffer_to_string(&stderr_buf));
        if !stdout_drained || !stderr_drained {
            combined.push_str(
                "\n[note: a background process is still holding the output pipe open; \
                 output after this point is not captured]",
            );
        }

        // Exit code goes in the content text — `details` is TUI-only, and
        // `is_error` alone doesn't tell the model which code the command
        // returned.
        let exit_note = match exit_code {
            Some(code) => format!("[exit code: {code}]"),
            None => "[exit code: unknown — process killed by signal]".to_string(),
        };
        let combined = if combined.is_empty() {
            exit_note
        } else {
            format!("{combined}\n{exit_note}")
        };

        let mut result = ToolResult {
            tool_call_id: tool_call_id.into(),
            tool_name: "bash".into(),
            content: vec![ContentBlock::Text { text: combined }],
            details: Some(serde_json::json!({
                "exit_code": exit_code,
                "command": clean_command
            })),
            is_error: exit_code.is_some_and(|c| c != 0),
        };

        truncate_output(&mut result, &TruncationLimits::default());

        Ok(result)
    }
}
