//! Language files must stay in lockstep: same keys, same placeholders,
//! same emoji per string, and button labels carry no emoji (the code adds
//! a custom icon). Also guards against hardcoded Hinglish user-facing
//! strings creeping back into src/ (the "Ye command sirf owner ke liye
//! hai" bug class).
use std::collections::BTreeMap;
use std::path::PathBuf;

fn read(rel: &str) -> String {
    let mut p = PathBuf::from(env!("CARGO_MANIFEST_DIR"));
    p.push(rel);
    std::fs::read_to_string(&p).unwrap_or_else(|e| panic!("read {rel}: {e}"))
}

/// Minimal parser for our flat `key: "value"` / `key : "value"` yml files.
fn parse_lang(rel: &str) -> BTreeMap<String, String> {
    let mut out = BTreeMap::new();
    for line in read(rel).lines() {
        let line = line.trim_end();
        if line.is_empty() || line.starts_with('#') || line.starts_with(' ') {
            continue;
        }
        let Some((key, rest)) = line.split_once(':') else {
            continue;
        };
        let key = key.trim();
        if key.is_empty()
            || !key
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || c == '_')
        {
            continue;
        }
        let val = rest.trim().trim_matches('"').to_string();
        out.insert(key.to_string(), val);
    }
    out
}

fn placeholders(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    let mut rest = s;
    while let Some(i) = rest.find('{') {
        let Some(j) = rest[i..].find('}') else { break };
        let tok = &rest[i..i + j + 1];
        // Only numeric placeholders {0} {1} ... are format args; template
        // vars like {first} are welcome-message vars, kept as-is.
        if tok[1..tok.len() - 1].chars().all(|c| c.is_ascii_digit()) && tok.len() > 2 {
            out.push(tok.to_string());
        }
        rest = &rest[i + j + 1..];
    }
    out.sort();
    out
}

fn emojis(s: &str) -> Vec<char> {
    s.chars()
        .filter(|c| {
            matches!(*c as u32, 0x1F000..=0x1FAFF | 0x2600..=0x27BF | 0x2B00..=0x2BFF)
        })
        .collect()
}

const LANGS: &[&str] = &["ar", "as", "ckb", "hi", "my", "tr"];

#[test]
fn all_languages_have_same_keys_and_placeholders() {
    let en = parse_lang("strings/langs/en.yml");
    assert!(en.len() > 900, "en keys suspiciously few: {}", en.len());
    for lang in LANGS {
        let map = parse_lang(&format!("strings/langs/{lang}.yml"));
        let missing: Vec<_> = en.keys().filter(|k| !map.contains_key(*k)).collect();
        let extra: Vec<_> = map.keys().filter(|k| !en.contains_key(*k)).collect();
        assert!(
            missing.is_empty() && extra.is_empty(),
            "{lang}: missing {missing:?} extra {extra:?}"
        );
        for (k, v) in &en {
            assert_eq!(
                placeholders(v),
                placeholders(&map[k]),
                "{lang} key {k} placeholder mismatch"
            );
        }
    }
}

#[test]
fn same_emoji_per_string_across_languages() {
    let en = parse_lang("strings/langs/en.yml");
    for lang in LANGS {
        let map = parse_lang(&format!("strings/langs/{lang}.yml"));
        for (k, v) in &en {
            if k == "name" {
                continue; // language's own flag emoji differs by design
            }
            assert_eq!(
                emojis(v),
                emojis(&map[k]),
                "{lang} key {k} emoji mismatch: en={:?} {lang}={:?}",
                emojis(v),
                emojis(&map[k])
            );
        }
    }
}

#[test]
fn button_labels_have_no_emoji() {
    // Code adds a custom icon to buttons; an emoji in the label doubles it
    // (the rainbow-flag language button bug).
    for lang in std::iter::once("en").chain(LANGS.iter().copied()) {
        let map = parse_lang(&format!("strings/langs/{lang}.yml"));
        for (k, v) in &map {
            let is_button = k.contains("_B_") || k.ends_with("_BUTTON") || k.ends_with("_btn");
            if is_button {
                assert!(
                    emojis(v).is_empty(),
                    "{lang} button {k} has emoji in label: {v}"
                );
            }
        }
    }
}

#[test]
fn no_hardcoded_hinglish_user_strings() {
    const PHRASES: &[&str] = &[
        "sirf owner",
        "sirf sudo",
        "ke liye hai",
        "nahi hai",
        "data nahi",
        "kuch command",
        "is chat me",
        "koi saved",
        "koi filter nahi",
        "abhi possible nahi",
    ];
    fn walk(dir: &PathBuf, out: &mut Vec<PathBuf>) {
        for e in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let p = e.path();
            if p.is_dir() {
                walk(&p, out);
            } else if p.extension().is_some_and(|x| x == "rs") {
                out.push(p);
            }
        }
    }
    let mut files = Vec::new();
    walk(&PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("src"), &mut files);
    for f in files {
        let text = std::fs::read_to_string(&f).unwrap_or_default();
        for (i, line) in text.lines().enumerate() {
            let t = line.trim_start();
            if t.starts_with("//") {
                continue;
            }
            for phrase in PHRASES {
                assert!(
                    !line.to_lowercase().contains(phrase),
                    "hardcoded Hinglish '{phrase}' at {}:{}",
                    f.display(),
                    i + 1
                );
            }
        }
    }
}
