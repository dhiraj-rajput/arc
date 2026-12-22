//! Network settings a user or operator can set without command-line flags: environment
//! variables and a `config.json` in the data directory. Command-line flags win over both.
//!
//! ```json
//! { "relay_urls": ["https://relay.example.org"], "relay_token": "...",
//!   "public_relays": true, "port": 7842 }
//! ```
//!
//! Environment: `ARC_RELAY_URL` (comma or space separated), `ARC_RELAY_TOKEN`,
//! `ARC_PUBLIC_RELAYS` (`false` to use only the custom relays), `ARC_PORT`.

use std::path::Path;

use serde::Deserialize;
use tracing::warn;

use crate::config::DaemonConfig;

/// File name inside the data directory.
const FILE_NAME: &str = "config.json";

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileSettings {
    #[serde(default)]
    relay_urls: Vec<String>,
    relay_token: Option<String>,
    public_relays: Option<bool>,
    port: Option<u16>,
}

/// Fills in what the command line left unset from the environment, then the config file.
pub(crate) fn with_user_settings(
    config: DaemonConfig,
    data_dir: &Path,
    env_get: impl Fn(&str) -> Option<String>,
) -> DaemonConfig {
    let path = data_dir.join(FILE_NAME);
    let file = match std::fs::read(&path) {
        Ok(bytes) => serde_json::from_slice::<FileSettings>(&bytes).unwrap_or_else(|err| {
            warn!(path = %path.display(), error = %err, "ignoring unreadable config file");
            FileSettings::default()
        }),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => FileSettings::default(),
        Err(err) => {
            warn!(path = %path.display(), error = %err, "failed reading config file; using defaults");
            FileSettings::default()
        }
    };
    merge(config, file, &env_get)
}

fn merge(
    mut config: DaemonConfig,
    file: FileSettings,
    env_get: &impl Fn(&str) -> Option<String>,
) -> DaemonConfig {
    let env = |key: &str| {
        env_get(key)
            .map(|v| v.trim().to_owned())
            .filter(|v| !v.is_empty())
    };

    if config.relay_urls.is_empty() {
        let from_env = env("ARC_RELAY_URL").map(|raw| split_urls(&raw));
        config.relay_urls = from_env.filter(|urls| !urls.is_empty()).unwrap_or_else(|| {
            file.relay_urls
                .iter()
                .filter_map(|u| clean_url(u, FILE_NAME))
                .collect()
        });
    }
    if config.relay_token.is_none() {
        config.relay_token = env("ARC_RELAY_TOKEN").or_else(|| {
            file.relay_token
                .map(|t| t.trim().to_owned())
                .filter(|t| !t.is_empty())
        });
    }
    // Only an explicit "off" changes the default; the command-line flag already did if given.
    if config.public_relay_fallback {
        let off = env("ARC_PUBLIC_RELAYS")
            .and_then(|v| parse_bool(&v))
            .or(file.public_relays)
            == Some(false);
        config.public_relay_fallback = !off;
    }
    if config.port.is_none() {
        let env_port = env("ARC_PORT").and_then(|v| parse_nonzero_port(&v));
        let file_port = file.port.and_then(|p| {
            if p == 0 {
                warn!("ignoring invalid port 0 in {FILE_NAME}");
                None
            } else {
                Some(p)
            }
        });
        config.port = env_port.or(file_port);
    }
    config
}

fn parse_nonzero_port(raw: &str) -> Option<u16> {
    match raw.parse::<u16>() {
        Ok(p) if p != 0 => Some(p),
        _ => {
            warn!(value = %raw, "ignoring invalid ARC_PORT (expected 1-65535)");
            None
        }
    }
}

fn split_urls(raw: &str) -> Vec<String> {
    raw.split([',', ' ', '\t', '\n'])
        .filter_map(|u| clean_url(u, "ARC_RELAY_URL"))
        .collect()
}

fn clean_url(raw: &str, source: &str) -> Option<String> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return None;
    }
    if trimmed.starts_with("https://") || trimmed.starts_with("http://") {
        Some(trimmed.to_owned())
    } else {
        warn!(
            source,
            url = %trimmed,
            "ignoring invalid relay URL (must start with http:// or https://)"
        );
        None
    }
}

fn parse_bool(raw: &str) -> Option<bool> {
    match raw.to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "on" => Some(true),
        "false" | "0" | "no" | "off" => Some(false),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    #![allow(clippy::expect_used)]
    use super::*;

    fn env_of(pairs: &'static [(&str, &str)]) -> impl Fn(&str) -> Option<String> {
        move |k| {
            pairs
                .iter()
                .find(|(key, _)| *key == k)
                .map(|(_, v)| (*v).to_owned())
        }
    }

    fn file(json: &str) -> FileSettings {
        serde_json::from_str(json).expect("valid settings json")
    }

    #[test]
    fn defaults_keep_public_relays_and_nothing_else() {
        let cfg = merge(
            DaemonConfig::default(),
            FileSettings::default(),
            &env_of(&[]),
        );
        assert_eq!(cfg.relay_urls.len(), 0);
        assert!(cfg.public_relay_fallback);
        assert_eq!(cfg.port, None);
        assert_eq!(cfg.relay_token, None);
    }

    #[test]
    fn environment_beats_the_file_and_the_command_line_beats_both() {
        let f =
            || file(r#"{"relay_urls":["https://file.example"],"port":1111,"relay_token":" f "}"#);
        let env = env_of(&[
            ("ARC_RELAY_URL", "https://a.example, https://b.example"),
            ("ARC_PORT", "2222"),
            ("ARC_RELAY_TOKEN", " tok "),
        ]);
        let cfg = merge(DaemonConfig::default(), f(), &env);
        assert_eq!(cfg.relay_urls, ["https://a.example", "https://b.example"]);
        assert_eq!(
            (cfg.port, cfg.relay_token.as_deref()),
            (Some(2222), Some("tok"))
        );

        let from_file = merge(DaemonConfig::default(), f(), &env_of(&[]));
        assert_eq!(from_file.relay_urls, ["https://file.example"]);
        assert_eq!(from_file.port, Some(1111));
        assert_eq!(from_file.relay_token.as_deref(), Some("f"));

        let cli = DaemonConfig {
            relay_urls: vec!["https://cli.example".to_owned()],
            port: Some(3333),
            ..DaemonConfig::default()
        };
        let cfg = merge(cli, f(), &env);
        assert_eq!(cfg.relay_urls, ["https://cli.example"]);
        assert_eq!(cfg.port, Some(3333));
    }

    #[test]
    fn invalid_env_port_zero_falls_back_to_valid_file_port() {
        let f = file(r#"{"port":1111}"#);
        let cfg = merge(DaemonConfig::default(), f, &env_of(&[("ARC_PORT", "0")]));
        assert_eq!(cfg.port, Some(1111));
    }

    #[test]
    fn public_relays_can_be_switched_off_but_junk_is_ignored() {
        let off = merge(
            DaemonConfig::default(),
            FileSettings::default(),
            &env_of(&[("ARC_PUBLIC_RELAYS", "off")]),
        );
        assert!(!off.public_relay_fallback);
        let junk = merge(
            DaemonConfig::default(),
            file(r#"{"relay_urls":["not-a-url"]}"#),
            &env_of(&[("ARC_PORT", "0"), ("ARC_PUBLIC_RELAYS", "maybe")]),
        );
        assert_eq!(junk.relay_urls.len(), 0);
        assert!(junk.public_relay_fallback);
        assert_eq!(junk.port, None);
    }
}
