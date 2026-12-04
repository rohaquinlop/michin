use michin::system_prompt::{
    EXTENSION_CREATION_GUARDRAILS, PLAN_MODE_CONTRACT, RESPONSE_CONTRACT, SystemPromptConfig,
    apply_system_prompt_overrides, build_system_prompt, build_tools_prompt, discover_nested_agents,
    is_ignorable_dir,
};
use michin::tools::{ToolContext, builtin_tools};
use michin_agent_core::error::AgentError;
use michin_agent_core::types::{AgentTool, ToolResult, ToolUpdateSender};
use std::path::Path;
use std::sync::Arc;

/// Tools registered in print and RPC mode (no FFF index).
fn print_mode_tools() -> Vec<Arc<dyn AgentTool>> {
    builtin_tools(ToolContext::new(".".into()), None)
}

/// Tools registered in interactive mode, where `find` and `grep` exist.
fn interactive_tools() -> Vec<Arc<dyn AgentTool>> {
    builtin_tools(ToolContext::new(".".into()), Some(Default::default()))
}

fn tool_description(tools: &[Arc<dyn AgentTool>], name: &str) -> String {
    tools
        .iter()
        .find(|t| t.name() == name)
        .map(|t| t.description().to_string())
        .expect("builtin tool")
}

#[test]
fn tools_prompt_uses_function_calling_not_xml() {
    let s = build_tools_prompt(&print_mode_tools());
    assert!(s.contains("native function-calling"));
    assert!(!s.contains("XML invocation format"));
}

#[test]
fn tools_prompt_without_indexed_search_allows_bash_search() {
    let s = build_tools_prompt(&print_mode_tools());
    assert!(!s.contains("- `find`: "));
    assert!(!s.contains("**Code search:**"));
    assert!(!s.contains("prefer\n  these over bash"));
    assert!(!s.contains("Do NOT use bash to search"));
    assert!(s.contains("searching files"));
}

#[test]
fn tools_prompt_with_indexed_search_names_find_and_grep() {
    let s = build_tools_prompt(&interactive_tools());
    assert!(s.contains("- `find`: "));
    assert!(s.contains("- `grep`: "));
    assert!(s.contains("Do NOT use bash to search"));
}

#[test]
fn tools_prompt_lists_every_registered_tool() {
    let tools = print_mode_tools();
    let s = build_tools_prompt(&tools);
    for tool in &tools {
        assert!(s.contains(&format!("- `{}`: ", tool.name())));
    }
}

struct CustomProbe;

#[async_trait::async_trait]
impl AgentTool for CustomProbe {
    fn name(&self) -> &str {
        "custom_probe"
    }
    fn description(&self) -> &str {
        "Probe a custom tool.\nSecond line."
    }
    fn label(&self) -> &str {
        "custom_probe"
    }
    fn parameters(&self) -> serde_json::Value {
        serde_json::json!({"type": "object"})
    }
    async fn execute(
        &self,
        _tool_call_id: &str,
        _args: serde_json::Value,
        _signal: Option<tokio_util::sync::CancellationToken>,
        _on_update: Option<ToolUpdateSender>,
    ) -> Result<ToolResult, AgentError> {
        unimplemented!("prompt tests never execute tools")
    }
}

#[test]
fn tools_prompt_lists_custom_tools_by_first_line() {
    let mut tools = print_mode_tools();
    tools.push(Arc::new(CustomProbe));
    let s = build_tools_prompt(&tools);
    assert!(s.contains("- `custom_probe`: Probe a custom tool.\n"));
    assert!(!s.contains("Second line."));
}

#[test]
fn bash_description_names_search_tools_only_when_registered() {
    let print = tool_description(&print_mode_tools(), "bash");
    assert!(!print.contains("`find`"));
    assert!(!print.contains("searching"));
    let interactive = tool_description(&interactive_tools(), "bash");
    assert!(interactive.contains("`find`, and `grep`"));
}

#[test]
fn tools_prompt_has_no_parameter_schemas() {
    let s = build_tools_prompt(&interactive_tools());
    assert!(!s.contains("Parameters:"));
    assert!(!s.contains("\"properties\""));
}

#[tokio::test]
async fn system_prompt_is_at_least_25_percent_smaller() {
    const BEFORE_CHARS: usize = 5_308;
    let dir = tempfile::tempdir().unwrap();
    let tools = print_mode_tools();
    let config = SystemPromptConfig {
        model_id: "deepseek-v4-pro",
        thinking_level: Some("medium"),
        max_context_window: None,
        tools: &tools,
    };
    let blocks = build_system_prompt(dir.path(), &config).await;
    let len: usize = blocks
        .iter()
        .map(|b| match b {
            michin_ai::ContentBlock::Text { text } => text.chars().count(),
            _ => 0,
        })
        .sum();
    assert!(
        len * 4 <= BEFORE_CHARS * 3,
        "system prompt is {len} chars; must be <= 75% of {BEFORE_CHARS}"
    );
}

#[test]
fn response_contract_no_longer_has_turn_status_markers() {
    assert!(!RESPONSE_CONTRACT.contains("DONE — changes applied"));
    assert!(!RESPONSE_CONTRACT.contains("BLOCKED"));
    assert!(!RESPONSE_CONTRACT.contains("FAILED"));
}

#[test]
fn response_contract_contains_analysis_guard() {
    assert!(RESPONSE_CONTRACT.contains("do not implement changes"));
    assert!(RESPONSE_CONTRACT.contains("Summarize findings"));
}

#[test]
fn response_contract_contains_tool_discipline() {
    assert!(RESPONSE_CONTRACT.contains("Read files before editing"));
    assert!(RESPONSE_CONTRACT.contains("Do not repeat identical tool calls"));
}

#[test]
fn response_contract_recovers_instead_of_halting() {
    let contract = RESPONSE_CONTRACT
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    assert!(!contract.contains("stop and report the error to the user"));
    assert!(contract.contains("try a different approach"));
    assert!(contract.contains(
        "Ask the user only for what only the user can give: credentials, a decision, or missing access."
    ));
    assert!(contract.contains("never invent a tool name"));
    assert!(contract.contains("## Verify Before Reporting Done"));
}

#[test]
fn response_contract_no_longer_has_skill_auto_loading_section() {
    assert!(
        !RESPONSE_CONTRACT.contains("## Skill Auto-Loading"),
        "Skill Auto-Loading section must not be in response contract"
    );
}

#[test]
fn response_contract_no_longer_has_michin_extensions_docs() {
    assert!(
        !RESPONSE_CONTRACT.contains("tool.before(name, callback)"),
        "Rhai extension docs must not be in response contract"
    );
    assert!(
        !RESPONSE_CONTRACT.contains("create an extension"),
        "Extension creation docs must not be in response contract"
    );
}

#[test]
fn response_contract_has_resource_section() {
    assert!(
        RESPONSE_CONTRACT.contains("## Resources"),
        "Response contract must reference resources"
    );
}

#[test]
fn plan_mode_contract_only_references_real_tools() {
    assert!(
        !PLAN_MODE_CONTRACT.contains("web_search"),
        "plan mode must not advertise a nonexistent web_search tool"
    );
    assert!(
        !PLAN_MODE_CONTRACT.contains("web_fetch"),
        "plan mode must not advertise a nonexistent web_fetch tool"
    );
}

#[test]
fn response_contract_has_weak_model_guardrails() {
    assert!(RESPONSE_CONTRACT.contains("## Verify Before Reporting Done"));
    assert!(RESPONSE_CONTRACT.contains("Only call tools listed in Available Tools"));
}

#[test]
fn response_contract_does_not_duplicate_tool_selection() {
    // The canonical tool-selection mapping lives in build_tools_prompt only.
    assert!(!RESPONSE_CONTRACT.contains("## Tool Selection"));
}

#[test]
fn bash_description_does_not_promise_temp_file() {
    let description = tool_description(&interactive_tools(), "bash");
    assert!(
        !description.contains("temp file\n") && !description.contains("saved to a temp file"),
        "bash description must not claim truncated output is saved to a temp file"
    );
}

#[test]
fn edit_description_has_recovery_recipe() {
    assert!(tool_description(&interactive_tools(), "edit").contains("copied verbatim"));
}

#[tokio::test]
async fn system_prompt_is_byte_stable_within_session() {
    let dir = tempfile::tempdir().unwrap();
    let tools = interactive_tools();
    let config = SystemPromptConfig {
        model_id: "deepseek-v4-pro",
        thinking_level: Some("medium"),
        max_context_window: None,
        tools: &tools,
    };
    let a = serde_json::to_string(&build_system_prompt(dir.path(), &config).await).unwrap();
    let b = serde_json::to_string(&build_system_prompt(dir.path(), &config).await).unwrap();
    assert_eq!(a, b, "system prompt must be byte-stable across turns");
}

#[test]
fn extension_guardrails_scopes_to_michin() {
    assert!(EXTENSION_CREATION_GUARDRAILS.contains("their own project"));
    assert!(EXTENSION_CREATION_GUARDRAILS.contains("extend MichiN's behavior"));
}

#[test]
fn extension_guardrails_rejects_general_language() {
    assert!(EXTENSION_CREATION_GUARDRAILS.contains("Do not create an extension"));
    assert!(EXTENSION_CREATION_GUARDRAILS.contains("working on their own project"));
}

#[test]
fn extension_guardrails_has_ambiguity_fallback() {
    assert!(EXTENSION_CREATION_GUARDRAILS.contains("extend michin"));
    assert!(
        EXTENSION_CREATION_GUARDRAILS.contains("skill, extension, custom tool, or code change")
    );
}

#[test]
fn ignorable_dirs_reject_vcs_and_build() {
    assert!(is_ignorable_dir(".git"));
    assert!(is_ignorable_dir("target"));
    assert!(is_ignorable_dir("node_modules"));
    assert!(is_ignorable_dir(".michin"));
    assert!(is_ignorable_dir(".github"));
    assert!(is_ignorable_dir(".vscode"));
    assert!(is_ignorable_dir(".idea"));
    assert!(is_ignorable_dir(".DS_Store"));
}

#[test]
fn ignorable_dirs_reject_dot_prefix() {
    assert!(is_ignorable_dir(".cache"));
    assert!(is_ignorable_dir(".config"));
    assert!(is_ignorable_dir(".local"));
}

#[test]
fn ignorable_dirs_accept_normal_names() {
    assert!(!is_ignorable_dir("src"));
    assert!(!is_ignorable_dir("crates"));
    assert!(!is_ignorable_dir("docs"));
    assert!(!is_ignorable_dir("tests"));
}

#[tokio::test]
async fn discover_nested_agents_finds_crate_files() {
    let root = Path::new(env!("CARGO_MANIFEST_DIR")).parent().unwrap();
    let nested = discover_nested_agents(root).await;

    let found_crates: Vec<&str> = nested.iter().map(|(p, _)| p.as_str()).collect();

    assert!(
        found_crates.contains(&"michin-ai"),
        "missing michin-ai: {:?}",
        found_crates
    );
    assert!(
        found_crates.contains(&"michin-agent-core"),
        "missing michin-agent-core: {:?}",
        found_crates
    );
    assert!(
        found_crates.contains(&"michin-tui"),
        "missing michin-tui: {:?}",
        found_crates
    );
    assert!(
        found_crates.contains(&"michin-models"),
        "missing michin-models: {:?}",
        found_crates
    );
    assert!(
        found_crates.contains(&"michin-script"),
        "missing michin-script: {:?}",
        found_crates
    );

    for (_path, content) in &nested {
        assert!(!content.is_empty(), "empty AGENTS.md found");
    }

    assert!(
        !found_crates.contains(&""),
        "root AGENTS.md should not be in nested results"
    );
}

#[tokio::test]
async fn apply_overrides_no_files_returns_original() {
    let dir = tempfile::tempdir().unwrap();
    let original = "base prompt content".to_string();
    let result = apply_system_prompt_overrides(dir.path(), original.clone()).await;
    assert_eq!(result, original);
}

#[tokio::test]
async fn apply_overrides_system_prompt_replaces() {
    let dir = tempfile::tempdir().unwrap();
    tokio::fs::write(dir.path().join("SYSTEM_PROMPT.md"), "replacement prompt")
        .await
        .unwrap();
    let original = "base prompt content".to_string();
    let result = apply_system_prompt_overrides(dir.path(), original).await;
    assert_eq!(result, "replacement prompt");
}

#[tokio::test]
async fn apply_overrides_append_adds_to_original() {
    let dir = tempfile::tempdir().unwrap();
    tokio::fs::write(
        dir.path().join("APPEND_SYSTEM_PROMPT.md"),
        "extra instructions",
    )
    .await
    .unwrap();
    let original = "base prompt".to_string();
    let result = apply_system_prompt_overrides(dir.path(), original).await;
    assert!(result.contains("base prompt"));
    assert!(result.contains("extra instructions"));
    assert!(result.contains("\n\n"));
}

#[tokio::test]
async fn apply_overrides_both_files_system_prompt_wins() {
    let dir = tempfile::tempdir().unwrap();
    tokio::fs::write(dir.path().join("SYSTEM_PROMPT.md"), "system wins")
        .await
        .unwrap();
    tokio::fs::write(dir.path().join("APPEND_SYSTEM_PROMPT.md"), "append ignored")
        .await
        .unwrap();
    let original = "base".to_string();
    let result = apply_system_prompt_overrides(dir.path(), original).await;
    assert_eq!(result, "system wins");
    assert!(!result.contains("append ignored"));
}

#[tokio::test]
async fn apply_overrides_append_ignored_when_system_present() {
    let dir = tempfile::tempdir().unwrap();
    tokio::fs::write(dir.path().join("SYSTEM_PROMPT.md"), "only system here")
        .await
        .unwrap();
    tokio::fs::write(
        dir.path().join("APPEND_SYSTEM_PROMPT.md"),
        "should not appear",
    )
    .await
    .unwrap();
    let original = "base".to_string();
    let result = apply_system_prompt_overrides(dir.path(), original).await;
    assert_eq!(result, "only system here");
    assert!(!result.contains("should not appear"));
    assert!(!result.contains("base"));
}

#[tokio::test]
async fn apply_overrides_append_empty_file_no_op() {
    let dir = tempfile::tempdir().unwrap();
    tokio::fs::write(dir.path().join("APPEND_SYSTEM_PROMPT.md"), "")
        .await
        .unwrap();
    let original = "just the base".to_string();
    let result = apply_system_prompt_overrides(dir.path(), original).await;
    assert_eq!(result, "just the base");
}

#[tokio::test]
async fn apply_overrides_system_prompt_handles_missing_file_gracefully() {
    let dir = tempfile::tempdir().unwrap();
    let original = "stays intact".to_string();
    let result = apply_system_prompt_overrides(dir.path(), original).await;
    assert_eq!(result, "stays intact");
}
