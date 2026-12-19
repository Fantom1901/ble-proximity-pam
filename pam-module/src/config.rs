//! Configuration loading for the BLE proximity PAM module.
//!
//! The module reads its configuration from [`DEFAULT_CONFIG_PATH`]
//! (`/etc/pam_ble_prox.toml`). A documented reference file lives in the
//! repository root as `pam_ble_prox.example.toml`.
//!
//! Fail-safe contract (see `AGENTS.md`): any missing, unreadable or malformed
//! configuration MUST eventually result in `PAM_IGNORE` (fallback to the
//! standard password prompt). This module therefore never panics on bad input —
//! it reports a typed [`ConfigError`] that the caller logs via `syslog` and
//! turns into `PamError::IGNORE`.

use std::fmt;
use std::path::{Path, PathBuf};

use serde::Deserialize;

/// Default location of the configuration file.
pub const DEFAULT_CONFIG_PATH: &str = "/etc/pam_ble_prox.toml";

/// Length of the master secret in bytes. `secret_hex` must therefore be
/// `SECRET_LEN * 2 == 64` hex characters.
pub const SECRET_LEN: usize = 32;

/// Default minimum RSSI (dBm) a beacon must reach to be accepted.
pub const DEFAULT_MIN_RSSI: i16 = -65;

/// Default scan timeout in milliseconds.
pub const DEFAULT_TIMEOUT_MS: u64 = 600;

/// Default BlueZ adapter identifier.
pub const DEFAULT_ADAPTER: &str = "hci0";

/// Inclusive lower bound for a sane `min_rssi` value (dBm).
const MIN_RSSI_LOWER: i16 = -100;

/// Inclusive upper bound for a sane `min_rssi` value (dBm).
const MIN_RSSI_UPPER: i16 = 0;

/// Validated runtime configuration.
///
/// The secret is stored decoded, so downstream code never has to re-parse the
/// hex representation. `Debug` is implemented manually and redacts the secret.
#[derive(Clone, PartialEq, Eq)]
pub struct Config {
    /// 32-byte master secret, used as the HMAC-SHA256 key.
    pub secret: [u8; SECRET_LEN],
    /// Minimum RSSI (dBm) required for a beacon to be accepted.
    pub min_rssi: i16,
    /// How long to scan for a valid advertisement, in milliseconds.
    pub timeout_ms: u64,
    /// BlueZ adapter to scan on, e.g. `"hci0"`.
    pub adapter: String,
}

impl fmt::Debug for Config {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Config")
            .field("secret", &"<redacted>")
            .field("min_rssi", &self.min_rssi)
            .field("timeout_ms", &self.timeout_ms)
            .field("adapter", &self.adapter)
            .finish()
    }
}

impl Config {
    /// Loads the configuration from [`DEFAULT_CONFIG_PATH`].
    pub fn load() -> Result<Self, ConfigError> {
        Self::load_from(DEFAULT_CONFIG_PATH)
    }

    /// Loads and validates the configuration from an arbitrary path.
    pub fn load_from<P: AsRef<Path>>(path: P) -> Result<Self, ConfigError> {
        let path = path.as_ref();
        let contents = std::fs::read_to_string(path).map_err(|source| ConfigError::Io {
            path: path.to_path_buf(),
            source,
        })?;
        Self::from_toml_str(&contents)
    }

    /// Parses and validates the configuration from a TOML string.
    pub fn from_toml_str(contents: &str) -> Result<Self, ConfigError> {
        let raw: RawConfig = toml::from_str(contents).map_err(ConfigError::Parse)?;
        Self::from_raw(raw)
    }

    fn from_raw(raw: RawConfig) -> Result<Self, ConfigError> {
        let secret = decode_secret(&raw.secret_hex)?;

        if !(MIN_RSSI_LOWER..=MIN_RSSI_UPPER).contains(&raw.min_rssi) {
            return Err(ConfigError::OutOfRange {
                field: "min_rssi",
                reason: format!(
                    "must be within {MIN_RSSI_LOWER}..={MIN_RSSI_UPPER} dBm, got {}",
                    raw.min_rssi
                ),
            });
        }

        if raw.timeout_ms == 0 {
            return Err(ConfigError::OutOfRange {
                field: "timeout_ms",
                reason: "must be greater than 0".to_owned(),
            });
        }

        if raw.adapter.trim().is_empty() {
            return Err(ConfigError::EmptyAdapter);
        }

        Ok(Self {
            secret,
            min_rssi: raw.min_rssi,
            timeout_ms: raw.timeout_ms,
            adapter: raw.adapter,
        })
    }
}

/// On-disk representation. Optional fields fall back to the documented
/// defaults; unknown keys are rejected so that typos cannot silently disable
/// a security-relevant setting.
#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct RawConfig {
    secret_hex: String,
    #[serde(default = "default_min_rssi")]
    min_rssi: i16,
    #[serde(default = "default_timeout_ms")]
    timeout_ms: u64,
    #[serde(default = "default_adapter")]
    adapter: String,
}

fn default_min_rssi() -> i16 {
    DEFAULT_MIN_RSSI
}

fn default_timeout_ms() -> u64 {
    DEFAULT_TIMEOUT_MS
}

fn default_adapter() -> String {
    DEFAULT_ADAPTER.to_owned()
}

/// Decodes `secret_hex` (exactly 64 hex chars) into a 32-byte key.
fn decode_secret(secret_hex: &str) -> Result<[u8; SECRET_LEN], ConfigError> {
    if secret_hex.len() != SECRET_LEN * 2 {
        return Err(ConfigError::SecretLength {
            found: secret_hex.len(),
        });
    }

    let mut secret = [0u8; SECRET_LEN];
    hex::decode_to_slice(secret_hex, &mut secret).map_err(ConfigError::SecretHex)?;
    Ok(secret)
}

/// Everything that can go wrong while loading the configuration.
#[derive(Debug)]
pub enum ConfigError {
    /// The configuration file could not be read.
    Io {
        /// Path that failed to load.
        path: PathBuf,
        /// Underlying I/O error.
        source: std::io::Error,
    },
    /// The file was read but is not valid TOML or has the wrong shape.
    Parse(toml::de::Error),
    /// `secret_hex` is not exactly 64 characters long.
    SecretLength {
        /// Actual character count.
        found: usize,
    },
    /// `secret_hex` contains non-hexadecimal characters.
    SecretHex(hex::FromHexError),
    /// A numeric field is outside its accepted range.
    OutOfRange {
        /// Name of the offending field.
        field: &'static str,
        /// Human-readable explanation.
        reason: String,
    },
    /// `adapter` is empty or whitespace-only.
    EmptyAdapter,
}

impl fmt::Display for ConfigError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Io { path, source } => {
                write!(f, "failed to read config file {}: {source}", path.display())
            }
            Self::Parse(source) => write!(f, "malformed config file: {source}"),
            Self::SecretLength { found } => write!(
                f,
                "`secret_hex` must be exactly {} hex characters, got {found}",
                SECRET_LEN * 2
            ),
            Self::SecretHex(source) => {
                write!(f, "`secret_hex` is not valid hex: {source}")
            }
            Self::OutOfRange { field, reason } => {
                write!(f, "`{field}` is out of range: {reason}")
            }
            Self::EmptyAdapter => write!(f, "`adapter` must not be empty"),
        }
    }
}

impl std::error::Error for ConfigError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::Parse(source) => Some(source),
            Self::SecretHex(source) => Some(source),
            Self::SecretLength { .. } | Self::OutOfRange { .. } | Self::EmptyAdapter => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID_SECRET_HEX: &str =
        "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";

    #[test]
    fn parses_full_config() {
        let toml = format!(
            r#"
            secret_hex = "{VALID_SECRET_HEX}"
            min_rssi = -72
            timeout_ms = 1500
            adapter = "hci1"
            "#
        );

        let config = Config::from_toml_str(&toml).expect("config should parse");

        assert_eq!(config.secret[0], 0x00);
        assert_eq!(config.secret[1], 0x11);
        assert_eq!(config.secret[SECRET_LEN - 1], 0xff);
        assert_eq!(config.min_rssi, -72);
        assert_eq!(config.timeout_ms, 1500);
        assert_eq!(config.adapter, "hci1");
    }

    #[test]
    fn applies_documented_defaults() {
        let toml = format!(r#"secret_hex = "{VALID_SECRET_HEX}""#);

        let config = Config::from_toml_str(&toml).expect("config should parse");

        assert_eq!(config.min_rssi, DEFAULT_MIN_RSSI);
        assert_eq!(config.timeout_ms, DEFAULT_TIMEOUT_MS);
        assert_eq!(config.adapter, DEFAULT_ADAPTER);
    }

    #[test]
    fn accepts_uppercase_hex() {
        let expected = decode_secret(VALID_SECRET_HEX).expect("valid secret");

        let upper = VALID_SECRET_HEX.to_uppercase();
        let toml = format!(r#"secret_hex = "{upper}""#);

        let config = Config::from_toml_str(&toml).expect("uppercase hex should parse");

        assert_eq!(config.secret, expected);
    }

    #[test]
    fn rejects_missing_secret() {
        let err = Config::from_toml_str("min_rssi = -70").expect_err("secret is required");
        assert!(matches!(err, ConfigError::Parse(_)), "got {err:?}");
    }

    #[test]
    fn rejects_short_secret() {
        let err = Config::from_toml_str(r#"secret_hex = "0011223344""#)
            .expect_err("short secret must be rejected");
        assert!(
            matches!(err, ConfigError::SecretLength { found: 10 }),
            "got {err:?}"
        );
    }

    #[test]
    fn rejects_non_hex_secret() {
        let bad = "z".repeat(SECRET_LEN * 2);
        let toml = format!(r#"secret_hex = "{bad}""#);

        let err = Config::from_toml_str(&toml).expect_err("non-hex secret must be rejected");
        assert!(matches!(err, ConfigError::SecretHex(_)), "got {err:?}");
    }

    #[test]
    fn rejects_malformed_toml() {
        let err = Config::from_toml_str("this is not toml").expect_err("garbage must be rejected");
        assert!(matches!(err, ConfigError::Parse(_)), "got {err:?}");
    }

    #[test]
    fn rejects_unknown_fields() {
        let toml = format!(
            r#"
            secret_hex = "{VALID_SECRET_HEX}"
            min_rss = -70
            "#
        );

        let err = Config::from_toml_str(&toml).expect_err("typo must be rejected");
        assert!(matches!(err, ConfigError::Parse(_)), "got {err:?}");
    }

    #[test]
    fn rejects_out_of_range_rssi() {
        let toml = format!(
            r#"
            secret_hex = "{VALID_SECRET_HEX}"
            min_rssi = 5
            "#
        );

        let err = Config::from_toml_str(&toml).expect_err("positive RSSI must be rejected");
        assert!(
            matches!(
                err,
                ConfigError::OutOfRange {
                    field: "min_rssi",
                    ..
                }
            ),
            "got {err:?}"
        );
    }

    #[test]
    fn rejects_zero_timeout() {
        let toml = format!(
            r#"
            secret_hex = "{VALID_SECRET_HEX}"
            timeout_ms = 0
            "#
        );

        let err = Config::from_toml_str(&toml).expect_err("zero timeout must be rejected");
        assert!(
            matches!(
                err,
                ConfigError::OutOfRange {
                    field: "timeout_ms",
                    ..
                }
            ),
            "got {err:?}"
        );
    }

    #[test]
    fn rejects_empty_adapter() {
        let toml = format!(
            r#"
            secret_hex = "{VALID_SECRET_HEX}"
            adapter = "   "
            "#
        );

        let err = Config::from_toml_str(&toml).expect_err("blank adapter must be rejected");
        assert!(matches!(err, ConfigError::EmptyAdapter), "got {err:?}");
    }

    #[test]
    fn load_from_reads_file_and_reports_missing_paths() {
        let dir = std::env::temp_dir().join(format!("pam_ble_prox_test_{}", std::process::id()));
        std::fs::create_dir_all(&dir).expect("temp dir");
        let path = dir.join("pam_ble_prox.toml");
        std::fs::write(&path, format!(r#"secret_hex = "{VALID_SECRET_HEX}""#)).expect("write");

        let config = Config::load_from(&path).expect("config should load");
        assert_eq!(config.min_rssi, DEFAULT_MIN_RSSI);

        let missing = Config::load_from(dir.join("does_not_exist.toml"))
            .expect_err("missing file must be an error");
        assert!(matches!(missing, ConfigError::Io { .. }), "got {missing:?}");

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn shipped_example_template_is_valid() {
        let example = include_str!("../../pam_ble_prox.example.toml");
        let config = Config::from_toml_str(example).expect("example template must parse");

        assert_eq!(config.min_rssi, DEFAULT_MIN_RSSI);
        assert_eq!(config.timeout_ms, DEFAULT_TIMEOUT_MS);
        assert_eq!(config.adapter, DEFAULT_ADAPTER);
    }

    #[test]
    fn debug_redacts_secret() {
        let toml = format!(r#"secret_hex = "{VALID_SECRET_HEX}""#);
        let config = Config::from_toml_str(&toml).expect("config should parse");

        let rendered = format!("{config:?}");
        assert!(rendered.contains("<redacted>"), "got {rendered}");
        assert!(!rendered.contains(VALID_SECRET_HEX), "got {rendered}");
    }
}
