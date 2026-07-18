//! MiMo region picker — static list of token-plan clusters.

use michin_models::mimo_endpoints;
use serde::{Deserialize, Serialize};

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct MimoCluster {
    pub label: String,
    pub url: String,
}

pub fn available_regions() -> Vec<MimoCluster> {
    mimo_endpoints::TOKEN_PLAN_REGIONS
        .iter()
        .map(|(region, url)| MimoCluster {
            label: format!("{} ({region})", mimo_endpoints::region_display_name(region)),
            url: url.to_string(),
        })
        .collect()
}
