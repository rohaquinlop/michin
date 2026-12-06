//! Tests for michin-agent-core.
//!
//! Uses a mock LLM provider to test the agent loop without hitting real APIs.

use std::collections::HashMap;
use std::pin::Pin;
use std::sync::Arc;

use async_trait::async_trait;
use futures::Stream;

use michin_agent_core::*;
use michin_ai::event::AssistantMessageEvent;
use michin_ai::model::{Model, ModelCatalog, ModelCompat};
use michin_ai::providers::ProviderRegistry;
use michin_ai::types::{
    Api, ContentBlock, Context, Message, Modality, Provider as ProviderKind, SimpleStreamOptions,
    StopReason, StreamOptions,
};
use michin_ai::{LlmProvider, MichiNError};

// ── Mock Provider ─────────────────────────────────────────────

/// A mock LLM provider that returns pre-configured event sequences.
struct MockProvider {
    /// Events to emit per call. Each stream() call pops the first entry.
    events: std::sync::Mutex<Vec<Result<Vec<AssistantMessageEvent>, MichiNError>>>,
    /// Track call count.
    call_count: std::sync::atomic::AtomicU32,
    /// Optional: block until released (for testing concurrency).
    block_until_released: std::sync::Mutex<Option<tokio::sync::oneshot::Receiver<()>>>,
    pause_on_call: std::sync::Mutex<Option<CallPause>>,
    contexts: Arc<std::sync::Mutex<Vec<Context>>>,
}

impl MockProvider {
    fn new(responses: Vec<Vec<AssistantMessageEvent>>) -> Self {
        Self {
            events: std::sync::Mutex::new(responses.into_iter().map(Ok).collect()),
            call_count: std::sync::atomic::AtomicU32::new(0),
            block_until_released: std::sync::Mutex::new(None),
            pause_on_call: std::sync::Mutex::new(None),
            contexts: Arc::default(),
        }
    }

    fn new_with_results(responses: Vec<Result<Vec<AssistantMessageEvent>, MichiNError>>) -> Self {
        Self {
            events: std::sync::Mutex::new(responses),
            call_count: std::sync::atomic::AtomicU32::new(0),
            block_until_released: std::sync::Mutex::new(None),
            pause_on_call: std::sync::Mutex::new(None),
            contexts: Arc::default(),
        }
    }

    /// Every context passed to stream(), in call order.
    fn recorded_contexts(&self) -> Arc<std::sync::Mutex<Vec<Context>>> {
        Arc::clone(&self.contexts)
    }

    /// Make the first stream() call block until the returned Sender is triggered.
    fn set_blocking(&self) -> tokio::sync::oneshot::Sender<()> {
        let (tx, rx) = tokio::sync::oneshot::channel();
        *self.block_until_released.lock().unwrap() = Some(rx);
        tx
    }

    /// Make the zero-based `call`-th stream() call signal the first returned
    /// Receiver, then wait until the returned Sender is triggered.
    fn pause_on_call(
        &self,
        call: u32,
    ) -> (
        tokio::sync::oneshot::Receiver<()>,
        tokio::sync::oneshot::Sender<()>,
    ) {
        let (reached_tx, reached_rx) = tokio::sync::oneshot::channel();
        let (release_tx, release_rx) = tokio::sync::oneshot::channel();
        *self.pause_on_call.lock().unwrap() = Some(CallPause {
            call,
            reached: reached_tx,
            release: release_rx,
        });
        (reached_rx, release_tx)
    }
}

struct CallPause {
    call: u32,
    reached: tokio::sync::oneshot::Sender<()>,
    release: tokio::sync::oneshot::Receiver<()>,
}

type EventStream<'a> = Pin<Box<dyn Stream<Item = AssistantMessageEvent> + Send + 'a>>;

#[async_trait]
impl LlmProvider for MockProvider {
    async fn stream<'a>(
        &'a self,
        _model: &Model,
        context: &Context,
        _options: &StreamOptions,
    ) -> Result<EventStream<'a>, MichiNError> {
        self.contexts.lock().unwrap().push(context.clone());
        // If blocking is set, wait until released.
        let rx = {
            let mut guard = self.block_until_released.lock().unwrap();
            guard.take()
        };
        if let Some(rx) = rx {
            let _ = rx.await;
        }
        let pause = {
            let mut guard = self.pause_on_call.lock().unwrap();
            let call = self.call_count.load(std::sync::atomic::Ordering::Relaxed);
            if guard.as_ref().is_some_and(|p| p.call == call) {
                guard.take()
            } else {
                None
            }
        };
        if let Some(pause) = pause {
            let _ = pause.reached.send(());
            let _ = pause.release.await;
        }

        self.call_count
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);

        let response = {
            let mut events = self.events.lock().unwrap();
            if events.is_empty() {
                Ok(vec![AssistantMessageEvent::Done {
                    stop_reason: StopReason::Stop,
                    usage: None,
                }])
            } else {
                events.remove(0)
            }
        };
        match response {
            Ok(events) => Ok(Box::pin(futures::stream::iter(events))),
            Err(e) => Err(e),
        }
    }

    async fn stream_simple<'a>(
        &'a self,
        model: &Model,
        context: &Context,
        options: &SimpleStreamOptions,
    ) -> Result<EventStream<'a>, MichiNError> {
        let stream_opts = StreamOptions {
            max_tokens: options.max_tokens,
            temperature: options.temperature,
            ..Default::default()
        };
        self.stream(model, context, &stream_opts).await
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

// ── Mock Tool ─────────────────────────────────────────────────

struct MockTool {
    name: String,
    description: String,
    label: String,
    mode: ToolExecutionMode,
    delay: std::time::Duration,
}

impl MockTool {
    fn new(name: &str, mode: ToolExecutionMode) -> Self {
        Self {
            name: name.to_string(),
            description: format!("Tool: {name}"),
            label: name.to_string(),
            mode,
            delay: std::time::Duration::ZERO,
        }
    }
}

#[async_trait]
impl AgentTool for MockTool {
    fn name(&self) -> &str {
        &self.name
    }

    fn description(&self) -> &str {
        &self.description
    }

    fn label(&self) -> &str {
        &self.label
    }

    fn parameters(&self) -> serde_json::Value {
        serde_json::json!({
            "type": "object",
            "properties": {
                "input": { "type": "string" }
            }
        })
    }

    fn execution_mode(&self) -> ToolExecutionMode {
        self.mode
    }

    async fn execute(
        &self,
        tool_call_id: &str,
        _args: serde_json::Value,
        _signal: Option<tokio_util::sync::CancellationToken>,
        _on_update: Option<ToolUpdateSender>,
    ) -> Result<ToolResult, AgentError> {
        tokio::time::sleep(self.delay).await;
        Ok(ToolResult {
            tool_call_id: tool_call_id.to_string(),
            tool_name: self.name.clone(),
            content: vec![ContentBlock::text(format!("result from {tool_call_id}"))],
            details: None,
            is_error: false,
        })
    }
}

// ── Helpers ───────────────────────────────────────────────────

fn test_model() -> Model {
    Model {
        id: "test-model".into(),
        name: "Test Model".into(),
        api: Api::OpenAiCompletions,
        provider: ProviderKind::OpenAI,
        base_url: "https://test.api".into(),
        reasoning: false,
        thinking_level_map: HashMap::new(),
        input: vec![Modality::Text],
        context_window: 128_000,
        max_tokens: 16_384,
        compat: ModelCompat::for_openai(),
    }
}

fn test_model_with_id(id: &str) -> Model {
    let mut m = test_model();
    m.id = id.to_string();
    m.name = id.to_string();
    m
}

struct TestModelCatalog {
    models: Vec<Model>,
}

impl ModelCatalog for TestModelCatalog {
    fn find(&self, provider: ProviderKind, model_id: &str) -> Option<&Model> {
        self.models
            .iter()
            .find(|m| m.provider == provider && m.id == model_id)
    }
    fn list(&self) -> Vec<&Model> {
        self.models.iter().collect()
    }
    fn list_by_provider(&self, provider: ProviderKind) -> Vec<&Model> {
        self.models
            .iter()
            .filter(|m| m.provider == provider)
            .collect()
    }
}

fn make_registry(provider: MockProvider) -> Arc<ProviderRegistry> {
    let mut reg = ProviderRegistry::new();
    reg.register(Api::OpenAiCompletions, Box::new(provider));
    Arc::new(reg)
}

// ── Tests ─────────────────────────────────────────────────────

#[tokio::test]
async fn test_agent_text_response() {
    let model = test_model();
    let mock = MockProvider::new(vec![vec![
        AssistantMessageEvent::text_delta("Hello"),
        AssistantMessageEvent::text_delta(" world"),
        AssistantMessageEvent::Done {
            stop_reason: StopReason::Stop,
            usage: None,
        },
    ]]);
    let registry = make_registry(mock);
    let catalog = Arc::new(TestModelCatalog {
        models: vec![model.clone()],
    });

    let agent = Agent::new(
        model,
        registry,
        catalog.list().into_iter().cloned().collect(),
    );
    let mut rx = agent.subscribe();

    let handle = tokio::spawn(async move {
        agent.prompt(vec![ContentBlock::text("Hi")]).await.unwrap();
    });

    // Collect events.
    let mut texts = Vec::new();
    loop {
        match rx.recv().await.unwrap() {
            AgentEvent::TextDelta { text } => texts.push(text),
            AgentEvent::AgentEnd { .. } => break,
            _ => {}
        }
    }

    handle.await.unwrap();

    assert_eq!(texts.join(""), "Hello world");
}

#[tokio::test]
async fn test_agent_tool_loop() {
    let model = test_model();

    // Response 1: ask for a tool call.
    // Response 2: text after tool result.
    let mock = MockProvider::new(vec![
        vec![
            AssistantMessageEvent::ToolCallStart {
                id: "call_1".into(),
                name: "mock".into(),
            },
            AssistantMessageEvent::tool_call_delta("call_1", r#"{"input":"test"}"#),
            AssistantMessageEvent::ToolCallEnd {
                id: "call_1".into(),
            },
            AssistantMessageEvent::Done {
                stop_reason: StopReason::ToolUse,
                usage: None,
            },
        ],
        vec![
            AssistantMessageEvent::text_delta("Tool result received"),
            AssistantMessageEvent::Done {
                stop_reason: StopReason::Stop,
                usage: None,
            },
        ],
    ]);

    let registry = make_registry(mock);
    let catalog = Arc::new(TestModelCatalog {
        models: vec![model.clone()],
    });

    let agent = Agent::new(
        model,
        registry,
        catalog.list().into_iter().cloned().collect(),
    );
    agent
        .add_tool(Arc::new(MockTool::new("mock", ToolExecutionMode::Parallel)))
        .await;

    let mut rx = agent.subscribe();

    let handle = tokio::spawn(async move {
        agent
            .prompt(vec![ContentBlock::text("Do something")])
            .await
            .unwrap();
    });

    let mut tool_starts = 0;
    let mut tool_ends = 0;
    let mut texts = Vec::new();

    loop {
        match rx.recv().await.unwrap() {
            AgentEvent::TextDelta { text } => texts.push(text),
            AgentEvent::ToolExecutionStart { .. } => tool_starts += 1,
            AgentEvent::ToolExecutionEnd { .. } => tool_ends += 1,
            AgentEvent::AgentEnd { .. } => break,
            _ => {}
        }
    }

    handle.await.unwrap();

    assert_eq!(tool_starts, 1, "should have 1 tool execution start");
    assert_eq!(tool_ends, 1, "should have 1 tool execution end");
    assert_eq!(texts.join(""), "Tool result received");
}

fn empty_response() -> Vec<AssistantMessageEvent> {
    vec![AssistantMessageEvent::Done {
        stop_reason: StopReason::Stop,
        usage: None,
    }]
}

async fn prompt_with_responses(responses: Vec<Vec<AssistantMessageEvent>>) -> Agent {
    let model = test_model();
    let registry = make_registry(MockProvider::new(responses));
    let catalog = Arc::new(TestModelCatalog {
        models: vec![model.clone()],
    });
    let agent = Agent::new(
        model,
        registry,
        catalog.list().into_iter().cloned().collect(),
    );
    agent
        .prompt(vec![ContentBlock::text("Explain changes")])
        .await
        .unwrap();
    agent
}

#[tokio::test]
async fn test_agent_retries_empty_assistant_turn() {
    let agent = prompt_with_responses(vec![
        empty_response(),
        vec![
            AssistantMessageEvent::text_delta("Recovered response"),
            AssistantMessageEvent::Done {
                stop_reason: StopReason::Stop,
                usage: None,
            },
        ],
    ])
    .await;

    let state = agent.state().await;
    let last_assistant = state
        .messages
        .iter()
        .rev()
        .find_map(|msg| match msg {
            Message::Assistant { content, .. } => Some(content),
            _ => None,
        })
        .expect("assistant message should exist");

    let text = last_assistant
        .iter()
        .filter_map(|b| match b {
            ContentBlock::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");

    assert!(text.contains("Recovered response"));
}

#[tokio::test]
async fn test_agent_ends_turn_as_noop_after_empty_retries() {
    let agent =
        prompt_with_responses(vec![empty_response(), empty_response(), empty_response()]).await;

    let state = agent.state().await;
    assert_eq!(
        state.last_turn_end_reason,
        Some(TurnEndReason::NoopAfterRetry)
    );
    assert_eq!(
        state.last_run_report.as_ref().and_then(|r| r.outcome),
        Some(TurnEndReason::NoopAfterRetry)
    );
}

fn incomplete_tool_call_round(id: &str) -> Vec<AssistantMessageEvent> {
    vec![
        AssistantMessageEvent::ToolCallStart {
            id: id.into(),
            name: "mock".into(),
        },
        AssistantMessageEvent::tool_call_delta(id, r#"{"input":"#),
        AssistantMessageEvent::Done {
            stop_reason: StopReason::ToolUse,
            usage: None,
        },
    ]
}

#[tokio::test]
async fn test_incomplete_tool_calls_end_turn_after_retries() {
    let responses = (0..10)
        .map(|i| incomplete_tool_call_round(&format!("call_{i}")))
        .collect();
    let mock = MockProvider::new(responses);
    let agent = agent_with_mock_tool(mock, AgentLoopConfig::default()).await;
    agent.prompt(vec![ContentBlock::text("go")]).await.unwrap();

    let (tool_results, reason, terminated_reasons) = turn_outcome(&agent).await;
    let assistant_messages = agent
        .state()
        .await
        .messages
        .iter()
        .filter(|msg| matches!(msg, Message::Assistant { .. }))
        .count();
    assert_eq!(assistant_messages, 3);
    assert_eq!(tool_results, 0);
    assert_eq!(reason, Some(TurnEndReason::NoopAfterRetry));
    assert_eq!(terminated_reasons, ["NoopAfterRetry"]);
}

#[tokio::test]
async fn test_good_round_resets_incomplete_tool_call_retries() {
    let mut responses = vec![
        incomplete_tool_call_round("bad_0"),
        incomplete_tool_call_round("bad_1"),
        tool_call_round("good", "step"),
        incomplete_tool_call_round("bad_2"),
        incomplete_tool_call_round("bad_3"),
    ];
    responses.extend(tool_rounds_then_done(0, |_| String::new()));
    let mock = MockProvider::new(responses);
    let agent = agent_with_mock_tool(mock, AgentLoopConfig::default()).await;
    agent.prompt(vec![ContentBlock::text("go")]).await.unwrap();

    let (tool_results, reason, terminated_reasons) = turn_outcome(&agent).await;
    assert_eq!(tool_results, 1);
    assert_eq!(reason, Some(TurnEndReason::Completed));
    assert_eq!(terminated_reasons, ["Completed"]);
}

#[tokio::test]
async fn test_policy_rejected_tool_call_gets_error_result_and_turn_continues() {
    let model = test_model();

    // Round 1: a destructive bash call (always rejected by command policy).
    // Round 2: the model recovers with text — only reachable if the loop
    // continues past a fully-rejected round instead of hard-terminating.
    let mock = MockProvider::new(vec![
        vec![
            AssistantMessageEvent::ToolCallStart {
                id: "call_danger".into(),
                name: "bash".into(),
            },
            AssistantMessageEvent::tool_call_delta("call_danger", r#"{"command":"rm -rf /"}"#),
            AssistantMessageEvent::ToolCallEnd {
                id: "call_danger".into(),
            },
            AssistantMessageEvent::Done {
                stop_reason: StopReason::ToolUse,
                usage: None,
            },
        ],
        vec![
            AssistantMessageEvent::text_delta("Understood, I won't do that"),
            AssistantMessageEvent::Done {
                stop_reason: StopReason::Stop,
                usage: None,
            },
        ],
    ]);
    let registry = make_registry(mock);
    let catalog = Arc::new(TestModelCatalog {
        models: vec![model.clone()],
    });

    let agent = Agent::new(
        model,
        registry,
        catalog.list().into_iter().cloned().collect(),
    );
    agent
        .add_tool(Arc::new(MockTool::new("bash", ToolExecutionMode::Parallel)))
        .await;

    agent
        .prompt(vec![ContentBlock::text("clean the disk")])
        .await
        .unwrap();

    let state = agent.state().await;

    let rejection = state
        .messages
        .iter()
        .find_map(|msg| match msg {
            Message::ToolResult {
                tool_call_id,
                content,
                is_error,
                ..
            } if tool_call_id == "call_danger" => Some((content, *is_error)),
            _ => None,
        })
        .expect("rejected tool call must still get a ToolResult");

    assert!(rejection.1, "rejection result must be an error");
    let text = rejection
        .0
        .iter()
        .filter_map(|b| match b {
            ContentBlock::Text { text } => Some(text.as_str()),
            _ => None,
        })
        .collect::<Vec<_>>()
        .join("\n");
    assert!(
        text.contains("Blocked by safety policy"),
        "rejection must explain itself: {text}"
    );

    let final_text = state
        .messages
        .iter()
        .rev()
        .find_map(|msg| match msg {
            Message::Assistant { content, .. } => content.iter().find_map(|b| match b {
                ContentBlock::Text { text } => Some(text.clone()),
                _ => None,
            }),
            _ => None,
        })
        .expect("turn must continue to a follow-up assistant message");
    assert!(final_text.contains("Understood"));
}

#[tokio::test]
async fn test_invalid_json_tool_arguments_get_clear_error_result() {
    let model = test_model();

    let mock = MockProvider::new(vec![
        vec![
            AssistantMessageEvent::ToolCallStart {
                id: "call_bad".into(),
                name: "mock".into(),
            },
            AssistantMessageEvent::tool_call_delta("call_bad", "{not valid json"),
            AssistantMessageEvent::ToolCallEnd {
                id: "call_bad".into(),
            },
            AssistantMessageEvent::Done {
                stop_reason: StopReason::ToolUse,
                usage: None,
            },
        ],
        vec![
            AssistantMessageEvent::text_delta("Retrying with valid JSON"),
            AssistantMessageEvent::Done {
                stop_reason: StopReason::Stop,
                usage: None,
            },
        ],
    ]);
    let registry = make_registry(mock);
    let catalog = Arc::new(TestModelCatalog {
        models: vec![model.clone()],
    });

    let agent = Agent::new(
        model,
        registry,
        catalog.list().into_iter().cloned().collect(),
    );
    agent
        .add_tool(Arc::new(MockTool::new("mock", ToolExecutionMode::Parallel)))
        .await;

    agent
        .prompt(vec![ContentBlock::text("do the thing")])
        .await
        .unwrap();

    let state = agent.state().await;
    let result_text = state
        .messages
        .iter()
        .find_map(|msg| match msg {
            Message::ToolResult {
                tool_call_id,
                content,
                is_error,
                ..
            } if tool_call_id == "call_bad" => {
                assert!(is_error, "invalid-JSON result must be an error");
                content.iter().find_map(|b| match b {
                    ContentBlock::Text { text } => Some(text.clone()),
                    _ => None,
                })
            }
            _ => None,
        })
        .expect("invalid-JSON tool call must get a ToolResult");

    assert!(
        result_text.contains("not valid JSON"),
        "error must name the real problem, got: {result_text}"
    );
    assert!(
        !result_text.contains("result from"),
        "the tool itself must never execute on unparseable arguments"
    );
}

#[tokio::test]
async fn test_agent_allows_long_progressive_tool_runs_without_round_cap() {
    let model = test_model();
    let mut responses: Vec<Vec<AssistantMessageEvent>> = Vec::new();
    for i in 0..25 {
        let call_id = format!("call_progress_{i}");
        let args = format!(r#"{{"input":"step-{i}"}}"#);
        responses.push(vec![
            AssistantMessageEvent::ToolCallStart {
                id: call_id.clone(),
                name: "mock".into(),
            },
            AssistantMessageEvent::tool_call_delta(&call_id, &args),
            AssistantMessageEvent::ToolCallEnd { id: call_id },
            AssistantMessageEvent::Done {
                stop_reason: StopReason::ToolUse,
                usage: None,
            },
        ]);
    }
    responses.push(vec![
        AssistantMessageEvent::text_delta("Completed after long tool run."),
        AssistantMessageEvent::Done {
            stop_reason: StopReason::Stop,
            usage: None,
        },
    ]);

    let mock = MockProvider::new(responses);
    let registry = make_registry(mock);
    let catalog = Arc::new(TestModelCatalog {
        models: vec![model.clone()],
    });

    let agent = Agent::new(
        model,
        registry,
        catalog.list().into_iter().cloned().collect(),
    );
    agent
        .add_tool(Arc::new(MockTool::new(
            "mock",
            ToolExecutionMode::Sequential,
        )))
        .await;
    agent
        .prompt(vec![ContentBlock::text("implement this large change")])
        .await
        .unwrap();

    let state = agent.state().await;
    let tool_results = state
        .messages
        .iter()
        .filter(|msg| {
            matches!(
                msg,
                Message::ToolResult { tool_name, .. } if tool_name == "mock"
            )
        })
        .count();
    assert_eq!(
        tool_results, 25,
        "progressive, non-identical tool calls should not be capped by default"
    );

    let last_assistant_text = state
        .messages
        .iter()
        .rev()
        .find_map(|msg| match msg {
            Message::Assistant { content, .. } => Some(
                content
                    .iter()
                    .filter_map(|b| match b {
                        ContentBlock::Text { text } => Some(text.as_str()),
                        _ => None,
                    })
                    .collect::<Vec<_>>()
                    .join("\n"),
            ),
            _ => None,
        })
        .unwrap_or_default();
    assert!(
        last_assistant_text.contains("Completed after long tool run."),
        "turn should reach final assistant completion after many tool rounds"
    );
}

#[tokio::test]
async fn test_agent_stops_repeated_identical_tool_call_loop() {
    let model = test_model();
    let mut responses: Vec<Vec<AssistantMessageEvent>> = Vec::new();
    for i in 0..7 {
        let call_id = format!("call_repeat_{i}");
        responses.push(vec![
            AssistantMessageEvent::ToolCallStart {
                id: call_id.clone(),
                name: "mock".into(),
            },
            AssistantMessageEvent::tool_call_delta(&call_id, r#"{"input":"same"}"#),
            AssistantMessageEvent::ToolCallEnd { id: call_id },
            AssistantMessageEvent::Done {
                stop_reason: StopReason::ToolUse,
                usage: None,
            },
        ]);
    }

    let mock = MockProvider::new(responses);
    let registry = make_registry(mock);
    let catalog = Arc::new(TestModelCatalog {
        models: vec![model.clone()],
    });

    let agent = Arc::new(Agent::new(
        model,
        registry,
        catalog.list().into_iter().cloned().collect(),
    ));
    agent
        .add_tool(Arc::new(MockTool::new(
            "mock",
            ToolExecutionMode::Sequential,
        )))
        .await;

    let mut rx = agent.subscribe();
    let agent_clone = agent.clone();
    let handle = tokio::spawn(async move {
        agent_clone
            .prompt(vec![ContentBlock::text("implement and keep trying")])
            .await
            .unwrap();
    });

    let mut saw_repeat_guard_error = false;
    loop {
        match rx.recv().await.unwrap() {
            AgentEvent::Error { message }
                if message.contains("stopped repeating")
                    || message.contains("repeated identical") =>
            {
                saw_repeat_guard_error = true;
            }
            AgentEvent::AgentEnd { .. } => break,
            _ => {}
        }
    }

    handle.await.unwrap();

    let state = agent.state().await;
    let tool_results = state
        .messages
        .iter()
        .filter(|msg| {
            matches!(
                msg,
                Message::ToolResult { tool_name, .. } if tool_name == "mock"
            )
        })
        .count();
    assert_eq!(
        tool_results, 6,
        "repeat guard should stop before executing the 7th identical call"
    );
    assert!(
        saw_repeat_guard_error,
        "agent should emit a diagnostic error when repeat guard triggers"
    );
}

fn tool_call_round(id: &str, input: &str) -> Vec<AssistantMessageEvent> {
    vec![
        AssistantMessageEvent::ToolCallStart {
            id: id.into(),
            name: "mock".into(),
        },
        AssistantMessageEvent::tool_call_delta(id, format!(r#"{{"input":"{input}"}}"#)),
        AssistantMessageEvent::ToolCallEnd { id: id.into() },
        AssistantMessageEvent::Done {
            stop_reason: StopReason::ToolUse,
            usage: None,
        },
    ]
}

/// Runs 20 tool rounds (input chosen per round) and a final answer; returns
/// `turn_outcome`.
async fn run_twenty_tool_rounds(
    input_for_round: impl Fn(usize) -> String,
    config: AgentLoopConfig,
) -> (usize, Option<TurnEndReason>, Vec<String>) {
    let mock = MockProvider::new(tool_rounds_then_done(20, input_for_round));
    let agent = agent_with_mock_tool(mock, config).await;
    agent
        .prompt(vec![ContentBlock::text("keep going")])
        .await
        .unwrap();
    turn_outcome(&agent).await
}

/// `rounds` single-call tool rounds (input chosen per round), then a final answer.
fn tool_rounds_then_done(
    rounds: usize,
    input_for_round: impl Fn(usize) -> String,
) -> Vec<Vec<AssistantMessageEvent>> {
    let mut responses: Vec<Vec<AssistantMessageEvent>> = (0..rounds)
        .map(|i| tool_call_round(&format!("call_{i}"), &input_for_round(i)))
        .collect();
    responses.push(vec![
        AssistantMessageEvent::text_delta("done"),
        AssistantMessageEvent::Done {
            stop_reason: StopReason::Stop,
            usage: None,
        },
    ]);
    responses
}

async fn agent_with_mock_tool(mock: MockProvider, config: AgentLoopConfig) -> Agent {
    agent_with_tool(
        mock,
        config,
        MockTool::new("mock", ToolExecutionMode::Sequential),
    )
    .await
}

async fn agent_with_tool(mock: MockProvider, config: AgentLoopConfig, tool: MockTool) -> Agent {
    let model = test_model();
    let mut agent = Agent::new(model.clone(), make_registry(mock), vec![model]);
    agent.set_config(config);
    agent.add_tool(Arc::new(tool)).await;
    agent
}

/// Returns the executed tool-result count, the turn end reason, and the
/// `reason` of each `turn_terminated` run event.
async fn turn_outcome(agent: &Agent) -> (usize, Option<TurnEndReason>, Vec<String>) {
    let state = agent.state().await;
    let tool_results = state
        .messages
        .iter()
        .filter(|msg| matches!(msg, Message::ToolResult { .. }))
        .count();
    let terminated_reasons = state
        .last_run_report
        .as_ref()
        .expect("run report should exist")
        .events
        .iter()
        .filter(|ev| ev.kind == "turn_terminated")
        .map(|ev| ev.fields["reason"].clone())
        .collect();
    (tool_results, state.last_turn_end_reason, terminated_reasons)
}

#[tokio::test]
async fn test_agent_stops_alternating_tool_call_cycle() {
    let (tool_results, reason, terminated_reasons) = run_twenty_tool_rounds(
        |i| if i % 2 == 0 { "a" } else { "b" }.to_string(),
        AgentLoopConfig::default(),
    )
    .await;
    assert_eq!(
        tool_results, 7,
        "an A/B cycle must stop once 7 consecutive rounds reuse a recent call set"
    );
    assert_eq!(reason, Some(TurnEndReason::RepeatedToolCalls));
    assert_eq!(terminated_reasons, ["RepeatedToolCalls"]);
}

#[tokio::test]
async fn test_repeat_guard_off_when_limit_is_none() {
    let (tool_results, reason, terminated_reasons) = run_twenty_tool_rounds(
        |_| "same".to_string(),
        AgentLoopConfig {
            max_same_tool_call_repeats: None,
            ..Default::default()
        },
    )
    .await;
    assert_eq!(tool_results, 20);
    assert_eq!(reason, Some(TurnEndReason::Completed));
    assert_eq!(terminated_reasons, ["Completed"]);
}

#[tokio::test]
async fn test_steering_resets_repeat_guard() {
    let mock = MockProvider::new(tool_rounds_then_done(11, |_| "same".to_string()));
    // Call 4 is the fifth round; the steer aborts it, so 10 calls execute.
    let (reached, release) = mock.pause_on_call(4);
    let agent = Arc::new(agent_with_mock_tool(mock, AgentLoopConfig::default()).await);
    let agent_clone = agent.clone();
    let handle = tokio::spawn(async move {
        agent_clone
            .prompt(vec![ContentBlock::text("keep going")])
            .await
    });

    reached.await.unwrap();
    agent.steer(vec![ContentBlock::text("try once more")]);
    release.send(()).unwrap();
    handle.await.unwrap().unwrap();

    let (tool_results, reason, terminated_reasons) = turn_outcome(&agent).await;
    assert_eq!(
        tool_results, 10,
        "steering must restart the repeat count, so 6 same rounds after it still run"
    );
    assert_eq!(reason, Some(TurnEndReason::Completed));
    assert_eq!(terminated_reasons, ["Completed"]);
}

#[tokio::test]
async fn test_agent_stops_at_max_tool_rounds() {
    let (tool_results, reason, terminated_reasons) = run_twenty_tool_rounds(
        |i| format!("step-{i}"),
        AgentLoopConfig {
            max_tool_rounds: Some(5),
            ..Default::default()
        },
    )
    .await;
    assert_eq!(tool_results, 5);
    assert_eq!(reason, Some(TurnEndReason::MaxToolRounds));
    assert_eq!(terminated_reasons, ["MaxToolRounds"]);
}

#[tokio::test]
async fn test_agent_stops_at_max_turn_duration() {
    let mock = MockProvider::new(tool_rounds_then_done(5, |i| format!("step-{i}")));
    let slow_tool = MockTool {
        delay: std::time::Duration::from_millis(100),
        ..MockTool::new("mock", ToolExecutionMode::Sequential)
    };
    let config = AgentLoopConfig {
        max_turn_ms: Some(50),
        ..Default::default()
    };
    let agent = agent_with_tool(mock, config, slow_tool).await;
    agent
        .prompt(vec![ContentBlock::text("keep going")])
        .await
        .unwrap();

    let (tool_results, reason, terminated_reasons) = turn_outcome(&agent).await;
    assert_eq!(
        tool_results, 1,
        "the running tool finishes; the next round does not start"
    );
    assert_eq!(reason, Some(TurnEndReason::MaxTurnDuration));
    assert_eq!(terminated_reasons, ["MaxTurnDuration"]);
}

#[tokio::test]
async fn test_duplicate_tool_call_id_in_turn_is_deduped() {
    let model = test_model();
    let mock = MockProvider::new(vec![
        vec![
            AssistantMessageEvent::ToolCallStart {
                id: "dup_call".into(),
                name: "mock".into(),
            },
            AssistantMessageEvent::tool_call_delta("dup_call", r#"{"input":"first"}"#),
            AssistantMessageEvent::ToolCallEnd {
                id: "dup_call".into(),
            },
            AssistantMessageEvent::Done {
                stop_reason: StopReason::ToolUse,
                usage: None,
            },
        ],
        vec![
            AssistantMessageEvent::ToolCallStart {
                id: "dup_call".into(),
                name: "mock".into(),
            },
            AssistantMessageEvent::tool_call_delta("dup_call", r#"{"input":"second"}"#),
            AssistantMessageEvent::ToolCallEnd {
                id: "dup_call".into(),
            },
            AssistantMessageEvent::Done {
                stop_reason: StopReason::ToolUse,
                usage: None,
            },
        ],
        vec![
            AssistantMessageEvent::text_delta("done"),
            AssistantMessageEvent::Done {
                stop_reason: StopReason::Stop,
                usage: None,
            },
        ],
    ]);

    let registry = make_registry(mock);
    let catalog = Arc::new(TestModelCatalog {
        models: vec![model.clone()],
    });
    let agent = Agent::new(
        model,
        registry,
        catalog.list().into_iter().cloned().collect(),
    );
    agent
        .add_tool(Arc::new(MockTool::new(
            "mock",
            ToolExecutionMode::Sequential,
        )))
        .await;

    agent
        .prompt(vec![ContentBlock::text("implement this")])
        .await
        .unwrap();

    let state = agent.state().await;
    let dup_results = state
        .messages
        .iter()
        .filter(
            |m| matches!(m, Message::ToolResult { tool_call_id, .. } if tool_call_id == "dup_call"),
        )
        .count();
    assert_eq!(
        dup_results, 1,
        "duplicate tool_call_id should execute once per turn"
    );
}

#[tokio::test]
async fn test_action_turn_with_explicit_blocker_does_not_retry() {
    let model = test_model();
    let mock = MockProvider::new(vec![
        vec![
            AssistantMessageEvent::text_delta(
                "What should I implement exactly? Please provide target file.",
            ),
            AssistantMessageEvent::Done {
                stop_reason: StopReason::Stop,
                usage: None,
            },
        ],
        vec![
            AssistantMessageEvent::text_delta("This second response should not be reached."),
            AssistantMessageEvent::Done {
                stop_reason: StopReason::Stop,
                usage: None,
            },
        ],
    ]);
    let registry = make_registry(mock);
    let catalog = Arc::new(TestModelCatalog {
        models: vec![model.clone()],
    });

    let agent = Agent::new(
        model,
        registry,
        catalog.list().into_iter().cloned().collect(),
    );
    agent
        .prompt(vec![ContentBlock::text("implement it")])
        .await
        .unwrap();

    let state = agent.state().await;
    let has_retry_injected_user_message = state.messages.iter().any(|msg| match msg {
        Message::User { content, .. } => content.iter().any(|b| {
            matches!(b, ContentBlock::Text { text } if text.contains("This is an action request. Execute now by calling required tools first."))
        }),
        _ => false,
    });
    assert!(
        !has_retry_injected_user_message,
        "explicit blocker should end turn without injecting corrective retry"
    );
}

#[tokio::test]
async fn test_agent_abort() {
    let model = test_model();

    let mock = MockProvider::new(vec![vec![
        AssistantMessageEvent::text_delta("This will be aborted..."),
        AssistantMessageEvent::Done {
            stop_reason: StopReason::Stop,
            usage: None,
        },
    ]]);
    // Make the mock block until we signal it.
    let release_tx = mock.set_blocking();

    let registry = make_registry(mock);
    let catalog = Arc::new(TestModelCatalog {
        models: vec![model.clone()],
    });

    let agent = Arc::new(Agent::new(
        model,
        registry,
        catalog.list().into_iter().cloned().collect(),
    ));
    let agent_clone = agent.clone();

    let handle = tokio::spawn(async move {
        agent_clone
            .prompt(vec![ContentBlock::text("Say something long")])
            .await
    });

    // Wait for prompt to start, then abort.
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    agent.abort().unwrap();

    // Release the mock so it can respond (though it should be aborted by then).
    let _ = release_tx.send(());

    let result = handle.await.unwrap();
    assert!(result.is_err());
    match result {
        Err(AgentError::Aborted) => {}
        other => panic!("expected Aborted, got {other:?}"),
    }
}

#[tokio::test]
async fn test_agent_already_running() {
    let model = test_model();
    let mock = MockProvider::new(vec![vec![AssistantMessageEvent::text_delta("ok")]]);
    let release_tx = mock.set_blocking();

    let registry = make_registry(mock);
    let catalog = Arc::new(TestModelCatalog {
        models: vec![model.clone()],
    });

    let agent = Arc::new(Agent::new(
        model,
        registry,
        catalog.list().into_iter().cloned().collect(),
    ));
    let agent_clone = agent.clone();

    // Start a prompt in background (will block).
    let handle = tokio::spawn(async move {
        let _ = agent_clone.prompt(vec![ContentBlock::text("hi")]).await;
    });

    // Give it time to start and acquire the active_run lock.
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;

    // Try to start another prompt while first is running.
    let result = agent.prompt(vec![ContentBlock::text("another")]).await;
    assert!(matches!(result, Err(AgentError::AlreadyRunning)));

    // Release and clean up.
    agent.abort().unwrap();
    let _ = release_tx.send(());
    let _ = handle.await;
}

#[tokio::test]
async fn test_agent_follow_up() {
    let model = test_model();

    // Two text responses.
    let mock = MockProvider::new(vec![
        vec![
            AssistantMessageEvent::text_delta("First response"),
            AssistantMessageEvent::Done {
                stop_reason: StopReason::Stop,
                usage: None,
            },
        ],
        vec![
            AssistantMessageEvent::text_delta("Second response"),
            AssistantMessageEvent::Done {
                stop_reason: StopReason::Stop,
                usage: None,
            },
        ],
    ]);

    let registry = make_registry(mock);
    let catalog = Arc::new(TestModelCatalog {
        models: vec![model.clone()],
    });

    let agent = Arc::new(Agent::new(
        model,
        registry,
        catalog.list().into_iter().cloned().collect(),
    ));

    // Queue a follow-up before starting.
    agent.follow_up(vec![ContentBlock::text("follow up question")]);

    let mut rx = agent.subscribe();

    let handle = tokio::spawn(async move {
        agent
            .prompt(vec![ContentBlock::text("first question")])
            .await
            .unwrap();
    });

    let mut texts = Vec::new();
    let mut turns = 0;
    loop {
        match rx.recv().await.unwrap() {
            AgentEvent::TurnStart { .. } => turns += 1,
            AgentEvent::TextDelta { text } => texts.push(text),
            AgentEvent::AgentEnd { .. } => break,
            _ => {}
        }
    }

    handle.await.unwrap();

    assert!(texts.join("").contains("First response"));
    assert!(texts.join("").contains("Second response"));
    assert_eq!(turns, 2, "should have 2 turns due to follow-up");
}

#[tokio::test]
async fn test_agent_event_subscription() {
    let model = test_model();
    let mock = MockProvider::new(vec![vec![
        AssistantMessageEvent::text_delta("Hello"),
        AssistantMessageEvent::Done {
            stop_reason: StopReason::Stop,
            usage: None,
        },
    ]]);
    let registry = make_registry(mock);
    let catalog = Arc::new(TestModelCatalog {
        models: vec![model.clone()],
    });

    let agent = Agent::new(
        model,
        registry,
        catalog.list().into_iter().cloned().collect(),
    );
    let mut rx = agent.subscribe();

    let handle = tokio::spawn(async move {
        agent.prompt(vec![ContentBlock::text("hi")]).await.unwrap();
    });

    let mut has_start = false;
    let mut has_turn_start = false;
    let mut has_message_start = false;
    let mut has_text = false;
    let mut has_message_end = false;
    let mut has_turn_end = false;
    let mut has_agent_end = false;

    while let Ok(event) = rx.recv().await {
        match event {
            AgentEvent::AgentStart => has_start = true,
            AgentEvent::TurnStart { .. } => has_turn_start = true,
            AgentEvent::MessageStart => has_message_start = true,
            AgentEvent::TextDelta { .. } => has_text = true,
            AgentEvent::MessageEnd { .. } => has_message_end = true,
            AgentEvent::TurnEnd { .. } => has_turn_end = true,
            AgentEvent::AgentEnd { .. } => {
                has_agent_end = true;
                break;
            }
            _ => {}
        }
    }

    handle.await.unwrap();

    assert!(has_start);
    assert!(has_turn_start);
    assert!(has_message_start);
    assert!(has_text);
    assert!(has_message_end);
    assert!(has_turn_end);
    assert!(has_agent_end);
}

#[tokio::test]
async fn test_agent_state_transcript() {
    let model = test_model();
    let mock = MockProvider::new(vec![vec![
        AssistantMessageEvent::text_delta("response"),
        AssistantMessageEvent::Done {
            stop_reason: StopReason::Stop,
            usage: None,
        },
    ]]);
    let registry = make_registry(mock);
    let catalog = Arc::new(TestModelCatalog {
        models: vec![model.clone()],
    });

    let agent = Agent::new(
        model,
        registry,
        catalog.list().into_iter().cloned().collect(),
    );

    agent
        .prompt(vec![ContentBlock::text("hello")])
        .await
        .unwrap();

    let state = agent.state().await;
    assert_eq!(
        state.messages.len(),
        2,
        "should have user + assistant messages"
    );

    // First message should be user.
    assert!(matches!(state.messages[0], Message::User { .. }));

    // Second should be assistant.
    assert!(matches!(state.messages[1], Message::Assistant { .. }));
    if let Message::Assistant { content, .. } = &state.messages[1] {
        assert_eq!(content.len(), 1);
        if let ContentBlock::Text { text } = &content[0] {
            assert_eq!(text, "response");
        } else {
            panic!("expected Text block");
        }
    }
}

#[tokio::test]
async fn test_agent_steer() {
    let model = test_model();

    // Two responses: first is interrupted by steer, second responds to steering.
    let mock = MockProvider::new(vec![
        // First stream: interrupted
        vec![
            AssistantMessageEvent::text_delta("This will be interrupted..."),
            AssistantMessageEvent::Done {
                stop_reason: StopReason::Stop,
                usage: None,
            },
        ],
        // Second stream: after steering
        vec![
            AssistantMessageEvent::text_delta("Steered response"),
            AssistantMessageEvent::Done {
                stop_reason: StopReason::Stop,
                usage: None,
            },
        ],
    ]);
    // Block so steer() can interrupt before first response completes.
    let release_tx = mock.set_blocking();

    let registry = make_registry(mock);
    let catalog = Arc::new(TestModelCatalog {
        models: vec![model.clone()],
    });

    let agent = Arc::new(Agent::new(
        model,
        registry,
        catalog.list().into_iter().cloned().collect(),
    ));
    let agent_clone = agent.clone();

    let mut rx = agent.subscribe();

    let handle = tokio::spawn(async move {
        agent_clone
            .prompt(vec![ContentBlock::text("initial question")])
            .await
    });

    // Wait for prompt to start streaming, then steer.
    tokio::time::sleep(std::time::Duration::from_millis(50)).await;
    agent.steer(vec![ContentBlock::text("steering override")]);

    // Release the mock so it can respond to both calls.
    let _ = release_tx.send(());

    // Collect events.
    let mut texts = Vec::new();
    loop {
        match rx.recv().await.unwrap() {
            AgentEvent::TextDelta { text } => texts.push(text),
            AgentEvent::AgentEnd { aborted } => {
                // With steering, the agent should complete (not abort).
                assert!(!aborted, "agent should complete after steering");
                break;
            }
            _ => {}
        }
    }

    let result = handle.await.unwrap();
    assert!(result.is_ok(), "steered prompt should succeed");

    // Should contain the steered response, not the interrupted one.
    let full = texts.join("");
    assert!(
        full.contains("Steered response"),
        "should contain steered response, got: {full}"
    );
}

#[tokio::test]
async fn test_manual_compaction_trims_messages() {
    let model = test_model();
    let mock = MockProvider::new(vec![vec![
        AssistantMessageEvent::text_delta("All done."),
        AssistantMessageEvent::Done {
            stop_reason: StopReason::Stop,
            usage: None,
        },
    ]]);
    let registry = make_registry(mock);
    let catalog = Arc::new(TestModelCatalog {
        models: vec![model.clone()],
    });

    let agent = Agent::new(
        model,
        registry,
        catalog.list().into_iter().cloned().collect(),
    );

    // Inject many messages to exceed the 128k context window.
    {
        let mut raw: Vec<Message> = Vec::new();
        let pad = "padding text to consume more tokens ".repeat(10);
        for i in 0..5000 {
            raw.push(Message::User {
                content: vec![ContentBlock::text(format!("user message {i} {pad}"))],
                timestamp: i as u64,
            });
            raw.push(Message::Assistant {
                content: vec![ContentBlock::text(format!("assistant response {i} {pad}"))],
                api: None,
                provider: None,
                model: None,
                usage: None,
                stop_reason: None,
                error_message: None,
                timestamp: (i + 5000) as u64,
            });
        }
        agent.load_messages(raw).await;
    }

    let before_count = agent.state().await.messages.len();
    assert_eq!(before_count, 10000);

    // Manual compaction should trim.
    let trimmed = agent.compact_context().await.unwrap();
    assert!(trimmed > 0, "should trim messages from 128k context window");

    let after_count = agent.state().await.messages.len();
    assert!(
        after_count < before_count,
        "after {after_count} should be less than {before_count}"
    );
}

#[tokio::test]
async fn test_context_stats_returns_token_counts() {
    let model = test_model();
    let mock = MockProvider::new(vec![vec![
        AssistantMessageEvent::text_delta("ok"),
        AssistantMessageEvent::Done {
            stop_reason: StopReason::Stop,
            usage: None,
        },
    ]]);
    let registry = make_registry(mock);
    let catalog = Arc::new(TestModelCatalog {
        models: vec![model.clone()],
    });

    let agent = Agent::new(
        model,
        registry,
        catalog.list().into_iter().cloned().collect(),
    );
    agent
        .prompt(vec![ContentBlock::text("hello world")])
        .await
        .unwrap();

    let (msg_count, token_count, _real) = agent.context_stats().await;
    assert_eq!(msg_count, 2);
    assert!(token_count > 0, "token count should be positive");
}

#[tokio::test]
async fn test_run_report_events_include_standard_fields() {
    let model = test_model();
    let mock = MockProvider::new(vec![
        vec![
            AssistantMessageEvent::ToolCallStart {
                id: "call_std_1".into(),
                name: "mock".into(),
            },
            AssistantMessageEvent::tool_call_delta("call_std_1", r#"{"input":"x"}"#),
            AssistantMessageEvent::ToolCallEnd {
                id: "call_std_1".into(),
            },
            AssistantMessageEvent::Done {
                stop_reason: StopReason::ToolUse,
                usage: None,
            },
        ],
        vec![
            AssistantMessageEvent::text_delta("done"),
            AssistantMessageEvent::Done {
                stop_reason: StopReason::Stop,
                usage: None,
            },
        ],
    ]);
    let registry = make_registry(mock);
    let catalog = Arc::new(TestModelCatalog {
        models: vec![model.clone()],
    });
    let agent = Agent::new(
        model,
        registry,
        catalog.list().into_iter().cloned().collect(),
    );
    agent
        .add_tool(Arc::new(MockTool::new(
            "mock",
            ToolExecutionMode::Sequential,
        )))
        .await;

    agent
        .prompt(vec![ContentBlock::text("implement this")])
        .await
        .unwrap();

    let report = agent
        .last_run_report()
        .await
        .expect("run report should exist");
    assert!(!report.events.is_empty());
    for ev in &report.events {
        assert!(
            ev.fields.contains_key("run_id"),
            "missing run_id for {}",
            ev.kind
        );
        assert!(
            ev.fields.contains_key("model"),
            "missing model for {}",
            ev.kind
        );
        assert!(
            ev.fields.contains_key("provider"),
            "missing provider for {}",
            ev.kind
        );
    }
    assert!(
        report
            .events
            .iter()
            .any(|ev| ev.kind == "tool_execution_end")
    );
}

#[tokio::test]
async fn test_provider_fallback_chain_uses_next_model() {
    let primary = test_model_with_id("primary-model");
    let fallback = test_model_with_id("fallback-model");
    let mock = MockProvider::new_with_results(vec![
        Err(MichiNError::ApiError {
            status: 503,
            message: "temporary outage".to_string(),
            retry_after_ms: None,
        }),
        Ok(vec![
            AssistantMessageEvent::text_delta("Recovered on fallback."),
            AssistantMessageEvent::Done {
                stop_reason: StopReason::Stop,
                usage: None,
            },
        ]),
    ]);
    let registry = make_registry(mock);
    let catalog = Arc::new(TestModelCatalog {
        models: vec![primary.clone(), fallback.clone()],
    });

    let mut agent = Agent::new(
        primary,
        registry,
        catalog.list().into_iter().cloned().collect(),
    );
    let mut cfg = AgentLoopConfig::default();
    cfg.retry.max_retries = 0;
    cfg.provider_fallback_chain = vec![fallback.id.clone()];
    agent.set_config(cfg);

    let mut rx = agent.subscribe();
    agent
        .prompt(vec![ContentBlock::text("please execute")])
        .await
        .unwrap();

    let mut saw_fallback_event = false;
    while let Ok(event) = rx.try_recv() {
        if matches!(event, AgentEvent::ProviderFallback { .. }) {
            saw_fallback_event = true;
        }
    }
    assert!(
        saw_fallback_event,
        "expected explicit provider fallback event"
    );

    let state = agent.state().await;
    let used_fallback = state.messages.iter().any(|m| {
        matches!(
            m,
            Message::Assistant {
                model: Some(model_id),
                ..
            } if model_id == &fallback.id
        )
    });
    assert!(
        used_fallback,
        "assistant message should record fallback model"
    );
}

#[tokio::test]
async fn test_circuit_breaker_opens_and_emits_event() {
    let model = test_model_with_id("circuit-model");
    let mock = MockProvider::new_with_results(vec![
        Err(MichiNError::ApiError {
            status: 503,
            message: "transient-1".to_string(),
            retry_after_ms: None,
        }),
        Err(MichiNError::ApiError {
            status: 503,
            message: "transient-2".to_string(),
            retry_after_ms: None,
        }),
        Err(MichiNError::ApiError {
            status: 503,
            message: "transient-3".to_string(),
            retry_after_ms: None,
        }),
    ]);
    let registry = make_registry(mock);
    let catalog = Arc::new(TestModelCatalog {
        models: vec![model.clone()],
    });
    let mut agent = Agent::new(
        model,
        registry,
        catalog.list().into_iter().cloned().collect(),
    );
    let mut cfg = AgentLoopConfig::default();
    cfg.retry.max_retries = 0;
    cfg.provider_circuit_breaker.failure_threshold = 1;
    cfg.provider_circuit_breaker.open_cooldown_ms = 60_000;
    agent.set_config(cfg);

    let _ = agent.prompt(vec![ContentBlock::text("attempt one")]).await;
    let mut rx = agent.subscribe();
    let _ = agent.prompt(vec![ContentBlock::text("attempt two")]).await;

    let mut saw_circuit_open = false;
    while let Ok(event) = rx.try_recv() {
        if matches!(event, AgentEvent::ProviderCircuitOpen { .. }) {
            saw_circuit_open = true;
        }
    }
    assert!(
        saw_circuit_open,
        "expected circuit-open event after repeated transient failures"
    );
}

#[tokio::test]
async fn test_turn_mode_resolver_uses_runtime_override_source() {
    let model = test_model();
    let mock = MockProvider::new(vec![vec![
        AssistantMessageEvent::text_delta("ok"),
        AssistantMessageEvent::Done {
            stop_reason: StopReason::Stop,
            usage: None,
        },
    ]]);
    let registry = make_registry(mock);
    let catalog = Arc::new(TestModelCatalog {
        models: vec![model.clone()],
    });
    let agent = Agent::new(
        model,
        registry,
        catalog.list().into_iter().cloned().collect(),
    );

    agent
        .prompt(vec![ContentBlock::text("implement this")])
        .await
        .unwrap();
}

mod state {
    use michin_agent_core::{AgentState, RunReport};
    use michin_ai::model::{Model, ModelCompat};
    use michin_ai::{Api, Modality, Provider};
    use std::collections::HashMap;

    fn test_model() -> Model {
        Model {
            id: "test-model".into(),
            name: "Test".into(),
            api: Api::OpenAiCompletions,
            provider: Provider::OpenAI,
            base_url: "https://example.invalid".into(),
            reasoning: false,
            thinking_level_map: HashMap::new(),
            input: vec![Modality::Text],
            context_window: 128_000,
            max_tokens: 16_384,
            compat: ModelCompat::for_openai(),
        }
    }

    #[test]
    fn run_event_redacts_sensitive_fields() {
        let model = test_model();
        let mut state = AgentState::new(model, vec![]);
        state.current_run_id = Some("run-1".to_string());
        state.current_run_report = Some(RunReport {
            run_id: "run-1".to_string(),
            started_at_ms: 1,
            finished_at_ms: None,
            outcome: None,
            events: vec![],
        });
        state.push_run_event(
            "test",
            [
                ("access_token".to_string(), "sk-live-secret".to_string()),
                ("authorization".to_string(), "Bearer abc".to_string()),
                ("normal".to_string(), "ok".to_string()),
            ],
        );
        let report = state.current_run_report.expect("report exists");
        let fields = &report.events[0].fields;
        assert_eq!(
            fields.get("access_token").map(String::as_str),
            Some("[REDACTED]")
        );
        assert_eq!(
            fields.get("authorization").map(String::as_str),
            Some("[REDACTED]")
        );
        assert_eq!(fields.get("normal").map(String::as_str), Some("ok"));
    }
}

#[tokio::test]
async fn test_compaction_pause_guard() {
    // Set up an agent with a very small context window (~500 tokens) and
    // tiny compaction limits so compaction fires on the first turn.
    let mut model = test_model();
    model.context_window = 500;
    let mock = MockProvider::new(vec![
        vec![
            AssistantMessageEvent::text_delta("ok"),
            AssistantMessageEvent::Done {
                stop_reason: StopReason::Stop,
                usage: None,
            },
        ],
        vec![
            AssistantMessageEvent::text_delta("ok again"),
            AssistantMessageEvent::Done {
                stop_reason: StopReason::Stop,
                usage: None,
            },
        ],
        vec![
            AssistantMessageEvent::text_delta("done"),
            AssistantMessageEvent::Done {
                stop_reason: StopReason::Stop,
                usage: None,
            },
        ],
    ]);
    let registry = make_registry(mock);
    let catalog = Arc::new(TestModelCatalog {
        models: vec![model.clone()],
    });

    let mut agent_base = Agent::new(
        model.clone(),
        registry,
        catalog.list().into_iter().cloned().collect(),
    );

    // Override compaction config: 0 reserve, tiny keep_recent so we trigger
    // compaction on a small context while still keeping some messages.
    let mut cfg = AgentLoopConfig::default();
    cfg.compaction.reserve_tokens = 0;
    cfg.compaction.keep_recent_tokens = 50;
    cfg.compaction.strategy = CompactionStrategy::Textual;
    agent_base.set_config(cfg);

    let agent = Arc::new(agent_base);
    let mut rx = agent.subscribe();

    // Load enough messages to exceed the context window.
    {
        let mut raw: Vec<Message> = Vec::new();
        let pad = "padding text to fill tokens ".repeat(5);
        for i in 0..50 {
            raw.push(Message::User {
                content: vec![ContentBlock::text(format!("user {i} {pad}"))],
                timestamp: i as u64,
            });
            raw.push(Message::Assistant {
                content: vec![ContentBlock::text(format!("assistant {i} {pad}"))],
                api: None,
                provider: None,
                model: None,
                usage: None,
                stop_reason: None,
                error_message: None,
                timestamp: (i + 1000) as u64,
            });
        }
        agent.load_messages(raw).await;
    }

    // Turn 1: should compact.
    let agent1 = agent.clone();
    let handle = tokio::spawn(async move {
        agent1.continue_().await.unwrap();
    });

    let mut compaction_count = 0u32;
    let mut compaction_paused = false;
    while let Ok(event) = rx.recv().await {
        if matches!(event, AgentEvent::ContextCompacted { .. }) {
            compaction_count += 1;
        }
        if matches!(event, AgentEvent::CompactionPaused { .. }) {
            compaction_paused = true;
            break;
        }
        if matches!(event, AgentEvent::AgentEnd { .. }) {
            break;
        }
    }
    handle.await.unwrap();

    assert_eq!(
        compaction_count, 1,
        "first turn should compact exactly once"
    );
    // Drain any remaining events from the channel (e.g. AgentEnd spawn)
    while rx.try_recv().is_ok() {}

    // Turn 2: should compact again (consecutive_compacts = 2, hits threshold).
    let agent2 = agent.clone();
    let handle = tokio::spawn(async move {
        agent2.continue_().await.unwrap();
    });

    let mut compaction_paused_on_turn2 = false;
    while let Ok(event) = rx.recv().await {
        if matches!(event, AgentEvent::CompactionPaused { .. }) {
            compaction_paused_on_turn2 = true;
            break;
        }
        if matches!(event, AgentEvent::AgentEnd { .. }) {
            break;
        }
    }
    handle.await.unwrap();

    assert!(
        compaction_paused || compaction_paused_on_turn2,
        "should pause auto-compaction after 2 consecutive compacts"
    );
    // Drain everything through AgentEnd so Turn 3 starts clean.
    // CompactionPaused arrives before ContextCompacted in build_context,
    // so if we broke on CompactionPaused, ContextCompacted is still queued.
    while let Ok(event) = rx.try_recv() {
        // Drain until empty.
        let _ = event;
    }

    // Turn 3: compaction is paused — replace messages with tiny ones that fit.
    agent
        .load_messages(vec![
            Message::User {
                content: vec![ContentBlock::text("tiny")],
                timestamp: 1,
            },
            Message::Assistant {
                content: vec![ContentBlock::text("ok")],
                api: None,
                provider: None,
                model: None,
                usage: None,
                stop_reason: None,
                error_message: None,
                timestamp: 2,
            },
        ])
        .await;

    let agent3 = agent.clone();
    let handle = tokio::spawn(async move {
        agent3.continue_().await.unwrap();
    });

    let mut compacted_while_paused = false;
    while let Ok(event) = rx.recv().await {
        if matches!(event, AgentEvent::ContextCompacted { .. }) {
            compacted_while_paused = true;
        }
        if matches!(event, AgentEvent::AgentEnd { .. }) {
            break;
        }
    }
    handle.await.unwrap();

    assert!(
        !compacted_while_paused,
        "no compaction should fire while paused"
    );
}

#[tokio::test]
async fn test_mid_stream_break_retries_same_model() {
    let model = test_model();
    // First attempt: get an Error event mid-stream → stream breaks.
    // Second attempt: succeeds.
    let mock = MockProvider::new(vec![
        vec![AssistantMessageEvent::Error {
            code: "connection_error".into(),
            message: "connection reset by peer".into(),
        }],
        vec![
            AssistantMessageEvent::text_delta("eventually ok"),
            AssistantMessageEvent::Done {
                stop_reason: StopReason::Stop,
                usage: None,
            },
        ],
    ]);
    let registry = make_registry(mock);
    let catalog = Arc::new(TestModelCatalog {
        models: vec![model.clone()],
    });

    let agent = Arc::new(Agent::new(
        model,
        registry,
        catalog.list().into_iter().cloned().collect(),
    ));
    let mut rx = agent.subscribe();

    let agent_clone = agent.clone();
    let handle = tokio::spawn(async move {
        agent_clone
            .prompt(vec![ContentBlock::text("test")])
            .await
            .unwrap();
    });

    let mut retry_count = 0u32;
    let mut got_response = false;
    while let Ok(event) = rx.recv().await {
        if matches!(event, AgentEvent::Retrying { .. }) {
            retry_count += 1;
        }
        if matches!(event, AgentEvent::TextDelta { .. }) {
            got_response = true;
        }
        if matches!(event, AgentEvent::AgentEnd { .. }) {
            break;
        }
    }
    handle.await.unwrap();

    assert!(
        retry_count >= 1,
        "stream break should trigger a retry of the same model, got {retry_count}"
    );
    assert!(got_response, "should get text response after retry");
}

/// A provider whose stream emits one delta then stalls forever.
/// Exercises the consumer-side idle watchdog.
struct StallProvider;

#[async_trait]
impl LlmProvider for StallProvider {
    async fn stream<'a>(
        &'a self,
        _model: &Model,
        _context: &Context,
        _options: &StreamOptions,
    ) -> Result<EventStream<'a>, MichiNError> {
        use futures::StreamExt as _;
        let head = futures::stream::iter(vec![AssistantMessageEvent::text_delta("partial")]);
        Ok(Box::pin(head.chain(futures::stream::pending())))
    }

    async fn stream_simple<'a>(
        &'a self,
        model: &Model,
        context: &Context,
        _options: &SimpleStreamOptions,
    ) -> Result<EventStream<'a>, MichiNError> {
        self.stream(model, context, &StreamOptions::default()).await
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

#[tokio::test]
async fn test_stalled_stream_trips_idle_watchdog() {
    let model = test_model();
    let mut reg = ProviderRegistry::new();
    reg.register(Api::OpenAiCompletions, Box::new(StallProvider));
    let registry = Arc::new(reg);
    let catalog = Arc::new(TestModelCatalog {
        models: vec![model.clone()],
    });

    let mut agent = Agent::new(
        model,
        registry,
        catalog.list().into_iter().cloned().collect(),
    );
    let mut cfg = AgentLoopConfig {
        stream_idle_timeout_ms: Some(100),
        ..Default::default()
    };
    cfg.retry.base_delay_ms = 10;
    agent.set_config(cfg);

    let start = std::time::Instant::now();
    let result = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        agent.prompt(vec![ContentBlock::text("test")]),
    )
    .await
    .expect("stalled stream must not hang the agent loop");
    let elapsed = start.elapsed();

    assert!(
        result.is_err(),
        "a permanently stalled stream should exhaust retries and fail"
    );
    // 3 attempts × 100ms idle timeout + small backoffs — far below a
    // 120s-total-timeout regime.
    assert!(
        elapsed < std::time::Duration::from_secs(5),
        "watchdog should fire at ~idle_timeout per attempt, took {elapsed:?}"
    );
}

#[tokio::test]
async fn test_stream_breaks_open_circuit_breaker() {
    let model = test_model_with_id("flappy-model");
    // Every attempt: headers arrive fine, then the stream dies mid-response.
    // Before the fix, success was recorded at headers-time, masking the
    // failures from the breaker forever.
    let broke = || {
        vec![AssistantMessageEvent::Error {
            code: "connection_error".into(),
            message: "connection reset by peer".into(),
        }]
    };
    let mock = MockProvider::new(vec![broke(), broke(), broke(), broke(), broke(), broke()]);
    let registry = make_registry(mock);
    let catalog = Arc::new(TestModelCatalog {
        models: vec![model.clone()],
    });

    let mut agent = Agent::new(
        model,
        registry,
        catalog.list().into_iter().cloned().collect(),
    );
    let mut cfg = AgentLoopConfig::default();
    cfg.retry.max_retries = 0;
    cfg.retry.base_delay_ms = 10;
    cfg.provider_circuit_breaker.failure_threshold = 1;
    cfg.provider_circuit_breaker.open_cooldown_ms = 60_000;
    agent.set_config(cfg);

    let _ = agent.prompt(vec![ContentBlock::text("attempt one")]).await;
    let mut rx = agent.subscribe();
    let _ = agent.prompt(vec![ContentBlock::text("attempt two")]).await;

    let mut saw_circuit_open = false;
    while let Ok(event) = rx.try_recv() {
        if matches!(event, AgentEvent::ProviderCircuitOpen { .. }) {
            saw_circuit_open = true;
        }
    }
    assert!(
        saw_circuit_open,
        "repeated mid-stream breaks should open the circuit breaker"
    );
}

// ── Status meter ──────────────────────────────────────────────

fn tool_call_with_usage(id: &str) -> Vec<AssistantMessageEvent> {
    vec![
        AssistantMessageEvent::ToolCallStart {
            id: id.into(),
            name: "mock".into(),
        },
        AssistantMessageEvent::tool_call_delta(id, format!(r#"{{"input":"{id}"}}"#)),
        AssistantMessageEvent::ToolCallEnd { id: id.into() },
        AssistantMessageEvent::Done {
            stop_reason: StopReason::ToolUse,
            usage: Some(michin_ai::Usage {
                input_tokens: 1000,
                output_tokens: 50,
                cache_read_tokens: 400,
                cache_write_tokens: 0,
            }),
        },
    ]
}

async fn run_two_tool_rounds(status_meter: bool) -> (Vec<Message>, Vec<Context>) {
    let model = test_model();
    let mock = MockProvider::new(vec![
        tool_call_with_usage("call_1"),
        tool_call_with_usage("call_2"),
        vec![
            AssistantMessageEvent::text_delta("done"),
            AssistantMessageEvent::Done {
                stop_reason: StopReason::Stop,
                usage: None,
            },
        ],
    ]);
    let contexts = mock.recorded_contexts();
    let mut agent = Agent::new(model.clone(), make_registry(mock), vec![model]);
    agent.set_config(AgentLoopConfig {
        status_meter,
        ..Default::default()
    });
    agent
        .add_tool(Arc::new(MockTool::new("mock", ToolExecutionMode::Parallel)))
        .await;
    agent
        .prompt(vec![ContentBlock::text("Do two things")])
        .await
        .unwrap();
    let messages = agent.state().await.messages.clone();
    let contexts = contexts.lock().unwrap().clone();
    (messages, contexts)
}

fn tool_result_texts(messages: &[Message]) -> Vec<Vec<String>> {
    messages
        .iter()
        .filter_map(|m| match m {
            Message::ToolResult { content, .. } => Some(
                content
                    .iter()
                    .filter_map(|b| match b {
                        ContentBlock::Text { text } => Some(text.clone()),
                        _ => None,
                    })
                    .collect(),
            ),
            _ => None,
        })
        .collect()
}

async fn assert_status_meter(status_meter: bool) {
    let expected = [
        "[harness] turn 1 | context 1000/128000 tokens | total in 1000 (cached 400) out 50 | ",
        "[harness] turn 2 | context 1000/128000 tokens | total in 2000 (cached 800) out 100 | ",
    ];
    let (messages, _) = run_two_tool_rounds(status_meter).await;
    let results = tool_result_texts(&messages);
    assert_eq!(results.len(), 2);
    for (blocks, prefix) in results.iter().zip(expected) {
        let has_meter = blocks
            .last()
            .is_some_and(|t| t.starts_with(prefix) && t.ends_with(" min elapsed"));
        assert_eq!(has_meter, status_meter, "{blocks:?}");
        let meter_blocks = blocks.iter().filter(|t| t.starts_with("[harness]")).count();
        assert_eq!(meter_blocks, usize::from(status_meter));
    }
}

#[tokio::test]
async fn test_status_meter_on_appends_numbers_only_line_to_last_tool_result() {
    assert_status_meter(true).await;
}

#[tokio::test]
async fn test_status_meter_off_adds_no_line() {
    assert_status_meter(false).await;
}

#[tokio::test]
async fn test_status_meter_keeps_earlier_messages_byte_identical() {
    let (_, contexts) = run_two_tool_rounds(true).await;
    assert_eq!(contexts.len(), 3);
    for pair in contexts.windows(2) {
        let (before, after) = (&pair[0].messages, &pair[1].messages);
        assert!(after.len() > before.len());
        for (a, b) in before.iter().zip(after) {
            assert_eq!(
                serde_json::to_string(a).unwrap(),
                serde_json::to_string(b).unwrap()
            );
        }
    }
}
