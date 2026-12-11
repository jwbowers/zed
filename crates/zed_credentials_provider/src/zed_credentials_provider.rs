use std::collections::HashMap;
use std::future::Future;
use std::path::PathBuf;
use std::pin::Pin;
use std::sync::{Arc, LazyLock};

use anyhow::Result;
use credentials_provider::CredentialsProvider;
use futures::FutureExt as _;
use gpui::{App, AsyncApp, Global};
use release_channel::ReleaseChannel;

/// An environment variable whose presence indicates that the system keychain
/// should be used in development.
///
/// By default, running Zed in development uses the development credentials
/// provider. Setting this environment variable allows you to interact with the
/// system keychain (for instance, if you need to test something).
///
/// Only works in development. Setting this environment variable in other
/// release channels is a no-op.
static ZED_DEVELOPMENT_USE_KEYCHAIN: LazyLock<bool> = LazyLock::new(|| {
    std::env::var("ZED_DEVELOPMENT_USE_KEYCHAIN").is_ok_and(|value| !value.is_empty())
});

pub struct ZedCredentialsProvider(pub Arc<dyn CredentialsProvider>);

impl Global for ZedCredentialsProvider {}

/// Returns the global [`CredentialsProvider`].
pub fn init_global(cx: &mut App) {
    let provider = new(cx);
    cx.set_global(ZedCredentialsProvider(provider));
}

pub fn global(cx: &App) -> Arc<dyn CredentialsProvider> {
    cx.try_global::<ZedCredentialsProvider>()
        .map(|provider| provider.0.clone())
        .unwrap_or_else(|| new(cx))
}

fn new(cx: &App) -> Arc<dyn CredentialsProvider> {
    let channel = ReleaseChannel::try_global(cx);
    if stores_credentials_in_file(
        channel,
        cfg!(debug_assertions),
        *ZED_DEVELOPMENT_USE_KEYCHAIN,
    ) {
        Arc::new(DevelopmentCredentialsProvider::new())
    } else {
        Arc::new(KeychainCredentialsProvider {
            entry_prefix: keychain_entry_prefix(channel),
        })
    }
}

/// In development we default to using the development credentials provider to avoid
/// getting spammed by relentless keychain access prompts.
///
/// A release build of the dev channel is an app that someone uses every day, so it gets
/// the keychain like every other app.
fn stores_credentials_in_file(
    channel: Option<ReleaseChannel>,
    is_debug_build: bool,
    use_keychain: bool,
) -> bool {
    channel == Some(ReleaseChannel::Dev) && is_debug_build && !use_keychain
}

/// Zed Dev sits beside the ordinary Zed on one machine. With entries of its own, signing
/// in or out of Zed Dev leaves the ordinary Zed signed in as it was.
fn keychain_entry_prefix(channel: Option<ReleaseChannel>) -> &'static str {
    if channel == Some(ReleaseChannel::Dev) {
        "zed-dev "
    } else {
        ""
    }
}

/// A credentials provider that stores credentials in the system keychain.
struct KeychainCredentialsProvider {
    entry_prefix: &'static str,
}

impl KeychainCredentialsProvider {
    fn entry(&self, url: &str) -> String {
        format!("{}{url}", self.entry_prefix)
    }
}

impl CredentialsProvider for KeychainCredentialsProvider {
    fn read_credentials<'a>(
        &'a self,
        url: &'a str,
        cx: &'a AsyncApp,
    ) -> Pin<Box<dyn Future<Output = Result<Option<(String, Vec<u8>)>>> + 'a>> {
        async move { cx.update(|cx| cx.read_credentials(&self.entry(url))).await }.boxed_local()
    }

    fn write_credentials<'a>(
        &'a self,
        url: &'a str,
        username: &'a str,
        password: &'a [u8],
        cx: &'a AsyncApp,
    ) -> Pin<Box<dyn Future<Output = Result<()>> + 'a>> {
        async move {
            cx.update(move |cx| cx.write_credentials(&self.entry(url), username, password))
                .await
        }
        .boxed_local()
    }

    #[cfg(target_os = "macos")]
    fn write_credentials_if_not_exists<'a>(
        &'a self,
        url: &'a str,
        username: &'a str,
        password: &'a [u8],
        cx: &'a AsyncApp,
    ) -> Pin<Box<dyn Future<Output = Result<bool>> + 'a>> {
        async move {
            cx.update(move |cx| {
                cx.write_credentials_if_not_exists(&self.entry(url), username, password)
            })
            .await
        }
        .boxed_local()
    }

    fn delete_credentials<'a>(
        &'a self,
        url: &'a str,
        cx: &'a AsyncApp,
    ) -> Pin<Box<dyn Future<Output = Result<()>> + 'a>> {
        async move {
            cx.update(move |cx| cx.delete_credentials(&self.entry(url)))
                .await
        }
        .boxed_local()
    }
}

/// A credentials provider that stores credentials in a local file.
///
/// This MUST only be used in development, as this is not a secure way of storing
/// credentials on user machines.
///
/// Its existence is purely to work around the annoyance of having to constantly
/// re-allow access to the system keychain when developing Zed.
struct DevelopmentCredentialsProvider {
    path: PathBuf,
}

impl DevelopmentCredentialsProvider {
    fn new() -> Self {
        let path = paths::config_dir().join("development_credentials");

        Self { path }
    }

    fn load_credentials(&self) -> Result<HashMap<String, (String, Vec<u8>)>> {
        let json = std::fs::read(&self.path)?;
        let credentials: HashMap<String, (String, Vec<u8>)> = serde_json::from_slice(&json)?;

        Ok(credentials)
    }

    fn save_credentials(&self, credentials: &HashMap<String, (String, Vec<u8>)>) -> Result<()> {
        let json = serde_json::to_string(credentials)?;
        std::fs::write(&self.path, json)?;

        Ok(())
    }
}

impl CredentialsProvider for DevelopmentCredentialsProvider {
    fn read_credentials<'a>(
        &'a self,
        url: &'a str,
        _cx: &'a AsyncApp,
    ) -> Pin<Box<dyn Future<Output = Result<Option<(String, Vec<u8>)>>> + 'a>> {
        async move {
            Ok(self
                .load_credentials()
                .unwrap_or_default()
                .get(url)
                .cloned())
        }
        .boxed_local()
    }

    fn write_credentials<'a>(
        &'a self,
        url: &'a str,
        username: &'a str,
        password: &'a [u8],
        _cx: &'a AsyncApp,
    ) -> Pin<Box<dyn Future<Output = Result<()>> + 'a>> {
        async move {
            let mut credentials = self.load_credentials().unwrap_or_default();
            credentials.insert(url.to_string(), (username.to_string(), password.to_vec()));

            self.save_credentials(&credentials)
        }
        .boxed_local()
    }

    fn delete_credentials<'a>(
        &'a self,
        url: &'a str,
        _cx: &'a AsyncApp,
    ) -> Pin<Box<dyn Future<Output = Result<()>> + 'a>> {
        async move {
            let mut credentials = self.load_credentials()?;
            credentials.remove(url);

            self.save_credentials(&credentials)
        }
        .boxed_local()
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const DEV: Option<ReleaseChannel> = Some(ReleaseChannel::Dev);
    const STABLE: Option<ReleaseChannel> = Some(ReleaseChannel::Stable);

    #[test]
    fn test_only_debug_builds_store_credentials_in_a_file() {
        // The file is plain text, so no app that people use may write to it.
        assert!(!stores_credentials_in_file(DEV, false, false));
        assert!(!stores_credentials_in_file(STABLE, false, false));
        assert!(!stores_credentials_in_file(STABLE, true, false));
        assert!(!stores_credentials_in_file(None, true, false));

        assert!(stores_credentials_in_file(DEV, true, false));
        assert!(!stores_credentials_in_file(DEV, true, true));
    }

    #[test]
    fn test_zed_dev_and_zed_have_separate_keychain_entries() {
        let entry = |channel| {
            KeychainCredentialsProvider {
                entry_prefix: keychain_entry_prefix(channel),
            }
            .entry("https://zed.dev")
        };
        // Changing the ordinary Zed's entry would sign out everyone who uses it.
        assert_eq!(entry(STABLE), "https://zed.dev");
        assert_ne!(entry(DEV), entry(STABLE));
    }
}
