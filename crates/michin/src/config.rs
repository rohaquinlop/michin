//! Configuration and auth storage for michin.

use std::collections::HashMap;
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct MichiNConfig {
    #[serde(default)]
    pub model: ModelDefaults,

    #[serde(default)]
    pub thinking: ThinkingDefaults,

    #[serde(default)]
    pub auth: AuthConfig,

    /// Working directory override.
    #[serde(default)]
    pub working_dir: Option<PathBuf>,

    /// "default" or "monokai".
    #[serde(default)]
    pub theme: Option<String>,

    #[serde(default)]
    pub compaction: CompactionSettings,

    #[serde(default)]
    pub retry: RetrySettings,

    #[serde(default)]
    pub provider: ProviderSettings,

    #[serde(default)]
    pub agent: AgentSettings,

    #[serde(default)]
    pub bash: BashSettings,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ModelDefaults {
    pub default: Option<String>,

    #[serde(default)]
    pub providers: HashMap<String, String>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct ThinkingDefaults {
    /// off, low, medium, high, xhigh.
    pub default: Option<String>,
}

/// Compaction settings.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CompactionSettings {
    #[serde(default = "default_true")]
    pub enabled: bool,
    /// Tokens reserved for model response.
    #[serde(default = "default_reserve_tokens")]
    pub reserve_tokens: u32,
    /// Tokens of recent conversation to preserve.
    #[serde(default = "default_keep_recent_tokens")]
    pub keep_recent_tokens: u32,
    /// Strategy to preserve trimmed context.
    #[serde(default)]
    pub strategy: CompactionStrategySetting,
    /// Backward-compat toggle; overrides strategy if set.
    #[serde(default)]
    pub summarize_with_llm: Option<bool>,
    /// Max output tokens for compaction summaries.
    #[serde(default = "default_summary_max_tokens")]
    pub summary_max_tokens: u32,
    /// Consecutive compactions before auto-pausing. Set high to disable.
    #[serde(default = "default_auto_pause_threshold")]
    pub auto_pause_threshold: u32,
    /// Minimum token savings required before compaction fires.
    #[serde(default = "default_min_economic_savings_tokens")]
    pub min_economic_savings_tokens: u32,
    /// Token budget for truncating oversized tool results at turn end.
    #[serde(default = "default_tool_result_cap_tokens")]
    pub tool_result_cap_tokens: u32,
}

fn default_auto_pause_threshold() -> u32 {
    2
}

impl Default for CompactionSettings {
    fn default() -> Self {
        Self {
            enabled: true,
            reserve_tokens: 4096,
            keep_recent_tokens: 20_000,
            strategy: CompactionStrategySetting::Llm,
            summarize_with_llm: None,
            summary_max_tokens: 512,
            auto_pause_threshold: 2,
            min_economic_savings_tokens: 2000,
            tool_result_cap_tokens: 3000,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(rename_all = "snake_case")]
pub enum CompactionStrategySetting {
    None,
    Textual,
    #[default]
    Llm,
}

/// Retry settings loaded from config.toml.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct RetrySettings {
    /// Maximum retry attempts (0 = no retry).
    #[serde(default = "default_max_retries")]
    pub max_retries: u32,
    /// Base delay in milliseconds before first retry.
    #[serde(default = "default_base_delay")]
    pub base_delay_ms: u64,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderSettings {
    /// Request timeout in milliseconds.
    #[serde(default = "default_timeout_ms")]
    pub timeout_ms: u64,
    /// Max gap between stream events once a response is streaming.
    #[serde(default = "default_stream_idle_timeout_ms")]
    pub stream_idle_timeout_ms: u64,
}

impl Default for ProviderSettings {
    fn default() -> Self {
        Self {
            timeout_ms: default_timeout_ms(),
            stream_idle_timeout_ms: default_stream_idle_timeout_ms(),
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct AgentSettings {
    /// Repeating rounds in a row before the turn stops. A round repeats when its
    /// tool-call set appeared in the last `max_same_tool_call_repeats` rounds. `0`
    /// disables the guard.
    #[serde(default = "default_max_same_tool_call_repeats")]
    pub max_same_tool_call_repeats: u32,
    /// Rounds per turn before the turn stops. Every model call is a round, including
    /// empty-response retries and replays. Unset: no cap, except print mode and RPC use
    /// `DEFAULT_UNATTENDED_MAX_TOOL_ROUNDS`. `0` disables the cap.
    #[serde(default)]
    pub max_tool_rounds: Option<u32>,
    /// Wall-clock ms per turn, checked between rounds. Unset or `0`: no limit in any mode.
    #[serde(default)]
    pub max_turn_ms: Option<u64>,
    /// Warn if tool stalls this long.
    #[serde(default = "default_tool_stall_warning_ms")]
    pub tool_stall_warning_ms: u64,
    /// Optional fallback model IDs in preference order.
    #[serde(default)]
    pub provider_fallback_chain: Vec<String>,
    /// Circuit breaker failure threshold.
    #[serde(default = "default_provider_failure_threshold")]
    pub provider_failure_threshold: u32,
    /// Circuit breaker open cooldown.
    #[serde(default = "default_provider_open_cooldown_ms")]
    pub provider_open_cooldown_ms: u64,
    /// Block destructive commands (rm -rf, force push, etc.).
    #[serde(default = "default_true")]
    pub command_policy_strict: bool,
    /// Append a numbers-only `[harness]` usage line to each round's last tool result.
    #[serde(default = "default_true")]
    pub status_meter: bool,
}

impl Default for AgentSettings {
    fn default() -> Self {
        Self {
            max_same_tool_call_repeats: default_max_same_tool_call_repeats(),
            max_tool_rounds: None,
            max_turn_ms: None,
            tool_stall_warning_ms: default_tool_stall_warning_ms(),
            provider_fallback_chain: Vec::new(),
            provider_failure_threshold: default_provider_failure_threshold(),
            provider_open_cooldown_ms: default_provider_open_cooldown_ms(),
            command_policy_strict: true,
            status_meter: true,
        }
    }
}

/// Bash tool timeout policy. `0` disables the corresponding limit.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BashSettings {
    /// Default wall-clock timeout in ms when the model omits `timeout_ms`.
    #[serde(default = "default_bash_exec_timeout_ms")]
    pub exec_timeout_ms: u64,
    /// Upper bound for a model-requested per-call `timeout_ms`.
    #[serde(default = "default_bash_exec_timeout_max_ms")]
    pub exec_timeout_max_ms: u64,
    /// Kill a command after this long with no output (hang detector).
    #[serde(default = "default_bash_idle_timeout_ms")]
    pub idle_timeout_ms: u64,
}

impl Default for BashSettings {
    fn default() -> Self {
        Self {
            exec_timeout_ms: default_bash_exec_timeout_ms(),
            exec_timeout_max_ms: default_bash_exec_timeout_max_ms(),
            idle_timeout_ms: default_bash_idle_timeout_ms(),
        }
    }
}

impl Default for RetrySettings {
    fn default() -> Self {
        Self {
            max_retries: 2,
            base_delay_ms: 1000,
        }
    }
}

fn default_true() -> bool {
    true
}
fn default_reserve_tokens() -> u32 {
    4096
}
fn default_keep_recent_tokens() -> u32 {
    20_000
}
fn default_summary_max_tokens() -> u32 {
    512
}
fn default_min_economic_savings_tokens() -> u32 {
    2000
}
fn default_tool_result_cap_tokens() -> u32 {
    3000
}
fn default_max_retries() -> u32 {
    2
}
fn default_base_delay() -> u64 {
    1000
}
fn default_timeout_ms() -> u64 {
    120_000
}
fn default_max_same_tool_call_repeats() -> u32 {
    6
}
fn default_tool_stall_warning_ms() -> u64 {
    8_000
}
fn default_provider_failure_threshold() -> u32 {
    3
}
fn default_provider_open_cooldown_ms() -> u64 {
    30_000
}
fn default_stream_idle_timeout_ms() -> u64 {
    90_000
}
fn default_bash_exec_timeout_ms() -> u64 {
    300_000
}
fn default_bash_exec_timeout_max_ms() -> u64 {
    3_600_000
}
fn default_bash_idle_timeout_ms() -> u64 {
    180_000
}

/// Provider auth tokens loaded from ~/.michin/auth.json or env vars.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct AuthConfig {
    /// API key token entries.
    #[serde(default)]
    pub tokens: Vec<ProviderToken>,

    /// OAuth token entries (subscription providers).
    #[serde(default)]
    pub oauth_tokens: Vec<ProviderOAuthToken>,
}

/// A stored API key / static token.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderToken {
    /// Provider identifier: "openai", "openai-codex", "deepseek", "opencode".
    pub provider: String,

    /// Auth token / API key.
    pub token: String,

    /// Unix timestamp (ms) when this token expires.
    pub expires_at: Option<u64>,

    /// When the token was obtained.
    pub obtained_at: u64,
}

/// A stored OAuth credential (subscription providers like Codex).
#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ProviderOAuthToken {
    /// Provider identifier.
    pub provider: String,

    /// OAuth access token (used as API key).
    pub access_token: String,

    /// OAuth refresh token (used to get new access tokens).
    pub refresh_token: String,

    /// Unix timestamp (ms) when the access token expires.
    pub expires_at: u64,

    /// When the token was obtained / refreshed.
    pub obtained_at: u64,

    /// Optional account identifier (e.g. ChatGPT account ID).
    pub account_id: Option<String>,
}

/// Build a user-friendly error message when no auth token is found.
pub fn auth_error_message(provider: &str) -> String {
    let env_var = provider_env_var(provider);
    format!(
        "no auth token for '{provider}'.\n\
         Set the {env_var} environment variable, or run `michin login {provider}`"
    )
}

/// Map a provider string to its environment variable name.
pub fn provider_env_var(provider: &str) -> &'static str {
    match provider {
        "openai" => "OPENAI_API_KEY",
        "openai-codex" => "OPENAI_CODEX_TOKEN",
        "deepseek" => "DEEPSEEK_API_KEY",
        "opencode" => "OPENCODE_API_KEY",
        "xiaomi" => "MIMO_API_KEY",
        _ => "",
    }
}

impl AuthConfig {
    /// Merge existing on-disk auth with a newer in-memory auth snapshot.
    ///
    /// New entries win for the same provider. Entries for unrelated providers
    /// are preserved so saving one login cannot delete another provider.
    fn merge_with_existing(mut self, existing: AuthConfig) -> Self {
        for token in existing.tokens {
            let replaced_by_token = self.tokens.iter().any(|t| t.provider == token.provider);
            let replaced_by_oauth = self
                .oauth_tokens
                .iter()
                .any(|t| t.provider == token.provider);
            if !replaced_by_token && !replaced_by_oauth {
                self.tokens.push(token);
            }
        }

        for oauth_token in existing.oauth_tokens {
            let replaced_by_oauth = self
                .oauth_tokens
                .iter()
                .any(|t| t.provider == oauth_token.provider);
            let replaced_by_token = self
                .tokens
                .iter()
                .any(|t| t.provider == oauth_token.provider);
            if !replaced_by_oauth && !replaced_by_token {
                self.oauth_tokens.push(oauth_token);
            }
        }

        self
    }

    /// Get a token for a specific provider. Checks stored tokens first,
    /// then OAuth tokens, then environment variables.
    ///
    /// For OAuth tokens, returns the access token even if expired —
    /// callers should use [`AuthConfig::get_token`] for auto-refresh.
    pub fn get_token(&self, provider: &str) -> Option<String> {
        // Check stored API key tokens.
        for entry in &self.tokens {
            if entry.provider == provider {
                if let Some(expiry) = entry.expires_at {
                    let now = now_ms();
                    if now >= expiry {
                        continue;
                    }
                }
                return Some(entry.token.clone());
            }
        }

        // Check OAuth tokens.
        for entry in &self.oauth_tokens {
            if entry.provider == provider {
                return Some(entry.access_token.clone());
            }
        }

        // Check OAuth env var fallback (OPENAI_CODEX_TOKEN for codex).
        if let Some(env_key) = self.get_env_token(provider) {
            return Some(env_key);
        }

        None
    }

    /// Check if any token is configured for a given provider
    /// (including OAuth tokens, even if expired).
    pub fn has_token(&self, provider: &str) -> bool {
        if self.tokens.iter().any(|t| t.provider == provider) {
            return true;
        }
        if self.oauth_tokens.iter().any(|t| t.provider == provider) {
            return true;
        }
        self.get_env_token(provider).is_some()
    }

    /// Update or insert a stored API key token.
    pub fn set_token(&mut self, provider: &str, token: &str, expires_at: Option<u64>) {
        let now = now_ms();
        if let Some(existing) = self.tokens.iter_mut().find(|t| t.provider == provider) {
            existing.token = token.to_string();
            existing.expires_at = expires_at;
            existing.obtained_at = now;
        } else {
            // Also remove any OAuth token for this provider (migrate from OAuth to API key).
            self.oauth_tokens.retain(|t| t.provider != provider);
            self.tokens.push(ProviderToken {
                provider: provider.to_string(),
                token: token.to_string(),
                expires_at,
                obtained_at: now,
            });
        }
    }

    /// Store an OAuth credential (access + refresh token).
    pub fn set_oauth_token(
        &mut self,
        provider: &str,
        access_token: &str,
        refresh_token: &str,
        expires_at: u64,
    ) {
        let now = now_ms();
        if let Some(existing) = self
            .oauth_tokens
            .iter_mut()
            .find(|t| t.provider == provider)
        {
            existing.access_token = access_token.to_string();
            existing.refresh_token = refresh_token.to_string();
            existing.expires_at = expires_at;
            existing.obtained_at = now;
        } else {
            // Remove any static token for this provider.
            self.tokens.retain(|t| t.provider != provider);
            self.oauth_tokens.push(ProviderOAuthToken {
                provider: provider.to_string(),
                access_token: access_token.to_string(),
                refresh_token: refresh_token.to_string(),
                expires_at,
                obtained_at: now,
                account_id: None,
            });
        }
    }

    /// Get an API key with automatic OAuth token refresh if needed.
    ///
    /// Returns the unexpired access token, refreshing via the refresh
    /// token if the current one is expired. For static API keys, returns
    /// the key directly.
    pub async fn get_api_key(&mut self, provider: &str) -> Option<String> {
        // Check static API key tokens first.
        for entry in &self.tokens {
            if entry.provider == provider {
                if let Some(expiry) = entry.expires_at
                    && now_ms() >= expiry
                {
                    continue;
                }
                return Some(entry.token.clone());
            }
        }

        // Check OAuth tokens with auto-refresh.
        if let Some(pos) = self
            .oauth_tokens
            .iter()
            .position(|t| t.provider == provider)
        {
            let is_expired = now_ms() >= self.oauth_tokens[pos].expires_at;
            if is_expired {
                // Attempt refresh.
                let refresh_token = self.oauth_tokens[pos].refresh_token.clone();
                match crate::oauth::codex::refresh_codex_token(&refresh_token).await {
                    Ok(creds) => {
                        self.oauth_tokens[pos].access_token = creds.access_token.clone();
                        self.oauth_tokens[pos].refresh_token = creds.refresh_token;
                        self.oauth_tokens[pos].expires_at = creds.expires_at;
                        self.oauth_tokens[pos].obtained_at = now_ms();
                        // Persist the refreshed token.
                        if let Err(e) = save_auth(self, None).await {
                            tracing::warn!("Failed to save refreshed OAuth token: {e}");
                        }
                        return Some(creds.access_token);
                    }
                    Err(e) => {
                        tracing::warn!("Failed to refresh OAuth token for {provider}: {e}");
                        // Return the expired token anyway — let the caller decide.
                        return Some(self.oauth_tokens[pos].access_token.clone());
                    }
                }
            } else {
                return Some(self.oauth_tokens[pos].access_token.clone());
            }
        }

        // Fall back to env var.
        self.get_env_token(provider)
    }

    /// Check environment variables for a token.
    fn get_env_token(&self, provider: &str) -> Option<String> {
        let env_var = match provider {
            "openai" => "OPENAI_API_KEY",
            "openai-codex" => "OPENAI_CODEX_TOKEN",
            "deepseek" => "DEEPSEEK_API_KEY",
            "opencode" => "OPENCODE_API_KEY",
            "xiaomi" => "MIMO_API_KEY",
            _ => return None,
        };
        std::env::var(env_var).ok()
    }
}

/// Build an AgentLoopConfig from the MichiN toml config.
pub fn to_agent_config(tc: &MichiNConfig) -> michin_agent_core::AgentLoopConfig {
    let strategy = match tc.compaction.summarize_with_llm {
        Some(true) => michin_agent_core::CompactionStrategy::Llm,
        Some(false) => michin_agent_core::CompactionStrategy::Textual,
        None => match tc.compaction.strategy {
            CompactionStrategySetting::None => michin_agent_core::CompactionStrategy::None,
            CompactionStrategySetting::Textual => michin_agent_core::CompactionStrategy::Textual,
            CompactionStrategySetting::Llm => michin_agent_core::CompactionStrategy::Llm,
        },
    };
    let mut provider_timeout_ms = tc.provider.timeout_ms;
    if provider_timeout_ms < 5_000 {
        tracing::warn!("provider_timeout_ms too low; clamping to 5000ms");
        provider_timeout_ms = 5_000;
    }
    let mut stream_idle_timeout_ms = tc.provider.stream_idle_timeout_ms;
    if stream_idle_timeout_ms < 5_000 {
        tracing::warn!("stream_idle_timeout_ms too low; clamping to 5000ms");
        stream_idle_timeout_ms = 5_000;
    }
    let mut provider_failure_threshold = tc.agent.provider_failure_threshold;
    if provider_failure_threshold == 0 {
        tracing::warn!("provider_failure_threshold=0 is invalid; clamping to 1");
        provider_failure_threshold = 1;
    }

    michin_agent_core::AgentLoopConfig {
        max_same_tool_call_repeats: Some(tc.agent.max_same_tool_call_repeats).filter(|&n| n > 0),
        max_tool_rounds: tc.agent.max_tool_rounds.filter(|&n| n > 0),
        max_turn_ms: tc.agent.max_turn_ms.filter(|&n| n > 0),
        compaction: michin_agent_core::CompactionConfig {
            enabled: tc.compaction.enabled,
            reserve_tokens: tc.compaction.reserve_tokens,
            keep_recent_tokens: tc.compaction.keep_recent_tokens,
            strategy,
            summary_max_tokens: tc.compaction.summary_max_tokens,
            auto_pause_threshold: tc.compaction.auto_pause_threshold,
            min_economic_savings_tokens: tc.compaction.min_economic_savings_tokens,
            tool_result_cap_tokens: tc.compaction.tool_result_cap_tokens,
        },
        retry: michin_agent_core::RetryConfig {
            max_retries: tc.retry.max_retries,
            base_delay_ms: tc.retry.base_delay_ms,
        },
        provider_timeout_ms: Some(provider_timeout_ms),
        stream_idle_timeout_ms: Some(stream_idle_timeout_ms),
        tool_watchdog: michin_agent_core::ToolWatchdogConfig {
            stall_warning_ms: tc.agent.tool_stall_warning_ms,
        },
        provider_fallback_chain: tc.agent.provider_fallback_chain.clone(),
        provider_circuit_breaker: michin_agent_core::CircuitBreakerConfig {
            failure_threshold: provider_failure_threshold,
            open_cooldown_ms: tc.agent.provider_open_cooldown_ms,
        },
        command_policy_strict: tc.agent.command_policy_strict,
        status_meter: tc.agent.status_meter,
        ..Default::default()
    }
}

/// Print mode and RPC `prompt` have no user to press Esc and no abort method, so a
/// runaway turn needs a finite default budget. Interactive keeps no default cap
/// (commit 81954df).
pub const DEFAULT_UNATTENDED_MAX_TOOL_ROUNDS: u32 = 500;

/// Build the AgentLoopConfig for print mode and RPC: `to_agent_config` plus the default round budget.
pub fn to_unattended_agent_config(tc: &MichiNConfig) -> michin_agent_core::AgentLoopConfig {
    michin_agent_core::AgentLoopConfig {
        max_tool_rounds: Some(
            tc.agent
                .max_tool_rounds
                .unwrap_or(DEFAULT_UNATTENDED_MAX_TOOL_ROUNDS),
        )
        .filter(|&n| n > 0),
        ..to_agent_config(tc)
    }
}

/// Resolve the bash timeout policy from `[bash]` (`0` disables a limit).
///
/// The idle (no-output) kill is the primary hang detector; the wall-clock
/// default is deliberately generous because bash's stated purpose is builds
/// and test suites, and the model can raise it per-call up to `max_ms`.
pub fn bash_timeouts(tc: &MichiNConfig) -> crate::tools::BashTimeouts {
    let non_zero = |v: u64| if v == 0 { None } else { Some(v) };
    crate::tools::BashTimeouts {
        default_ms: non_zero(tc.bash.exec_timeout_ms),
        max_ms: non_zero(tc.bash.exec_timeout_max_ms)
            .unwrap_or_else(default_bash_exec_timeout_max_ms),
        idle_ms: non_zero(tc.bash.idle_timeout_ms),
    }
}

/// Load or create the full config.
pub async fn load_config(config_path: Option<&Path>) -> Result<MichiNConfig, ConfigError> {
    let path = config_path
        .map(|p| p.to_path_buf())
        .unwrap_or_else(default_config_path);

    if path.exists() {
        let contents = tokio::fs::read_to_string(&path)
            .await
            .map_err(ConfigError::Read)?;
        let mut config: MichiNConfig =
            toml::from_str(&contents).map_err(|e| ConfigError::Parse {
                path: path.display().to_string(),
                error: e.to_string(),
            })?;

        // Load auth from auth.json separately.
        config.auth = load_auth(None).await?;

        Ok(config)
    } else {
        let config = MichiNConfig {
            auth: load_auth(None).await?,
            ..Default::default()
        };
        Ok(config)
    }
}

/// Save config to disk.
pub async fn save_config(
    config: &MichiNConfig,
    config_path: Option<&Path>,
) -> Result<(), ConfigError> {
    let path = config_path
        .map(|p| p.to_path_buf())
        .unwrap_or_else(default_config_path);

    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(ConfigError::Write)?;
    }

    let contents = toml::to_string_pretty(config).map_err(|e| ConfigError::Parse {
        path: path.display().to_string(),
        error: e.to_string(),
    })?;
    tokio::fs::write(&path, contents)
        .await
        .map_err(ConfigError::Write)?;

    Ok(())
}

/// Load auth tokens from ~/.michin/auth.json.
pub async fn load_auth(auth_path: Option<&Path>) -> Result<AuthConfig, ConfigError> {
    let path = auth_path
        .map(|p| p.to_path_buf())
        .unwrap_or_else(default_auth_path);

    if path.exists() {
        let contents = tokio::fs::read_to_string(&path)
            .await
            .map_err(ConfigError::Read)?;
        let auth: AuthConfig = serde_json::from_str(&contents).map_err(|e| ConfigError::Parse {
            path: path.display().to_string(),
            error: e.to_string(),
        })?;
        Ok(auth)
    } else {
        Ok(AuthConfig::default())
    }
}

/// Save auth tokens to ~/.michin/auth.json.
pub async fn save_auth(auth: &AuthConfig, auth_path: Option<&Path>) -> Result<(), ConfigError> {
    let path = auth_path
        .map(|p| p.to_path_buf())
        .unwrap_or_else(default_auth_path);

    if let Some(parent) = path.parent() {
        tokio::fs::create_dir_all(parent)
            .await
            .map_err(ConfigError::Write)?;
    }

    let auth = if path.exists() {
        let existing = load_auth(Some(&path)).await?;
        auth.clone().merge_with_existing(existing)
    } else {
        auth.clone()
    };

    let contents = serde_json::to_string_pretty(&auth).map_err(|e| ConfigError::Parse {
        path: path.display().to_string(),
        error: e.to_string(),
    })?;
    tokio::fs::write(&path, contents)
        .await
        .map_err(ConfigError::Write)?;
    Ok(())
}

/// Default path: ~/.michin/config.toml
fn default_config_path() -> PathBuf {
    michin_dir().join("config.toml")
}

/// Default path: ~/.michin/auth.json
fn default_auth_path() -> PathBuf {
    michin_dir().join("auth.json")
}

pub(crate) fn michin_dir() -> PathBuf {
    dirs::home_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join(".michin")
}

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

#[derive(Debug, thiserror::Error)]
pub enum ConfigError {
    #[error("failed to read config: {0}")]
    Read(std::io::Error),

    #[error("failed to write config: {0}")]
    Write(std::io::Error),

    #[error("failed to parse {path}: {error}")]
    Parse { path: String, error: String },
}
