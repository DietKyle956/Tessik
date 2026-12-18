//! Boot configuration: strict `<TESSIK_HOME>/config.toml` plus env overrides.

use std::fs;
use std::io::Write;
use std::path::Path;

use serde::Deserialize;

use crate::error::HubError;
use crate::home::{self, file_exists_check};

/// Default hub name when no config or override supplies one.
pub const DEFAULT_HUB_NAME: &str = "Tessik";
/// Default port (ephemeral) when no config or override supplies one.
pub const DEFAULT_PORT: u16 = 0;

/// Default configuration file contents written when the file is absent.
pub const DEFAULT_CONFIG_TOML: &str = "hub_name = \"Tessik\"\nport = 0\n";

/// Resolved boot configuration.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct BootConfig {
    pub hub_name: String,
    pub port: u16,
    pub dev_origin: Option<String>,
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawConfig {
    #[serde(default)]
    hub_name: Option<String>,
    #[serde(default)]
    port: Option<u16>,
    #[serde(default)]
    dev_origin: Option<String>,
}

/// Ensure `<home>/config.toml` exists with default contents and mode 0600.
///
/// Refuses symlinks and non-regular files. Existing files have their mode
/// enforced to 0600 without rewriting their contents.
pub fn ensure_config_file(home: &Path) -> Result<(), HubError> {
    let path = home.join("config.toml");
    if !file_exists_check(&path)? {
        let mut options = fs::OpenOptions::new();
        options.write(true).create_new(true);
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            options.mode(0o600);
        }
        match options.open(&path) {
            Ok(mut file) => {
                home::enforce_file_mode(&path, 0o600)?;
                if let Err(err) = file
                    .write_all(DEFAULT_CONFIG_TOML.as_bytes())
                    .and_then(|()| file.sync_all())
                {
                    let _ = fs::remove_file(&path);
                    return Err(HubError::io("writing config.toml", err));
                }
                return Ok(());
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                file_exists_check(&path)?;
            }
            Err(err) => return Err(HubError::io("creating config.toml", err)),
        }
    }
    home::enforce_file_mode(&path, 0o600)
}

/// Read the config file, apply environment overrides, and validate.
pub fn load_boot_config(home: &Path) -> Result<BootConfig, HubError> {
    let path = home.join("config.toml");
    if !file_exists_check(&path)? {
        return Err(HubError::InvalidConfig(
            "config.toml is missing".to_string(),
        ));
    }
    let contents =
        fs::read_to_string(&path).map_err(|err| HubError::io("reading config.toml", err))?;
    let raw = parse_config_toml(&contents)?;
    apply_env_overrides(raw)
}

fn parse_config_toml(contents: &str) -> Result<BootConfig, HubError> {
    let raw: RawConfig = toml::from_str(contents)
        .map_err(|_| HubError::InvalidConfig("invalid config.toml".to_string()))?;
    let config = BootConfig {
        hub_name: raw.hub_name.unwrap_or_else(|| DEFAULT_HUB_NAME.to_string()),
        port: raw.port.unwrap_or(DEFAULT_PORT),
        dev_origin: raw.dev_origin,
    };
    validate_boot_config(config)
}

fn apply_env_overrides(mut config: BootConfig) -> Result<BootConfig, HubError> {
    if let Some(value) = env_var("TESSIK_HUB_NAME")? {
        config.hub_name = value;
    }
    if let Some(value) = env_var("TESSIK_PORT")? {
        config.port = value.parse::<u16>().map_err(|_| {
            HubError::InvalidConfig("port must be an integer from 0 to 65535".to_string())
        })?;
    }
    if let Some(value) = env_var("TESSIK_DEV_ORIGIN")? {
        config.dev_origin = Some(value);
    }
    validate_boot_config(config)
}

fn env_var(name: &str) -> Result<Option<String>, HubError> {
    match std::env::var(name) {
        Ok(value) => Ok(Some(value)),
        Err(std::env::VarError::NotPresent) => Ok(None),
        Err(std::env::VarError::NotUnicode(_)) => Err(HubError::InvalidConfig(format!(
            "{name} must be valid UTF-8"
        ))),
    }
}

fn validate_boot_config(config: BootConfig) -> Result<BootConfig, HubError> {
    if config.hub_name.trim().is_empty() {
        return Err(HubError::InvalidConfig(
            "hub_name must not be empty".to_string(),
        ));
    }
    if let Some(origin) = &config.dev_origin {
        validate_dev_origin(origin)?;
    }
    Ok(config)
}

/// Validate that `origin` is an exact `http://` or `https://` origin with a
/// host and optional port, and no path, query, fragment, userinfo, trailing
/// slash, or wildcard.
pub fn validate_dev_origin(origin: &str) -> Result<(), HubError> {
    let invalid = || {
        HubError::InvalidConfig(
            "dev_origin must be an exact http:// or https:// origin".to_string(),
        )
    };
    let authority = origin
        .strip_prefix("http://")
        .or_else(|| origin.strip_prefix("https://"))
        .ok_or_else(invalid)?;
    if authority.is_empty() {
        return Err(invalid());
    }
    if authority.chars().any(|c| {
        matches!(c, '/' | '?' | '#' | '@' | '*' | '\\' | '%') || c.is_whitespace() || c.is_control()
    }) {
        return Err(invalid());
    }

    let (host, port) = if let Some(rest) = authority.strip_prefix('[') {
        let close = rest.find(']').ok_or_else(invalid)?;
        let host = &rest[..close];
        if host.is_empty()
            || !host
                .chars()
                .all(|c| c.is_ascii_hexdigit() || matches!(c, ':' | '.'))
        {
            return Err(invalid());
        }
        let after = &rest[close + 1..];
        let port = if after.is_empty() {
            None
        } else {
            Some(after.strip_prefix(':').ok_or_else(invalid)?)
        };
        (host, port)
    } else {
        let mut parts = authority.split(':');
        let host = parts.next().ok_or_else(invalid)?;
        let port = parts.next();
        if parts.next().is_some() {
            return Err(invalid());
        }
        if host.is_empty()
            || host.starts_with('.')
            || host.ends_with('.')
            || host.starts_with('-')
            || host.ends_with('-')
            || host.contains("..")
            || !host
                .chars()
                .all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '.'))
        {
            return Err(invalid());
        }
        (host, port)
    };
    let _ = host;

    if let Some(port) = port {
        if port.is_empty() || !port.bytes().all(|b| b.is_ascii_digit()) {
            return Err(invalid());
        }
        let port_value = port.parse::<u16>().map_err(|_| invalid())?;
        if port_value == 0 {
            return Err(invalid());
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn accepts_exact_origins() {
        for origin in [
            "http://localhost:5173",
            "https://example.com",
            "http://127.0.0.1:8080",
            "http://[::1]:3000",
            "https://sub.example.com:443",
        ] {
            assert!(validate_dev_origin(origin).is_ok(), "{origin}");
        }
    }

    #[test]
    fn rejects_non_origins() {
        for origin in [
            "",
            "localhost:5173",
            "ftp://example.com",
            "http://example.com/",
            "http://example.com/path",
            "http://example.com?q=1",
            "http://example.com#frag",
            "http://user@example.com",
            "http://*.example.com",
            "http://example.com:",
            "http://example.com:0",
            "http://example.com:70000",
            "http://example.com:abc",
            "http://",
            "https://:443",
        ] {
            assert!(validate_dev_origin(origin).is_err(), "{origin}");
        }
    }

    #[test]
    fn rejects_unknown_and_secret_fields() {
        assert!(parse_config_toml("api_key = \"secret\"\n").is_err());
        assert!(parse_config_toml("token = \"secret\"\n").is_err());
    }

    #[test]
    fn parses_defaults_and_valid_overrides() {
        let config = parse_config_toml(DEFAULT_CONFIG_TOML).expect("defaults parse");
        assert_eq!(config.hub_name, DEFAULT_HUB_NAME);
        assert_eq!(config.port, 0);
        assert_eq!(config.dev_origin, None);

        let config = parse_config_toml(
            "hub_name = \"My Hub\"\nport = 9012\ndev_origin = \"http://localhost:3000\"\n",
        )
        .expect("valid config");
        assert_eq!(config.hub_name, "My Hub");
        assert_eq!(config.port, 9012);
        assert_eq!(config.dev_origin.as_deref(), Some("http://localhost:3000"));
    }

    #[test]
    fn rejects_empty_hub_name() {
        assert!(parse_config_toml("hub_name = \"\"\n").is_err());
        assert!(parse_config_toml("hub_name = \"   \"\n").is_err());
    }
}
