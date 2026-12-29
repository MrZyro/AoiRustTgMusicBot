//! Help-listed commands must all have a handler somewhere in the plugin /
//! router sources. Catches the regression class where help advertises a
//! command that silently does nothing (114 such commands existed).
use std::collections::BTreeSet;
use std::path::PathBuf;

fn read(rel: &str) -> String {
    let mut p = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    p.push(rel);
    std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("read {rel}: {e}"))
}

fn slash_commands(text: &str) -> BTreeSet<String> {
    let mut out = BTreeSet::new();
    for token in text.split(|c: char| !(c.is_ascii_alphanumeric() || c == '/' || c == '_')) {
        if let Some(name) = token.strip_prefix('/') {
            if name.len() >= 2
                && name.chars().next().is_some_and(|c| c.is_ascii_lowercase())
                && name.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_')
            {
                out.insert(name.to_string());
            }
        }
    }
    out
}

#[test]
fn every_help_command_has_a_handler() {
    // Music help aliases come from strings/cmds/en.yml rendered into
    // helpers; management help is hardcoded in tools/mod.rs. Collect
    // /command mentions from both help sources.
    let mut help = slash_commands(&read("strings/helpers/en.yml"));
    // Management/music help texts live in strings/langs/en.yml under
    // help_mgmt_* / help_play_body / help_plist_body / help_extra_* keys
    // (i18n audit moved them out of tools/mod.rs).
    for line in read("strings/langs/en.yml").lines() {
        let key = line.split(':').next().unwrap_or("").trim();
        if key.starts_with("help_mgmt_")
            || key.starts_with("help_extra_")
            || key == "help_play_body"
            || key == "help_plist_body"
        {
            help.extend(slash_commands(line));
        }
    }
    // Music help is rendered from cmds/en.yml aliases; every alias listed
    // there for a HELP category must route. Dead Python entries that are
    // intentionally not implemented are excluded explicitly.
    const DEAD_PYTHON: &[&str] = &[
        "addplaylist", "ai", "dj", "aidj", "djauto", "identify", "songname",
        "persona", "chatbot", "aichat",
    ];
    for (key, aliases) in parse_cmds_yml(&read("strings/cmds/en.yml")) {
        let _ = key;
        for a in aliases {
            if !DEAD_PYTHON.contains(&a.as_str()) {
                help.insert(a);
            }
        }
    }
    // Not commands: prose mentions.
    help.remove("commands");
    help.remove("code"); // </code> HTML tag in help text, not a command

    let mut handler_src = String::new();
    for rel in [
        "src/core/bot/mod.rs",
        "src/core/bot/playback.rs",
        "src/plugins/play/mod.rs",
        "src/plugins/admins/mod.rs",
        "src/plugins/sudo/mod.rs",
        "src/plugins/tools/mod.rs",
        "src/plugins/manage/mod.rs",
    ] {
        handler_src.push_str(&read(rel));
    }
    let missing: Vec<&String> = help
        .iter()
        .filter(|cmd| !handler_src.contains(&format!("\"{cmd}\"")))
        .collect();
    assert!(
        missing.is_empty(),
        "help-listed commands without a handler string in plugin/router sources: {missing:?}"
    );
    assert!(help.len() > 150, "inventory suspiciously small: {}", help.len());
}

fn parse_cmds_yml(text: &str) -> Vec<(String, Vec<String>)> {
    // Minimal parser for the flat `KEY: [a, b]` / `KEY: a` shape used here.
    let mut out = Vec::new();
    for line in text.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some((key, rest)) = line.split_once(':') {
            let rest = rest.trim().trim_start_matches('[').trim_end_matches(']');
            let aliases: Vec<String> = rest
                .split(',')
                .map(|s| s.trim().trim_matches('"').trim_matches('\'').to_ascii_lowercase())
                .filter(|s| !s.is_empty() && s.chars().all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '_'))
                .collect();
            if !aliases.is_empty() {
                out.push((key.trim().to_string(), aliases));
            }
        }
    }
    out
}
