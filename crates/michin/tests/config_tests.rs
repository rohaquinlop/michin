use michin::config::AuthConfig;
use michin::config::MichiNConfig;
use michin::config::{
    DEFAULT_UNATTENDED_MAX_TOOL_ROUNDS, bash_timeouts, to_agent_config, to_unattended_agent_config,
};

fn now_ms() -> u64 {
    std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_millis() as u64
}

#[tokio::test]
async fn test_auth_token_storage() {
    let mut auth = AuthConfig::default();
    auth.set_token("openai", "sk-test-key", None);
    assert_eq!(auth.get_token("openai"), Some("sk-test-key".into()));

    auth.set_token("openai-codex", "codex-token", Some(now_ms() + 3_600_000));
    assert!(auth.get_token("openai-codex").is_some());
}

#[tokio::test]
async fn test_auth_env_fallback() {
    let auth = AuthConfig::default();
    assert_eq!(auth.get_token("nonexistent"), None);
}

#[tokio::test]
async fn test_save_auth_preserves_unrelated_provider_credentials() {
    let dir = tempfile::tempdir().expect("tempdir should be created");
    let path = dir.path().join("auth.json");

    let mut existing = AuthConfig::default();
    existing.set_oauth_token(
        "openai-codex",
        "codex-access",
        "codex-refresh",
        now_ms() + 3_600_000,
    );
    michin::config::save_auth(&existing, Some(&path))
        .await
        .expect("initial auth should save");

    let mut incoming = AuthConfig::default();
    incoming.set_token("deepseek", "deepseek-key", None);
    michin::config::save_auth(&incoming, Some(&path))
        .await
        .expect("merged auth should save");

    let saved = michin::config::load_auth(Some(&path))
        .await
        .expect("merged auth should load");
    assert_eq!(saved.get_token("deepseek"), Some("deepseek-key".into()));
    assert_eq!(saved.get_token("openai-codex"), Some("codex-access".into()));
}

#[tokio::test]
async fn test_save_auth_replaces_same_provider_across_auth_kinds() {
    let dir = tempfile::tempdir().expect("tempdir should be created");
    let path = dir.path().join("auth.json");

    let mut existing = AuthConfig::default();
    existing.set_oauth_token(
        "openai-codex",
        "old-access",
        "old-refresh",
        now_ms() + 3_600_000,
    );
    michin::config::save_auth(&existing, Some(&path))
        .await
        .expect("initial auth should save");

    let mut incoming = AuthConfig::default();
    incoming.set_token("openai-codex", "manual-token", None);
    michin::config::save_auth(&incoming, Some(&path))
        .await
        .expect("replacement auth should save");

    let saved = michin::config::load_auth(Some(&path))
        .await
        .expect("replacement auth should load");
    assert_eq!(saved.get_token("openai-codex"), Some("manual-token".into()));
    assert!(saved.oauth_tokens.is_empty());
}

#[test]
fn test_default_config_maps_to_agent_config() {
    let cfg = MichiNConfig::default();
    let ac = to_agent_config(&cfg);
    assert_eq!(ac.retry.max_retries, 2);
    assert_eq!(ac.retry.base_delay_ms, 1000);
    assert!(ac.command_policy_strict);
    assert_eq!(ac.provider_timeout_ms, Some(120_000));
    assert_eq!(ac.stream_idle_timeout_ms, Some(90_000));
    assert_eq!(ac.provider_circuit_breaker.failure_threshold, 3);
    assert_eq!(ac.max_same_tool_call_repeats, Some(6));
    assert!(ac.status_meter);
}

#[test]
fn test_explicit_settings_are_always_honored() {
    let mut cfg = MichiNConfig::default();
    cfg.retry.max_retries = 7;
    cfg.agent.command_policy_strict = false;
    cfg.agent.tool_stall_warning_ms = 20_000;
    cfg.provider.stream_idle_timeout_ms = 60_000;
    cfg.agent.status_meter = false;
    let ac = to_agent_config(&cfg);
    assert_eq!(ac.retry.max_retries, 7);
    assert!(!ac.command_policy_strict);
    assert_eq!(ac.tool_watchdog.stall_warning_ms, 20_000);
    assert_eq!(ac.stream_idle_timeout_ms, Some(60_000));
    assert!(!ac.status_meter);
}

#[test]
fn test_agent_status_meter_parses_from_toml() {
    let default: MichiNConfig = toml::from_str("[agent]\n").expect("empty agent section");
    assert!(default.agent.status_meter);
    let off: MichiNConfig =
        toml::from_str("[agent]\nstatus_meter = false\n").expect("status_meter = false");
    assert!(!off.agent.status_meter);
}

#[test]
fn test_too_low_timeouts_are_clamped() {
    let mut cfg = MichiNConfig::default();
    cfg.provider.timeout_ms = 100;
    cfg.provider.stream_idle_timeout_ms = 100;
    cfg.agent.provider_failure_threshold = 0;
    let ac = to_agent_config(&cfg);
    assert_eq!(ac.provider_timeout_ms, Some(5_000));
    assert_eq!(ac.stream_idle_timeout_ms, Some(5_000));
    assert_eq!(ac.provider_circuit_breaker.failure_threshold, 1);
}

#[test]
fn test_bash_timeouts_defaults_and_zero_disables() {
    let cfg = MichiNConfig::default();
    let t = bash_timeouts(&cfg);
    assert_eq!(t.default_ms, Some(300_000));
    assert_eq!(t.max_ms, 3_600_000);
    assert_eq!(t.idle_ms, Some(180_000));

    let mut cfg = MichiNConfig::default();
    cfg.bash.exec_timeout_ms = 0;
    cfg.bash.idle_timeout_ms = 0;
    cfg.bash.exec_timeout_max_ms = 0;
    let t = bash_timeouts(&cfg);
    assert_eq!(t.default_ms, None);
    assert_eq!(t.idle_ms, None);
    // Max must never collapse to zero — it falls back to the default bound.
    assert_eq!(t.max_ms, 3_600_000);
}

#[test]
fn test_max_same_tool_call_repeats_zero_disables_guard() {
    let cases = [
        ("[agent]\n", Some(6)),
        ("[agent]\nmax_same_tool_call_repeats = 0\n", None),
        ("[agent]\nmax_same_tool_call_repeats = 3\n", Some(3)),
    ];
    for (toml_text, expected) in cases {
        let cfg: MichiNConfig = toml::from_str(toml_text).expect("valid agent section");
        assert_eq!(
            to_agent_config(&cfg).max_same_tool_call_repeats,
            expected,
            "{toml_text}"
        );
    }
}

#[test]
fn test_max_tool_rounds_maps_per_mode() {
    let cases = [
        ("[agent]\n", None, Some(DEFAULT_UNATTENDED_MAX_TOOL_ROUNDS)),
        ("[agent]\nmax_tool_rounds = 0\n", None, None),
        ("[agent]\nmax_tool_rounds = 40\n", Some(40), Some(40)),
    ];
    for (toml_text, interactive, print) in cases {
        let cfg: MichiNConfig = toml::from_str(toml_text).expect("valid agent section");
        assert_eq!(
            to_agent_config(&cfg).max_tool_rounds,
            interactive,
            "{toml_text}"
        );
        assert_eq!(
            to_unattended_agent_config(&cfg).max_tool_rounds,
            print,
            "{toml_text}"
        );
    }
}

#[test]
fn test_max_turn_ms_zero_or_unset_disables_in_every_mode() {
    let cases = [
        ("[agent]\n", None),
        ("[agent]\nmax_turn_ms = 0\n", None),
        ("[agent]\nmax_turn_ms = 600000\n", Some(600_000)),
    ];
    for (toml_text, expected) in cases {
        let cfg: MichiNConfig = toml::from_str(toml_text).expect("valid agent section");
        assert_eq!(to_agent_config(&cfg).max_turn_ms, expected, "{toml_text}");
        assert_eq!(
            to_unattended_agent_config(&cfg).max_turn_ms,
            expected,
            "{toml_text}"
        );
    }
}
