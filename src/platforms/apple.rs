//! Apple Music, SoundCloud, Resso, Telegram, Carbon, and Live Radio providers.

use anyhow::{anyhow, Result};
use reqwest::Client;
use scraper::{Html, Selector};

#[derive(Clone)]
pub struct ApplePlatform {
    http: Client,
}

impl ApplePlatform {
    pub fn new() -> Self {
        Self { http: Client::builder().timeout(std::time::Duration::from_secs(20)).connect_timeout(std::time::Duration::from_secs(10)).build().unwrap_or_else(|_| Client::new()) }
    }

    pub fn is_valid(&self, url: &str) -> bool {
        url.contains("music.apple.com/")
    }

    pub async fn extract_search_query(&self, url: &str) -> Result<String> {
        let html = self.http.get(url).send().await?.text().await?;
        let doc = Html::parse_document(&html);
        let sel = Selector::parse("meta[property='og:title']").unwrap();
        let title = doc
            .select(&sel)
            .next()
            .and_then(|el| el.value().attr("content"))
            .unwrap_or("")
            .replace("on Apple Music", "")
            .trim()
            .to_string();
        if title.is_empty() {
            return Err(anyhow!("could not parse Apple Music title"));
        }
        Ok(title)
    }
}
