//! Filesystem locations shared by the PAM module, the `bleprox` CLI and the
//! build script.
//!
//! This module is intentionally dependency-free so `build.rs` can include it
//! through `#[path = "src/paths.rs"]` alongside `src/cli.rs` and generate the
//! man page and completions from the real command tree.

/// Default location of the configuration file.
///
/// Read by the PAM module on every authentication and used by `bleprox` as the
/// default value of its global `--config` option. Must stay writable only by
/// root (`0600 root:root`): it contains the master secret.
pub const DEFAULT_CONFIG_PATH: &str = "/etc/pam_ble_prox.toml";
