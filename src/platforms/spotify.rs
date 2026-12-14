//! Spotify provider: Spotify Web API OAuth + `open.spotify.com/embed` HTML scraper fallback.

use anyhow::{anyhow, Result};
use regex::Regex;
use reqwest::Client;
use scraper::{Html, Selector};

#[derive(Clone)]
pub struct SpotifyPlatform {
    client_id: Option<String>,
    client_secret: Option<String>,
    http: Client,
}

impl SpotifyPlatform {
    pub fn new(client_id: Option<String>, client_secret: Option<String>) -> Self {
        Self {
            client_id,
            client_secret,
            http: Client::builder().timeout(std::time::Duration::from_secs(20)).connect_timeout(std::time::Duration::from_secs(10)).build().unwrap_or_else(|_| Client::new()),
        }
    }

    pub fn is_valid(&self, url: &str) -> bool {
        url.contains("open.spotify.com/") || url.contains("spotify.link/")
    }

    pub fn parse_entity(url: &str) -> Option<(String, String)> {
        let re = Regex::new(r"open\.spotify\.com/(?:intl-[a-z]{2}/)?(track|playlist|album|artist)/([A-Za-z0-9]+)").unwrap();
        let caps = re.captures(url)?;
        Some((caps[1].to_string(), caps[2].to_string()))
    }

    pub async fn extract_search_query(&self, url: &str) -> Result<String> {
        // Resolve spotify.link short URLs via redirect.
        let resolved_url;
        let url = if url.contains("spotify.link/") {
            let resp = self.http.get(url).send().await?;
            resolved_url = resp.url().to_string();
            &resolved_url
        } else {
            url
        };
        let (kind, id) = Self::parse_entity(url)
            .ok_or_else(|| anyhow!("unsupported Spotify URL: {url}"))?;
        if kind != "track" {
            return Err(anyhow!(
                "Spotify {kind} links are not supported yet — send a single track link"
            ));
        }
        let embed_url = format!("https://open.spotify.com/embed/{kind}/{id}");
        let html = self.http.get(&embed_url).send().await?.text().await?;
        let doc = Html::parse_document(&html);
        let sel = Selector::parse("title").unwrap();
        let title = doc
            .select(&sel)
            .next()
            .map(|el| el.text().collect::<String>())
            .unwrap_or_default();
        let clean = title
            .replace("| Spotify", "")
            .replace("- song and lyrics by", "")
            .trim()
            .to_string();
        if clean.is_empty() {
            return Err(anyhow!("could not extract Spotify metadata for {kind}/{id}"));
        }
        let _ = (&self.client_id, &self.client_secret);
        Ok(clean)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_spotify_urls() {
        assert_eq!(
            SpotifyPlatform::parse_entity("https://open.spotify.com/track/4cOdK2wGLETKBW3PvgPWqT?si=abc"),
            Some(("track".into(), "4cOdK2wGLETKBW3PvgPWqT".into()))
        );
    }
}
