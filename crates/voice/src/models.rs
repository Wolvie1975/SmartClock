//! Whisper model files: where they live, and downloading them once.
//!
//! Models come from the whisper.cpp repository on Hugging Face and are stored in
//! `%LOCALAPPDATA%\smart-clock\models` on Windows (not the roaming profile; they're
//! large) or `~/.local/share/smart-clock/models` on Linux. A download is written
//! to a `.part` file, checked against the SHA-256 Hugging Face publishes for it,
//! and only then renamed into place, so a half-finished file is never loaded.

use anyhow::{bail, Context};
use sha2::{Digest, Sha256};
use std::fs::File;
use std::io::{Read, Write};
use std::path::PathBuf;
use std::time::Duration;

const BASE_URL: &str = "https://huggingface.co/ggerganov/whisper.cpp/resolve/main";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ModelSize {
    Tiny,
    Base,
    Small,
    Medium,
}

impl ModelSize {
    pub const ALL: [ModelSize; 4] = [Self::Tiny, Self::Base, Self::Small, Self::Medium];

    pub fn id(self) -> &'static str {
        match self {
            Self::Tiny => "tiny",
            Self::Base => "base",
            Self::Small => "small",
            Self::Medium => "medium",
        }
    }

    /// Unknown names give the default, base.
    pub fn parse(s: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|m| m.id().eq_ignore_ascii_case(s.trim()))
            .unwrap_or(Self::Base)
    }

    /// Rough download size, for the Settings label.
    pub fn approx_mb(self) -> u32 {
        match self {
            Self::Tiny => 75,
            Self::Base => 142,
            Self::Small => 466,
            Self::Medium => 1500,
        }
    }
}

/// A model file: a size, English-only (`.en`, more accurate for English) or multilingual.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Model {
    pub size: ModelSize,
    pub english_only: bool,
}

impl Model {
    /// The model for a language setting: "en" uses the English-only model,
    /// anything else ("auto", "de", …) the multilingual one.
    pub fn for_language(size: ModelSize, language: &str) -> Self {
        Self {
            size,
            english_only: language.trim().eq_ignore_ascii_case("en"),
        }
    }

    pub fn file_name(self) -> String {
        let en = if self.english_only { ".en" } else { "" };
        format!("ggml-{}{en}.bin", self.size.id())
    }

    pub fn url(self) -> String {
        format!("{BASE_URL}/{}", self.file_name())
    }

    pub fn path(self) -> PathBuf {
        models_dir().join(self.file_name())
    }

    pub fn is_downloaded(self) -> bool {
        self.path().is_file()
    }
}

pub fn models_dir() -> PathBuf {
    #[cfg(windows)]
    if let Some(local) = std::env::var_os("LOCALAPPDATA").map(PathBuf::from) {
        return local.join("smart-clock").join("models");
    }
    let base = std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .filter(|p| p.is_absolute())
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".local/share")
        });
    base.join("smart-clock").join("models")
}

fn client(follow_redirects: bool) -> anyhow::Result<reqwest::blocking::Client> {
    let policy = if follow_redirects {
        reqwest::redirect::Policy::limited(10)
    } else {
        reqwest::redirect::Policy::none()
    };
    Ok(reqwest::blocking::Client::builder()
        .user_agent(concat!("smart-clock/", env!("CARGO_PKG_VERSION")))
        .connect_timeout(Duration::from_secs(15))
        .redirect(policy)
        .build()?)
}

/// The SHA-256 and size Hugging Face publishes for a stored (LFS) file, read from
/// the `x-linked-etag` / `x-linked-size` headers of its redirect.
fn published_checksum(url: &str) -> anyhow::Result<(String, Option<u64>)> {
    let resp = client(false)?
        .head(url)
        .timeout(Duration::from_secs(20))
        .send()
        .with_context(|| format!("can't reach {url}"))?;
    if resp.status().is_client_error() || resp.status().is_server_error() {
        bail!("HTTP {} for {url}", resp.status());
    }
    let header = |name: &str| {
        resp.headers()
            .get(name)
            .and_then(|v| v.to_str().ok())
            .map(|v| v.trim_matches('"').to_string())
    };
    let sha = header("x-linked-etag")
        .filter(|s| s.len() == 64 && s.bytes().all(|b| b.is_ascii_hexdigit()))
        .context("the download site didn't publish a checksum for this model")?;
    let size = header("x-linked-size").and_then(|s| s.parse().ok());
    Ok((sha.to_lowercase(), size))
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// Download `model` if it isn't there yet. `progress(done, total)` is called as
/// bytes arrive (`total` is 0 when unknown). Blocking: run it off the UI thread.
pub fn download(model: Model, mut progress: impl FnMut(u64, u64)) -> anyhow::Result<PathBuf> {
    let dest = model.path();
    if dest.is_file() {
        return Ok(dest);
    }
    std::fs::create_dir_all(models_dir())
        .with_context(|| format!("creating {}", models_dir().display()))?;
    let url = model.url();
    let (expected_sha, expected_size) = published_checksum(&url)?;

    tracing::info!(%url, "downloading Whisper model");
    let mut resp = client(true)?
        .get(&url)
        .send()
        .with_context(|| format!("can't reach {url}"))?
        .error_for_status()?;
    let total = expected_size.or(resp.content_length()).unwrap_or(0);
    let part = dest.with_extension("bin.part");
    let mut file = File::create(&part).with_context(|| format!("creating {}", part.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 256 * 1024];
    let mut done = 0u64;
    let result = (|| -> anyhow::Result<()> {
        loop {
            let n = resp.read(&mut buf).context("download interrupted")?;
            if n == 0 {
                break;
            }
            file.write_all(&buf[..n])?;
            hasher.update(&buf[..n]);
            done += n as u64;
            progress(done, total);
        }
        file.flush()?;
        Ok(())
    })();
    drop(file);
    if let Err(e) = result {
        let _ = std::fs::remove_file(&part);
        return Err(e);
    }
    let sha = hex(&hasher.finalize());
    if sha != expected_sha {
        let _ = std::fs::remove_file(&part);
        bail!(
            "the downloaded model failed its checksum check (expected {expected_sha}, got {sha})"
        );
    }
    std::fs::rename(&part, &dest).with_context(|| format!("saving {}", dest.display()))?;
    tracing::info!(path = %dest.display(), "Whisper model ready");
    Ok(dest)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        let m = Model::for_language(ModelSize::Base, "en");
        assert_eq!(m.file_name(), "ggml-base.en.bin");
        assert_eq!(
            m.url(),
            "https://huggingface.co/ggerganov/whisper.cpp/resolve/main/ggml-base.en.bin"
        );
        assert_eq!(
            Model::for_language(ModelSize::Small, "auto").file_name(),
            "ggml-small.bin"
        );
        assert_eq!(ModelSize::parse("MEDIUM"), ModelSize::Medium);
        assert_eq!(ModelSize::parse("huge"), ModelSize::Base);
        assert!(
            models_dir().ends_with("smart-clock/models")
                || models_dir().ends_with("smart-clock\\models")
        );
        assert_eq!(hex(&[0, 15, 255]), "000fff");
    }

    /// Downloads the tiny English model (~75 MB) and checks it:
    /// `cargo test -p voice live_download -- --ignored --nocapture`
    #[test]
    #[ignore]
    fn live_download() {
        let m = Model::for_language(ModelSize::Tiny, "en");
        let mut last = 0;
        let path = download(m, |done, total| {
            let pct = (done * 100).checked_div(total).unwrap_or(0);
            if pct >= last + 10 {
                println!("{pct}% of {total} bytes");
                last = pct;
            }
        })
        .unwrap();
        println!("saved to {}", path.display());
        assert!(path.is_file());
    }
}
