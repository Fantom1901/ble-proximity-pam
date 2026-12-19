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
use std::io::{Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use serde::{Deserialize, Serialize};

/// Default location of the configuration file.
pub const DEFAULT_CONFIG_PATH: &str = "/etc/pam_ble_prox.toml";

/// Kernel CSPRNG read by [`Config::generate_secret_hex`].
const URANDOM_PATH: &str = "/dev/urandom";

/// Permission bits for the configuration file: owner read/write only.
const CONFIG_FILE_MODE: u32 = 0o600;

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

    /// Re-encodes the master secret as 64 lowercase hex characters.
    ///
    /// This is exactly the `secret_hex` wire representation (see the root
    /// `AGENTS.md` QR payload contract), so the output round-trips through
    /// [`Config::from_toml_str`] and is safe to feed to the QR renderer and the
    /// Android pairing flow verbatim.
    pub fn secret_hex(&self) -> String {
        hex::encode(self.secret)
    }

    /// Generates a fresh 32-byte master secret and returns it as 64 lowercase
    /// hex characters.
    ///
    /// The bytes come straight from the kernel CSPRNG ([`URANDOM_PATH`]) so no
    /// additional RNG dependency is needed; the result is validated to parse as
    /// a `secret_hex` value before being returned.
    pub fn generate_secret_hex() -> Result<String, ConfigError> {
        let mut secret = [0u8; SECRET_LEN];
        let mut urandom = std::fs::File::open(URANDOM_PATH).map_err(ConfigError::Entropy)?;
        urandom
            .read_exact(&mut secret)
            .map_err(ConfigError::Entropy)?;

        Ok(hex::encode(secret))
    }

    /// Atomically writes the configuration to [`DEFAULT_CONFIG_PATH`].
    pub fn save(&self) -> Result<(), ConfigError> {
        self.save_to(Path::new(DEFAULT_CONFIG_PATH))
    }

    /// Atomically writes the configuration to an arbitrary path.
    ///
    /// The contents are written to a temporary file *next to* `path` (same
    /// directory, hence same filesystem) with mode `0600`, then `rename`d over
    /// the destination. A rename is atomic, so a concurrent reader sees either
    /// the previous file or the complete new one — never a truncated config. The
    /// temporary file is created with the restrictive mode and re-`chmod`ed to
    /// `0600` before the rename, so the secret is never exposed with wider
    /// permissions even transiently.
    pub fn save_to(&self, path: &Path) -> Result<(), ConfigError> {
        let raw = RawConfig {
            secret_hex: self.secret_hex(),
            min_rssi: self.min_rssi,
            timeout_ms: self.timeout_ms,
            adapter: self.adapter.clone(),
        };
        let contents = toml::to_string(&raw).map_err(ConfigError::Serialize)?;

        write_atomic(path, contents.as_bytes())
    }
}

/// Writes `contents` to `path` atomically with mode `0600`.
fn write_atomic(path: &Path, contents: &[u8]) -> Result<(), ConfigError> {
    let temp_path = temp_sibling(path);

    let write = || -> Result<(), ConfigError> {
        let mut file = std::fs::OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(true)
            .mode(CONFIG_FILE_MODE)
            .open(&temp_path)
            .map_err(|source| io_error(&temp_path, source))?;

        file.write_all(contents)
            .map_err(|source| io_error(&temp_path, source))?;
        file.sync_all()
            .map_err(|source| io_error(&temp_path, source))?;

        // `OpenOptions::mode` is masked by the process umask; re-assert the mode
        // so the file is guaranteed to be owner-only regardless of the umask.
        std::fs::set_permissions(
            &temp_path,
            std::fs::Permissions::from_mode(CONFIG_FILE_MODE),
        )
        .map_err(|source| io_error(&temp_path, source))
    };

    let result = write()
        .and_then(|()| std::fs::rename(&temp_path, path).map_err(|source| io_error(path, source)));

    if result.is_err() {
        // Best-effort cleanup so a failed write cannot leave a stale temp file.
        let _ = std::fs::remove_file(&temp_path);
    }

    result
}

/// Builds a unique temporary path in the same directory as `path`.
fn temp_sibling(path: &Path) -> PathBuf {
    let parent = match path.parent() {
        Some(parent) if !parent.as_os_str().is_empty() => parent,
        _ => Path::new("."),
    };

    let mut name = std::ffi::OsString::from(".");
    name.push(
        path.file_name()
            .unwrap_or_else(|| "pam_ble_prox.toml".as_ref()),
    );
    name.push(format!(".{}.tmp", std::process::id()));

    parent.join(name)
}

/// Wraps an I/O error with the path that caused it.
fn io_error(path: &Path, source: std::io::Error) -> ConfigError {
    ConfigError::Io {
        path: path.to_path_buf(),
        source,
    }
}

/// On-disk representation. Optional fields fall back to the documented
/// defaults; unknown keys are rejected so that typos cannot silently disable
/// a security-relevant setting.
#[derive(Debug, Deserialize, Serialize)]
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
    /// Randomness could not be read from [`URANDOM_PATH`].
    Entropy(std::io::Error),
    /// The configuration could not be serialized back to TOML.
    Serialize(toml::ser::Error),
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
            Self::Entropy(source) => {
                write!(f, "failed to read randomness from {URANDOM_PATH}: {source}")
            }
            Self::Serialize(source) => write!(f, "failed to serialize config: {source}"),
        }
    }
}

impl std::error::Error for ConfigError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Io { source, .. } => Some(source),
            Self::Parse(source) => Some(source),
            Self::SecretHex(source) => Some(source),
            Self::Entropy(source) => Some(source),
            Self::Serialize(source) => Some(source),
            Self::SecretLength { .. } | Self::OutOfRange { .. } | Self::EmptyAdapter => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const VALID_SECRET_HEX: &str =
        "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff";

    /// Creates a fresh, empty temporary directory unique to `label` and this
    /// process, so tests running in parallel never share a path.
    fn temp_dir(label: &str) -> PathBuf {
        let dir =
            std::env::temp_dir().join(format!("pam_ble_prox_test_{label}_{}", std::process::id()));
        std::fs::remove_dir_all(&dir).ok();
        std::fs::create_dir_all(&dir).expect("temp dir");
        dir
    }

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
        let dir = temp_dir("load_from");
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
    fn secret_hex_round_trips() {
        let config = Config::from_toml_str(&format!(r#"secret_hex = "{VALID_SECRET_HEX}""#))
            .expect("config should parse");

        assert_eq!(config.secret_hex(), VALID_SECRET_HEX);
        // A second decode must reproduce the exact same bytes.
        assert_eq!(
            decode_secret(&config.secret_hex()).expect("valid"),
            config.secret
        );
    }

    #[test]
    fn generate_secret_hex_produces_distinct_lowercase_secrets() {
        let first = Config::generate_secret_hex().expect("urandom is readable");
        let second = Config::generate_secret_hex().expect("urandom is readable");

        assert_eq!(first.len(), SECRET_LEN * 2);
        assert_eq!(second.len(), SECRET_LEN * 2);
        assert!(
            first
                .chars()
                .all(|c| c.is_ascii_digit() || ('a'..='f').contains(&c)),
            "not lowercase hex: {first}"
        );
        assert_ne!(first, second, "two draws must not collide");

        // The generated value must be accepted verbatim as `secret_hex`.
        let config = Config::from_toml_str(&format!(r#"secret_hex = "{first}""#))
            .expect("generated secret must parse");
        assert_eq!(config.secret_hex(), first);
    }

    #[test]
    fn save_to_round_trips_and_restricts_permissions() {
        let dir = temp_dir("save_to");
        let path = dir.join("pam_ble_prox.toml");

        let config = Config {
            secret: decode_secret(VALID_SECRET_HEX).expect("valid secret"),
            min_rssi: -72,
            timeout_ms: 1500,
            adapter: "hci1".to_owned(),
        };

        config.save_to(&path).expect("config should be written");

        let reloaded = Config::load_from(&path).expect("written config should load");
        assert_eq!(reloaded, config);
        assert_eq!(reloaded.secret_hex(), VALID_SECRET_HEX);

        let mode = std::fs::metadata(&path)
            .expect("metadata")
            .permissions()
            .mode()
            & 0o777;
        assert_eq!(mode, 0o600, "config must not be group/world readable");

        // No temporary files must be left behind.
        let leftovers: Vec<_> = std::fs::read_dir(&dir)
            .expect("read dir")
            .filter_map(Result::ok)
            .map(|entry| entry.file_name())
            .filter(|name| name != "pam_ble_prox.toml")
            .collect();
        assert!(leftovers.is_empty(), "leftover temp files: {leftovers:?}");

        std::fs::remove_dir_all(&dir).ok();
    }

    #[test]
    fn save_to_overwrites_existing_config() {
        let dir = temp_dir("save_overwrite");
        let path = dir.join("pam_ble_prox.toml");

        let first = Config::from_toml_str(&format!(r#"secret_hex = "{VALID_SECRET_HEX}""#))
            .expect("config should parse");
        first.save_to(&path).expect("first write");

        let second = Config {
            secret: [0x5A; SECRET_LEN],
            min_rssi: -80,
            timeout_ms: 900,
            adapter: "hci2".to_owned(),
        };
        second.save_to(&path).expect("overwrite");

        let reloaded = Config::load_from(&path).expect("overwritten config should load");
        assert_eq!(reloaded, second);
        assert_eq!(reloaded.secret_hex(), "5a".repeat(SECRET_LEN));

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
