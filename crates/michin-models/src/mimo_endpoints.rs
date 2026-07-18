//! Single source of truth for MiMo (Xiaomi) endpoint URLs and resolution.

/// Token-plan regions with their endpoint URLs.
pub const TOKEN_PLAN_REGIONS: &[(&str, &str)] = &[
    ("cn", "https://token-plan-cn.xiaomimimo.com"),
    ("sgp", "https://token-plan-sgp.xiaomimimo.com"),
    ("ams", "https://token-plan-ams.xiaomimimo.com"),
];

/// Human-readable display names for token-plan regions.
pub fn region_display_name(region: &str) -> &str {
    match region {
        "cn" => "China",
        "sgp" => "Singapore",
        "ams" => "Europe",
        _ => region,
    }
}

/// Pay-as-you-go base URL.
pub const PAY_AS_YOU_GO_BASE_URL: &str = "https://api.xiaomimimo.com";

/// Prefix that identifies token-plan API keys.
const TOKEN_PLAN_KEY_PREFIX: &str = "tp-";

/// Resolves the MiMo base URL from API key and optional override.
///
/// Priority: user override > token-plan key-prefix default > pay-as-you-go
///
/// Returns the resolved base URL (without trailing slash).
pub fn resolve_base_url(api_key: Option<&str>, override_url: Option<&str>) -> String {
    if let Some(url) = override_url {
        return normalize_url(url);
    }

    if let Some(key) = api_key
        && key.starts_with(TOKEN_PLAN_KEY_PREFIX)
    {
        // Default token-plan region: sgp
        return TOKEN_PLAN_REGIONS
            .iter()
            .find(|(region, _)| *region == "sgp")
            .map(|(_, url)| url.to_string())
            .expect("sgp region always present in TOKEN_PLAN_REGIONS");
    }

    PAY_AS_YOU_GO_BASE_URL.to_string()
}

/// Returns true if the API key belongs to a token-plan user.
pub fn is_token_plan_key(api_key: &str) -> bool {
    api_key.starts_with(TOKEN_PLAN_KEY_PREFIX)
}

/// Returns the region name for a given token-plan base URL, if it matches.
pub fn region_for_url(url: &str) -> Option<&'static str> {
    let trimmed = url.trim_end_matches('/');
    TOKEN_PLAN_REGIONS
        .iter()
        .find(|(_, region_url)| region_url.trim_end_matches('/') == trimmed)
        .map(|(region, _)| *region)
}

fn normalize_url(url: &str) -> String {
    url.trim_end_matches('/').to_string()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn resolve_pay_as_you_go() {
        let url = resolve_base_url(Some("sk-abc123"), None);
        assert_eq!(url, "https://api.xiaomimimo.com");
    }

    #[test]
    fn resolve_no_key() {
        let url = resolve_base_url(None, None);
        assert_eq!(url, "https://api.xiaomimimo.com");
    }

    #[test]
    fn resolve_token_plan_defaults_to_sgp() {
        let url = resolve_base_url(Some("tp-abc123"), None);
        assert_eq!(url, "https://token-plan-sgp.xiaomimimo.com");
    }

    #[test]
    fn resolve_override_takes_priority() {
        let url = resolve_base_url(Some("tp-abc"), Some("https://token-plan-cn.xiaomimimo.com"));
        assert_eq!(url, "https://token-plan-cn.xiaomimimo.com");
    }

    #[test]
    fn resolve_override_strips_trailing_slash() {
        let url = resolve_base_url(None, Some("https://api.xiaomimimo.com/"));
        assert_eq!(url, "https://api.xiaomimimo.com");
    }

    #[test]
    fn is_token_plan_key_true() {
        assert!(is_token_plan_key("tp-abc123"));
    }

    #[test]
    fn is_token_plan_key_false() {
        assert!(!is_token_plan_key("sk-abc123"));
    }

    #[test]
    fn region_for_url_matches() {
        assert_eq!(
            region_for_url("https://token-plan-cn.xiaomimimo.com"),
            Some("cn")
        );
        assert_eq!(
            region_for_url("https://token-plan-sgp.xiaomimimo.com"),
            Some("sgp")
        );
        assert_eq!(
            region_for_url("https://token-plan-ams.xiaomimimo.com"),
            Some("ams")
        );
    }

    #[test]
    fn region_for_url_with_trailing_slash() {
        assert_eq!(
            region_for_url("https://token-plan-cn.xiaomimimo.com/"),
            Some("cn")
        );
    }

    #[test]
    fn region_for_url_unknown() {
        assert_eq!(region_for_url("https://api.xiaomimimo.com"), None);
    }

    #[test]
    fn display_names() {
        assert_eq!(region_display_name("cn"), "China");
        assert_eq!(region_display_name("sgp"), "Singapore");
        assert_eq!(region_display_name("ams"), "Europe");
        assert_eq!(region_display_name("unknown"), "unknown");
    }
}
