//! An optional settings file, for values you'd rather keep in a file than type into
//! the app: the Gemini API key and model, and the Leaf my-dashboard link.
//!
//! `%APPDATA%\smart-clock\config.toml` on Windows, `~/.config/smart-clock/config.toml`
//! elsewhere (respects `$XDG_CONFIG_HOME`). A value set here wins over Settings, and
//! Settings shows that field as locked. The file is plain text, unlike the system
//! keyring the app uses otherwise, so keep it private.

use serde::Deserialize;
use std::path::PathBuf;

/// Written on first run so there's something to fill in.
const TEMPLATE: &str = r##"# Smart Clock settings file.
#
# Put a value between the quotes to use it instead of the one in Settings (that
# field is then locked there), and restart the clock. Empty quotes mean "not set".
# This file is plain text: anyone who can read your files can read the key.

[gemini]
api_key = ""     # from aistudio.google.com; makes Gemini the cloud provider
model = ""       # empty: gemini-4-hydrogen

[leaf]
url = ""         # the my-dashboard link for Leaf charging
"##;

/// Gemini, set up in the file: it becomes the cloud provider.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FileCloud {
    pub key: String,
    pub model: Option<String>,
}

#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub struct FileConfig {
    pub cloud: Option<FileCloud>,
    pub leaf_url: Option<String>,
}

#[derive(Deserialize, Default)]
struct Raw {
    #[serde(default)]
    gemini: Gemini,
    #[serde(default)]
    leaf: Leaf,
}

#[derive(Deserialize, Default)]
struct Gemini {
    api_key: Option<String>,
    model: Option<String>,
}

#[derive(Deserialize, Default)]
struct Leaf {
    url: Option<String>,
}

pub fn path() -> PathBuf {
    #[cfg(windows)]
    if let Some(appdata) = std::env::var_os("APPDATA").map(PathBuf::from) {
        return appdata.join("smart-clock").join("config.toml");
    }
    let base = std::env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".config")
        });
    base.join("smart-clock").join("config.toml")
}

/// Read the file. Missing or unreadable means nothing is set (the reason is logged).
pub fn load() -> FileConfig {
    let path = path();
    match std::fs::read_to_string(&path) {
        Ok(text) => parse(&text).unwrap_or_else(|e| {
            tracing::warn!(path = %path.display(), "the settings file couldn't be read: {e}");
            FileConfig::default()
        }),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => FileConfig::default(),
        Err(e) => {
            tracing::warn!(path = %path.display(), "the settings file couldn't be opened: {e}");
            FileConfig::default()
        }
    }
}

/// Write the commented-out template if there's no file yet.
pub fn write_template() {
    let path = path();
    if path.exists() {
        return;
    }
    let made = path
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| std::fs::write(&path, TEMPLATE.replace('\n', LINE_END)));
    if let Err(e) = made {
        tracing::warn!(path = %path.display(), "writing the settings file template failed: {e}");
    }
}

const LINE_END: &str = if cfg!(windows) { "\r\n" } else { "\n" };

fn parse(text: &str) -> Result<FileConfig, toml::de::Error> {
    let raw: Raw = toml::from_str(text)?;
    let set = |v: Option<String>| v.map(|s| s.trim().to_string()).filter(|s| !s.is_empty());
    Ok(FileConfig {
        cloud: set(raw.gemini.api_key).map(|key| FileCloud {
            key,
            model: set(raw.gemini.model),
        }),
        leaf_url: set(raw.leaf.url).map(|u| u.trim_end_matches('/').to_string()),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_template_sets_nothing() {
        assert_eq!(parse(TEMPLATE).unwrap(), FileConfig::default());
    }

    #[test]
    fn reads_values_and_ignores_blanks() {
        let c = parse(
            "[gemini]\napi_key = \" g-1 \"\nmodel = \"\"\n[leaf]\nurl = \"https://x.example/\"\n",
        )
        .unwrap();
        let cloud = c.cloud.unwrap();
        assert_eq!(cloud.key, "g-1");
        assert_eq!(cloud.model, None);
        assert_eq!(c.leaf_url.as_deref(), Some("https://x.example"));
    }

    #[test]
    fn sections_are_optional() {
        let c = parse("[leaf]\nurl = \"https://x.example\"\n").unwrap();
        assert_eq!(c.cloud, None);
        assert!(parse("not toml = = =").is_err());
    }
}
