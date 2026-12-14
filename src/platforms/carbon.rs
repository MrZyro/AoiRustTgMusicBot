//! Carbonara code snippet image generator (`https://carbonara.solopov.dev/api/cook`).

use anyhow::Result;
use reqwest::Client;
use serde_json::json;

#[derive(Clone)]
pub struct CarbonPlatform {
    http: Client,
}

impl CarbonPlatform {
    pub fn new() -> Self {
        Self { http: Client::builder().timeout(std::time::Duration::from_secs(20)).connect_timeout(std::time::Duration::from_secs(10)).build().unwrap_or_else(|_| Client::new()) }
    }

    pub async fn generate(&self, code: &str, theme: &str) -> Result<Vec<u8>> {
        let resp = self
            .http
            .post("https://carbonara.solopov.dev/api/cook")
            .json(&json!({
                "code": code,
                "theme": theme,
                "backgroundColor": "#1F816D",
                "dropShadow": true,
                "exportSize": "2x"
            }))
            .send()
            .await?
            .error_for_status()?;
        Ok(resp.bytes().await?.to_vec())
    }
}
