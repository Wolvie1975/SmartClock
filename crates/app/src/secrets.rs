//! Secrets (API keys, tokens, passwords) live in the OS keyring, never in the database:
//! the Secret Service on Linux, Credential Manager on Windows.

use anyhow::{Context, Result};
use tokio::runtime::Builder;

#[cfg(target_os = "linux")]
pub use linux::{get, set};
#[cfg(windows)]
pub use windows::{get, set};

const APP: &str = "smart-clock";

#[cfg(windows)]
mod windows {
    use anyhow::{Context, Result};
    use keyring::{Entry, Error};

    fn entry(name: &str) -> Result<Entry> {
        Entry::new(super::APP, name).context("opening Windows Credential Manager")
    }

    pub async fn get(name: &str) -> Result<Option<String>> {
        match entry(name)?.get_password() {
            Ok(value) => Ok(Some(value)),
            Err(Error::NoEntry) => Ok(None),
            Err(e) => Err(e).context("reading a secret from Windows Credential Manager"),
        }
    }

    pub async fn set(name: &str, value: Option<&str>) -> Result<()> {
        let entry = entry(name)?;
        match value.filter(|value| !value.is_empty()) {
            Some(value) => entry
                .set_password(value)
                .context("saving a secret to Windows Credential Manager"),
            None => match entry.delete_credential() {
                Ok(()) | Err(Error::NoEntry) => Ok(()),
                Err(e) => Err(e).context("removing a secret from Windows Credential Manager"),
            },
        }
    }
}

#[cfg(target_os = "linux")]
mod linux {
    use super::APP;
    use anyhow::{Context, Result};
    use oo7::{Keyring, Secret};

    fn attributes(name: &str) -> [(&'static str, &str); 2] {
        [("app", APP), ("service", name)]
    }

    pub async fn get(name: &str) -> Result<Option<String>> {
        let keyring = Keyring::new().await.context("opening the system keyring")?;
        let items = keyring
            .search_items(&attributes(name))
            .await
            .context("searching the system keyring")?;
        let Some(item) = items.into_iter().next() else {
            return Ok(None);
        };
        let secret = item
            .secret()
            .await
            .context("reading a secret from the system keyring")?;
        secret
            .as_str()
            .map(str::to_owned)
            .map(Some)
            .ok_or_else(|| anyhow::anyhow!("system keyring secret is not valid UTF-8"))
    }

    pub async fn set(name: &str, value: Option<&str>) -> Result<()> {
        let keyring = Keyring::new().await.context("opening the system keyring")?;
        let attributes = attributes(name);
        match value.filter(|value| !value.is_empty()) {
            Some(value) => keyring
                .create_item(
                    &format!("Smart Clock · {name}"),
                    &attributes,
                    Secret::text(value),
                    true,
                )
                .await
                .context("saving a secret to the system keyring"),
            None => keyring
                .delete(&attributes)
                .await
                .context("removing a secret from the system keyring"),
        }
    }
}

pub fn get_blocking(name: &str) -> Result<Option<String>> {
    let runtime = Builder::new_current_thread()
        .enable_all()
        .build()
        .context("building keyring runtime")?;
    runtime.block_on(get(name))
}

pub fn set_blocking(name: &str, value: Option<&str>) -> Result<()> {
    let runtime = Builder::new_current_thread()
        .enable_all()
        .build()
        .context("building keyring runtime")?;
    runtime.block_on(set(name, value))
}
