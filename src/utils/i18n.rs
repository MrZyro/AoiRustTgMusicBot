//! Multi-language localization & localized command alias loader (`strings/`).

use std::collections::HashMap;
use std::fs;
use std::path::Path;
use anyhow::Result;

#[derive(Debug, Clone, Default)]
pub struct I18n {
    pub langs: HashMap<String, HashMap<String, String>>,
    pub cmds: HashMap<String, HashMap<String, Vec<String>>>,
    pub helpers: HashMap<String, HashMap<String, String>>,
    /// Flattened reverse map: lowercase command alias -> canonical command key (e.g. "play" -> "PLAY_COMMAND")
    pub alias_to_key: HashMap<String, String>,
    /// Localized alias -> canonical English command (e.g. Hindi vplay alias -> "vplay"),
    /// so flags like video/force/channel survive localization.
    pub alias_to_canonical: HashMap<String, String>,
}

impl I18n {
    pub fn load<P: AsRef<Path>>(strings_dir: P) -> Result<Self> {
        let base = strings_dir.as_ref();
        let mut i18n = Self::default();

        // Load strings/langs/*.yml
        let langs_dir = base.join("langs");
        if langs_dir.is_dir() {
            for entry in fs::read_dir(&langs_dir)? {
                let path = entry?.path();
                if path.extension().and_then(|e| e.to_str()) == Some("yml") {
                    if let Some(code) = path.file_stem().and_then(|s| s.to_str()) {
                        let raw = fs::read_to_string(&path)?;
                        if let Ok(map) = serde_yml::from_str::<HashMap<String, serde_yml::Value>>(&raw) {
                            let converted = map
                                .into_iter()
                                .filter_map(|(k, v)| match v {
                                    serde_yml::Value::String(s) => Some((k, s)),
                                    _ => None,
                                })
                                .collect();
                            i18n.langs.insert(code.to_string(), converted);
                        }
                    }
                }
            }
        }

        // Load strings/cmds/*.yml — English first (deterministic), so
        // alias collisions resolve the same way on every restart.
        let cmds_dir = base.join("cmds");
        if cmds_dir.is_dir() {
            let mut paths: Vec<_> = fs::read_dir(&cmds_dir)?
                .filter_map(|e| e.ok().map(|e| e.path()))
                .filter(|p| p.extension().and_then(|e| e.to_str()) == Some("yml"))
                .collect();
            paths.sort_by_key(|p| {
                let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or("");
                (stem != "en", stem.to_string())
            });
            // English alias lists, for canonical mapping by index.
            let mut en_map: HashMap<String, Vec<String>> = HashMap::new();
            for path in &paths {
                if let Some(code) = path.file_stem().and_then(|s| s.to_str()) {
                    let raw = fs::read_to_string(path)?;
                    if let Ok(map) = serde_yml::from_str::<HashMap<String, Vec<String>>>(&raw) {
                        if code == "en" {
                            en_map = map.clone();
                        }
                        for (cmd_key, aliases) in &map {
                            for (idx, alias) in aliases.iter().enumerate() {
                                let key = alias.to_ascii_lowercase();
                                i18n.alias_to_key
                                    .entry(key.clone())
                                    .or_insert_with(|| cmd_key.clone());
                                if let Some(en_aliases) = en_map.get(cmd_key) {
                                    let canonical = en_aliases
                                        .get(idx)
                                        .or_else(|| en_aliases.first())
                                        .cloned();
                                    if let Some(canonical) = canonical {
                                        i18n.alias_to_canonical
                                            .entry(key)
                                            .or_insert(canonical);
                                    }
                                }
                            }
                        }
                        i18n.cmds.insert(code.to_string(), map);
                    }
                }
            }
        }

        // Load strings/helpers/*.yml
        let helpers_dir = base.join("helpers");
        if helpers_dir.is_dir() {
            for entry in fs::read_dir(&helpers_dir)? {
                let path = entry?.path();
                if path.extension().and_then(|e| e.to_str()) == Some("yml") {
                    if let Some(code) = path.file_stem().and_then(|s| s.to_str()) {
                        let raw = fs::read_to_string(&path)?;
                        if let Ok(map) = serde_yml::from_str::<HashMap<String, serde_yml::Value>>(&raw) {
                            let converted = map
                                .into_iter()
                                .filter_map(|(k, v)| match v {
                                    serde_yml::Value::String(s) => Some((k, s)),
                                    _ => None,
                                })
                                .collect();
                            i18n.helpers.insert(code.to_string(), converted);
                        }
                    }
                }
            }
        }

        Ok(i18n)
    }

    pub fn get(&self, lang: &str, key: &str) -> String {
        self.langs
            .get(lang)
            .and_then(|m| m.get(key))
            .or_else(|| self.langs.get("en").and_then(|m| m.get(key)))
            .cloned()
            .unwrap_or_else(|| key.to_string())
    }

    pub fn canonical_command(&self, cmd: &str) -> Option<&str> {
        self.alias_to_canonical
            .get(&cmd.to_ascii_lowercase())
            .map(String::as_str)
    }

    pub fn resolve_command_key(&self, cmd: &str) -> Option<&str> {
        self.alias_to_key
            .get(&cmd.to_ascii_lowercase())
            .map(String::as_str)
    }

    pub fn available_languages(&self) -> Vec<String> {
        let mut langs: Vec<String> = self.langs.keys().cloned().collect();
        langs.sort();
        langs
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn loads_repo_strings_and_command_aliases() {
        let i18n = I18n::load("strings").expect("load strings/");
        assert!(i18n.langs.contains_key("en"));
        assert!(i18n.langs.contains_key("hi"));
        assert_eq!(i18n.resolve_command_key("play"), Some("PLAY_COMMAND"));
        assert_eq!(i18n.resolve_command_key("vplay"), Some("PLAY_COMMAND"));
        assert_eq!(i18n.resolve_command_key("gcast"), Some("BROADCAST_COMMAND"));
    }
}
