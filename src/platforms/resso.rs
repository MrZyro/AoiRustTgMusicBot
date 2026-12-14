//! Resso track metadata resolver (`m.resso.com` / `resso.com`).

use anyhow::{anyhow, Result};
use reqwest::Client;
use scraper::{Html, Selector};

#[derive(Clone)]
pub struct RessoPlatform {
    http: Client,
}

impl RessoPlatform {
    pub fn new() -> Self {
        Self { http: Client::builder().timeout(std::time::Duration::from_secs(20)).connect_timeout(std::time::Duration::from_secs(10)).build().unwrap_or_else(|_| Client::new()) }
    }

    pub fn is_valid(&self, url: &str) -> bool {
        url.contains("m.resso.com/") || url.contains("resso.com/")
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
            .trim()
            .to_string();
        if title.is_empty() {
            return Err(anyhow!("could not extract Resso track metadata"));
        }
        Ok(title)
    }
}
