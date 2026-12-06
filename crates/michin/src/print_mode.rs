//! Print mode: non-interactive agent loop that streams events to stdout.

use std::path::Path;
use std::sync::Arc;

use michin_agent_core::agent::Agent;
use michin_agent_core::events::AgentEvent;
use michin_agent_core::types::{AgentLoopConfig, TurnEndReason};
use michin_ai::ModelCatalog;
use michin_ai_net::default_registry;
use michin_models::BuiltInCatalog;
use tokio::sync::broadcast;

use crate::config::MichiNConfig;
use crate::session::{Session, SessionManager};
use crate::system_prompt::{
    SystemPromptConfig, build_active_overlays, build_resource_context, build_system_prompt,
};
use crate::tools::ToolContext;
use crate::tools::builtin_tools;

/// Run a prompt session in print mode.
pub async fn run_prompt_print_mode(
    config: &MichiNConfig,
    working_dir: &Path,
    model_id: &str,
    prompt: &str,
    session_id: &str,
) -> anyhow::Result<()> {
    let session_mgr = SessionManager::new(working_dir);
    let mut session = session_mgr.open_by_id(session_id).await?;

    let (agent, loop_config) = build_agent(config, working_dir, model_id).await?;
    let agent = Arc::new(agent);
    run_and_stream(&agent, working_dir, Some(prompt)).await?;
    save_and_check(&agent, &session_mgr, &mut session, 0, &loop_config).await
}

async fn build_agent(
    config: &MichiNConfig,
    working_dir: &Path,
    model_id: &str,
) -> anyhow::Result<(Agent, AgentLoopConfig)> {
    let catalog = BuiltInCatalog::new();
    let available_models: Vec<michin_ai::Model> = catalog.list().into_iter().cloned().collect();
    let (model, api_key) = resolve_auth(config, &catalog, model_id).await?;

    let registry = default_registry();
    registry.set_api_key(model.provider, &api_key);

    let mut tool_ctx = ToolContext::new(working_dir.to_path_buf());
    tool_ctx.bash_timeouts = crate::config::bash_timeouts(config);
    let mut agent = Agent::new(model.clone(), Arc::new(registry), available_models);
    let agent_config = crate::config::to_unattended_agent_config(config);
    agent.set_config(agent_config.clone());
    for tool in builtin_tools(tool_ctx, None) {
        agent.add_tool(tool).await;
    }
    for tool in crate::scripts::load_custom_tools(working_dir).await {
        agent.add_tool(tool).await;
    }

    let tools = agent.state().await.tools.clone();
    let system_blocks = build_system_prompt(
        working_dir,
        &SystemPromptConfig {
            model_id,
            thinking_level: Some("medium"),
            max_context_window: Some(250_000),
            tools: &tools,
        },
    )
    .await;
    agent.set_system_prompt(system_blocks).await;
    let resource_blocks = build_resource_context(working_dir).await;
    if !resource_blocks.is_empty() {
        agent.set_resource_context(resource_blocks).await;
    }
    agent
        .set_volatile_overlays(build_active_overlays(false))
        .await;

    Ok((agent, agent_config))
}

async fn run_and_stream(
    agent: &Arc<Agent>,
    working_dir: &Path,
    input: Option<&str>,
) -> anyhow::Result<()> {
    let mut events = agent.subscribe();

    let agent_for_spawn = agent.clone();
    let agent_handle = if let Some(text) = input {
        let text = text.to_string();
        let mention_working_dir = working_dir.to_path_buf();
        tokio::spawn(async move {
            agent_for_spawn
                .prompt(crate::mentions::expand_file_mentions(&mention_working_dir, &text).await)
                .await
        })
    } else {
        tokio::spawn(async move { agent_for_spawn.continue_().await })
    };

    let mut aborted = false;
    loop {
        match events.recv().await {
            Ok(event) => match event {
                AgentEvent::TextDelta { text } => {
                    print!("{text}");
                }
                AgentEvent::ThinkingDelta { thinking } => {
                    eprintln!("[thinking] {thinking}");
                }
                AgentEvent::ToolCallStart { name, .. } => {
                    eprintln!("[tool:{name}] calling...");
                }
                AgentEvent::ToolExecutionStart { tool_name, .. } => {
                    eprintln!("[tool:{tool_name}] running...");
                }
                AgentEvent::ToolExecutionEnd { result } => {
                    let status = if result.is_error { "error" } else { "done" };
                    eprintln!("[tool:{}] {status}", result.tool_name);
                    let summary = format_tool_log_summary(&result);
                    if !summary.is_empty() {
                        eprintln!("{summary}");
                    }
                }
                AgentEvent::Error { message } => {
                    eprintln!("[error] {message}");
                }
                AgentEvent::AgentEnd { aborted: a } => {
                    aborted = a;
                    break;
                }
                _ => {}
            },
            Err(broadcast::error::RecvError::Lagged(n)) => {
                eprintln!("[warning] event lag: {n} messages skipped");
            }
            Err(broadcast::error::RecvError::Closed) => {
                break;
            }
        }
    }

    let result = agent_handle.await?;
    if aborted {
        eprintln!("\n[aborted]");
    }
    result.map_err(|e| anyhow::anyhow!("agent error: {e}"))
}

async fn save_and_check(
    agent: &Agent,
    session_mgr: &SessionManager,
    session: &mut Session,
    saved_count: usize,
    loop_config: &AgentLoopConfig,
) -> anyhow::Result<()> {
    let state = agent.state().await;
    for msg in &state.messages[saved_count..] {
        session_mgr.append_entry(session, msg).await?;
    }

    ensure_turn_completed(state.last_turn_end_reason, loop_config)
}

fn provider_to_string(provider: michin_ai::Provider) -> String {
    match provider {
        michin_ai::Provider::OpenAI => "openai".into(),
        michin_ai::Provider::OpenAiCodex => "openai-codex".into(),
        michin_ai::Provider::DeepSeek => "deepseek".into(),
        michin_ai::Provider::OpenCode | michin_ai::Provider::OpenCodeGo => "opencode".into(),
        michin_ai::Provider::XiaomiMiMo => "xiaomi".into(),
    }
}

/// Resolve auth for a model with provider fallback.
/// If the model's provider has no token, try other providers.
async fn resolve_auth(
    config: &MichiNConfig,
    catalog: &BuiltInCatalog,
    model_id: &str,
) -> anyhow::Result<(michin_ai::Model, String)> {
    let model = find_model_by_id(catalog, model_id)
        .ok_or_else(|| anyhow::anyhow!("model not found: {model_id}"))?
        .clone();

    let provider_str = provider_to_string(model.provider);
    let mut auth_config = config.auth.clone();
    let api_key = auth_config.get_api_key(&provider_str).await;

    // If no auth for this provider, try others.
    if let Some(ref key) = api_key {
        return Ok((model, key.clone()));
    }

    let alt_providers = [
        ("openai-codex", michin_ai::Provider::OpenAiCodex),
        ("openai", michin_ai::Provider::OpenAI),
        ("deepseek", michin_ai::Provider::DeepSeek),
        ("opencode", michin_ai::Provider::OpenCode),
        ("xiaomi", michin_ai::Provider::XiaomiMiMo),
    ];
    for (prov_str, prov) in &alt_providers {
        if prov_str == &provider_str {
            continue;
        }
        if let Some(key) = auth_config.get_api_key(prov_str).await
            && let Some(m) = catalog
                .list()
                .into_iter()
                .find(|m| m.provider == *prov && (m.id == model_id || m.id.starts_with(model_id)))
        {
            return Ok((m.clone(), key));
        }
    }

    anyhow::bail!("{}", crate::config::auth_error_message(&provider_str));
}

/// Continue the latest session in print mode.
pub async fn run_continue_print_mode(
    config: &MichiNConfig,
    working_dir: &Path,
    model_id: &str,
    follow_up: Option<&str>,
) -> anyhow::Result<()> {
    let session_mgr = SessionManager::new(working_dir);
    let mut session = session_mgr.resume().await?;
    let _sid = session
        .meta
        .as_ref()
        .map(|m| m.id.clone())
        .unwrap_or_default();

    // Detect model from session's last assistant message, or use provided one.
    let effective_model = session
        .messages
        .iter()
        .rev()
        .find_map(|m| match m {
            michin_ai::Message::Assistant { model, .. } => model.clone(),
            _ => None,
        })
        .unwrap_or_else(|| model_id.to_string());

    run_with_history(
        config,
        working_dir,
        &effective_model,
        &session_mgr,
        &mut session,
        follow_up,
    )
    .await
}

/// Resume a specific session in print mode.
pub async fn run_resume_print_mode(
    config: &MichiNConfig,
    working_dir: &Path,
    session_id: &str,
    follow_up: Option<&str>,
) -> anyhow::Result<()> {
    let session_mgr = SessionManager::new(working_dir);

    let sessions = session_mgr.list().await?;
    let meta = sessions
        .iter()
        .find(|m| m.id == session_id)
        .ok_or_else(|| anyhow::anyhow!("session not found: {session_id}"))?;

    let mut session = session_mgr.open_by_id(session_id).await?;

    // Detect model from session, or use config default.
    let effective_model = meta
        .model
        .clone()
        .or_else(|| {
            session.messages.iter().rev().find_map(|m| match m {
                michin_ai::Message::Assistant { model, .. } => model.clone(),
                _ => None,
            })
        })
        .unwrap_or_else(|| {
            config
                .model
                .default
                .clone()
                .unwrap_or_else(|| "gpt-5.5".into())
        });

    run_with_history(
        config,
        working_dir,
        &effective_model,
        &session_mgr,
        &mut session,
        follow_up,
    )
    .await
}

async fn run_with_history(
    config: &MichiNConfig,
    working_dir: &Path,
    model_id: &str,
    session_mgr: &SessionManager,
    session: &mut Session,
    follow_up: Option<&str>,
) -> anyhow::Result<()> {
    let (agent, loop_config) = build_agent(config, working_dir, model_id).await?;
    agent.load_messages(session.messages.clone()).await;
    let agent = Arc::new(agent);
    run_and_stream(&agent, working_dir, follow_up).await?;
    let saved_count = session.messages.len();
    save_and_check(&agent, session_mgr, session, saved_count, &loop_config).await
}

fn ensure_turn_completed(
    reason: Option<TurnEndReason>,
    loop_config: &AgentLoopConfig,
) -> anyhow::Result<()> {
    match (reason, loop_config.max_tool_rounds, loop_config.max_turn_ms) {
        (Some(TurnEndReason::MaxToolRounds), Some(limit), _) => {
            anyhow::bail!(
                "turn ended without an answer: MaxToolRounds (limit {limit} rounds; set [agent].max_tool_rounds, 0 disables)"
            )
        }
        (Some(TurnEndReason::MaxTurnDuration), _, Some(limit)) => {
            anyhow::bail!(
                "turn ended without an answer: MaxTurnDuration (limit {limit} ms; set [agent].max_turn_ms, 0 disables)"
            )
        }
        (Some(reason), _, _) if reason != TurnEndReason::Completed => {
            anyhow::bail!("turn ended without an answer: {reason:?}")
        }
        _ => Ok(()),
    }
}

fn format_tool_log_summary(result: &michin_agent_core::types::ToolResult) -> String {
    let Some(details) = result.details.as_ref() else {
        return String::new();
    };

    match result.tool_name.as_str() {
        "read" => {
            let path = details
                .get("path")
                .and_then(|v| v.as_str())
                .unwrap_or("(unknown)");
            let offset = details.get("offset").and_then(|v| v.as_u64()).unwrap_or(1);
            let lines_read = details
                .get("lines_read")
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            format!(
                "  read {path}:{offset}-{end}",
                end = offset.saturating_add(lines_read.saturating_sub(1))
            )
        }
        "edit" => {
            let changes = details.get("changes").and_then(|v| v.as_u64()).unwrap_or(0);
            let diff = details.get("diff").and_then(|v| v.as_str()).unwrap_or("");
            if diff.is_empty() {
                format!("  {changes} change(s)")
            } else {
                format!("  {changes} change(s)\n{diff}")
            }
        }
        "bash" => {
            let exit = details
                .get("exit_code")
                .map(|v| v.to_string())
                .unwrap_or_else(|| "null".to_string());
            format!("  exit={exit}")
        }
        "write" => {
            let bytes = details
                .get("bytes_written")
                .and_then(|v| v.as_u64())
                .unwrap_or(0);
            format!("  {bytes} bytes")
        }
        _ => String::new(),
    }
}

/// Find a model by ID across all providers in the catalog.
fn find_model_by_id(catalog: &BuiltInCatalog, model_id: &str) -> Option<michin_ai::Model> {
    catalog
        .list()
        .into_iter()
        .find(|m| m.id == model_id)
        .cloned()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn max_turn_duration_error_names_the_config_key() {
        let loop_config = AgentLoopConfig {
            max_turn_ms: Some(600_000),
            ..Default::default()
        };
        let err = ensure_turn_completed(Some(TurnEndReason::MaxTurnDuration), &loop_config)
            .expect_err("a duration stop must fail the print run");
        let message = err.to_string();
        assert!(message.contains("600000 ms"), "{message}");
        assert!(message.contains("[agent].max_turn_ms"), "{message}");
    }
}
