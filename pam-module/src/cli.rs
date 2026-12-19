//! Command-line interface definition for the `bleprox` management binary.
//!
//! The parser lives in the library instead of `src/bin/bleprox.rs` so the very
//! same command tree can later be reused to generate a `man` page and shell
//! completions without duplicating any of the definitions.
//!
//! The doc comments below are user-facing text: they are rendered by `--help`
//! today and will become the body of the `man` page, so keep them accurate and
//! descriptive.

use std::path::PathBuf;

use clap::{Parser, Subcommand};

use crate::paths::DEFAULT_CONFIG_PATH;

/// Default pairing window for `bleprox pair` / `bleprox keygen`, in seconds.
pub const DEFAULT_PAIR_SECS: u64 = 90;

/// Default calibration window for `bleprox rssi`, in seconds.
pub const DEFAULT_RSSI_SECS: u64 = 15;

/// File name used by `--png` when no explicit path is given.
pub const DEFAULT_PNG_NAME: &str = "bleprox-qr.png";

/// Name of the installed binary; also the name of the man page and of the
/// generated shell completions.
pub const BIN_NAME: &str = "bleprox";

/// `bleprox` — manage the BLE proximity PAM module.
///
/// `bleprox` is the single management entry point for passwordless Linux
/// authentication via BLE beacon proximity. It verifies that the Android
/// companion app is broadcasting a valid rotating advertisement, renders the
/// master secret for pairing, provisions a fresh key and helps calibrate the
/// RSSI threshold used by the PAM module.
///
/// The `--config` option is global: it is accepted both before and after the
/// subcommand and defaults to `/etc/pam_ble_prox.toml`.
///
/// Exit codes: `0` — success / beacon verified / paired; `1` — no beacon found
/// or pairing timed out; `2` — configuration, argument or scanning error.
#[derive(Debug, Clone, PartialEq, Eq, Parser)]
#[command(
    name = BIN_NAME,
    version,
    about = "Manage the BLE proximity PAM module",
    propagate_version = true,
    disable_help_subcommand = true
)]
pub struct Cli {
    /// Config file to use instead of the system default.
    ///
    /// The file holds `secret_hex`, `min_rssi`, `timeout_ms` and `adapter`.
    #[arg(
        short = 'c',
        long = "config",
        global = true,
        value_name = "PATH",
        default_value = DEFAULT_CONFIG_PATH
    )]
    pub config: PathBuf,

    #[command(subcommand)]
    pub command: Commands,
}

/// A single `bleprox` subcommand.
#[derive(Debug, Clone, PartialEq, Eq, Subcommand)]
pub enum Commands {
    /// Verify that a valid beacon is currently in range.
    ///
    /// Derives the expected payload for the current `time_slot` (5 s window),
    /// prints it for reference and performs a single bounded scan. Exits with
    /// status `0` when a beacon passes HMAC verification and the configured
    /// `min_rssi` threshold, and with status `1` otherwise.
    Check,

    /// Print the master secret and render it as a QR code.
    ///
    /// The QR code encodes the raw 64-character lowercase hex `secret_hex` —
    /// no URI scheme, no JSON wrapper, no trailing newline — so the Android app
    /// can decode it with a single regex. With `--png` the same code is also
    /// saved as a grayscale PNG (mode `0600`) for scanning from a screen
    /// without a Unicode-capable terminal.
    Qr {
        /// Also save the QR code as a PNG file.
        ///
        /// `--png` without a value writes `./bleprox-qr.png`; `--png PATH`
        /// writes to `PATH`. The PNG is black on white with a 4-module quiet
        /// zone and is created with mode `0600`. Under `sudo` the file is
        /// handed back to the invoking `SUDO_UID`/`SUDO_GID` so it can be
        /// opened in an image viewer — delete it after scanning.
        #[arg(
            long,
            num_args = 0..=1,
            default_missing_value = DEFAULT_PNG_NAME,
            value_name = "PATH"
        )]
        png: Option<PathBuf>,
    },

    /// Show the QR code and wait for a valid beacon to pair.
    ///
    /// Prints the pairing material and then polls the scanner until a beacon
    /// with a valid HMAC is detected (status `0`) or the timeout expires
    /// (status `1`). The observed RSSI is printed, which confirms both the
    /// secret and the radio link. With `--png` the QR code is also saved as a
    /// PNG file, exactly like `bleprox qr --png`.
    Pair {
        /// How long to wait for a beacon, in seconds.
        #[arg(
            short = 't',
            long = "timeout",
            value_name = "SECS",
            default_value_t = DEFAULT_PAIR_SECS
        )]
        timeout_secs: u64,

        /// Also save the QR code as a PNG file.
        ///
        /// `--png` without a value writes `./bleprox-qr.png`; `--png PATH`
        /// writes to `PATH`. The PNG is black on white with a 4-module quiet
        /// zone and is created with mode `0600`. Under `sudo` the file is
        /// handed back to the invoking `SUDO_UID`/`SUDO_GID` so it can be
        /// opened in an image viewer — delete it after scanning.
        #[arg(
            long,
            num_args = 0..=1,
            default_missing_value = DEFAULT_PNG_NAME,
            value_name = "PATH"
        )]
        png: Option<PathBuf>,
    },

    /// Generate a fresh master secret and store it in the config.
    ///
    /// The secret is 32 bytes from the OS CSPRNG, printed as 64 lowercase hex
    /// characters. Unless `--no-pair` is given, the command then waits for a
    /// beacon exactly like `bleprox pair` so the new key can be confirmed.
    Keygen {
        /// Only write the key; do not wait for a beacon to pair.
        #[arg(long)]
        no_pair: bool,
    },

    /// Report the RSSI of valid beacons for `min_rssi` calibration.
    ///
    /// Polls the scanner until the duration elapses, printing every reading
    /// with a `PASS` / `TOO FAR` verdict relative to the configured `min_rssi`.
    /// HMAC verification is still enforced, so only your own beacon counts.
    Rssi {
        /// How long to calibrate, in seconds.
        #[arg(
            short = 'd',
            long = "duration",
            value_name = "SECS",
            default_value_t = DEFAULT_RSSI_SECS
        )]
        duration_secs: u64,
    },

    /// Print a shell completion script for bleprox.
    ///
    /// The generated script is written to stdout, so it can be sourced directly
    /// or dropped into the shell's completion directory, for example:
    /// `bleprox completions zsh > ~/.zfunc/_bleprox`. The same scripts are
    /// generated at build time into target/<profile>/assets/ and installed by
    /// install.sh.
    Completions {
        /// Shell to generate the completion script for.
        #[arg(value_enum)]
        shell: clap_complete::Shell,
    },

    /// Write the man page and the shell completions into DIR.
    ///
    /// Hidden maintenance command used by install.sh and CI to (re)generate
    /// `bleprox.1`, `_bleprox`, `bleprox.bash` and `bleprox.fish` explicitly,
    /// so the packaging never depends on the Cargo target directory or on the
    /// build script having run.
    #[command(hide = true)]
    GenAssets {
        /// Directory to write the generated files into (created if missing).
        #[arg(value_name = "DIR")]
        dir: PathBuf,
    },
}

#[cfg(test)]
mod tests {
    use clap::error::ErrorKind;

    use super::*;

    /// Parses `args` as if they were passed to the binary (`argv[0]` included).
    fn parse(args: &[&str]) -> Cli {
        Cli::try_parse_from(std::iter::once(BIN_NAME).chain(args.iter().copied()))
            .expect("arguments should parse")
    }

    /// Parses `args` expecting a clap error.
    fn parse_err(args: &[&str]) -> clap::Error {
        Cli::try_parse_from(std::iter::once(BIN_NAME).chain(args.iter().copied()))
            .expect_err("arguments should be rejected")
    }

    #[test]
    fn parses_check() {
        let cli = parse(&["check"]);
        assert_eq!(cli.command, Commands::Check);
        assert_eq!(cli.config, PathBuf::from(DEFAULT_CONFIG_PATH));
    }

    #[test]
    fn parses_qr() {
        assert_eq!(parse(&["qr"]).command, Commands::Qr { png: None });
    }

    #[test]
    fn parses_qr_png_without_path() {
        assert_eq!(
            parse(&["qr", "--png"]).command,
            Commands::Qr {
                png: Some(PathBuf::from(DEFAULT_PNG_NAME))
            }
        );
    }

    #[test]
    fn parses_qr_png_with_path() {
        assert_eq!(
            parse(&["qr", "--png", "/tmp/out.png"]).command,
            Commands::Qr {
                png: Some(PathBuf::from("/tmp/out.png"))
            }
        );
        // The global `--config` still works alongside the optional PNG value.
        let cli = parse(&["--config", "/custom/path", "qr", "--png", "/tmp/out.png"]);
        assert_eq!(cli.config, PathBuf::from("/custom/path"));
        assert_eq!(
            cli.command,
            Commands::Qr {
                png: Some(PathBuf::from("/tmp/out.png"))
            }
        );
    }

    #[test]
    fn parses_pair_png() {
        assert_eq!(
            parse(&["pair", "--png"]).command,
            Commands::Pair {
                timeout_secs: DEFAULT_PAIR_SECS,
                png: Some(PathBuf::from(DEFAULT_PNG_NAME))
            }
        );
        assert_eq!(
            parse(&["pair", "-t", "5", "--png", "/tmp/pair.png"]).command,
            Commands::Pair {
                timeout_secs: 5,
                png: Some(PathBuf::from("/tmp/pair.png"))
            }
        );
    }

    #[test]
    fn parses_pair_with_timeout() {
        assert_eq!(
            parse(&["pair", "--timeout", "30"]).command,
            Commands::Pair {
                timeout_secs: 30,
                png: None
            }
        );
        assert_eq!(
            parse(&["pair", "-t", "5"]).command,
            Commands::Pair {
                timeout_secs: 5,
                png: None
            }
        );
    }

    #[test]
    fn parses_pair_default_timeout() {
        assert_eq!(
            parse(&["pair"]).command,
            Commands::Pair {
                timeout_secs: DEFAULT_PAIR_SECS,
                png: None
            }
        );
    }

    #[test]
    fn parses_keygen_no_pair() {
        assert_eq!(
            parse(&["keygen", "--no-pair"]).command,
            Commands::Keygen { no_pair: true }
        );
    }

    #[test]
    fn parses_keygen_pairs_by_default() {
        assert_eq!(
            parse(&["keygen"]).command,
            Commands::Keygen { no_pair: false }
        );
    }

    #[test]
    fn parses_rssi() {
        assert_eq!(
            parse(&["rssi"]).command,
            Commands::Rssi {
                duration_secs: DEFAULT_RSSI_SECS
            }
        );
        assert_eq!(
            parse(&["rssi", "--duration", "5"]).command,
            Commands::Rssi { duration_secs: 5 }
        );
        assert_eq!(
            parse(&["rssi", "-d", "5"]).command,
            Commands::Rssi { duration_secs: 5 }
        );
    }

    #[test]
    fn parses_completions_for_each_supported_shell() {
        use clap_complete::Shell;

        for (name, shell) in [
            ("zsh", Shell::Zsh),
            ("bash", Shell::Bash),
            ("fish", Shell::Fish),
        ] {
            assert_eq!(
                parse(&["completions", name]).command,
                Commands::Completions { shell },
                "shell: {name}"
            );
        }
    }

    #[test]
    fn parses_hidden_gen_assets() {
        assert_eq!(
            parse(&["gen-assets", "/tmp/out"]).command,
            Commands::GenAssets {
                dir: PathBuf::from("/tmp/out")
            }
        );
    }

    #[test]
    fn gen_assets_is_hidden_from_help() {
        let help = parse_err(&["--help"]).to_string();
        assert!(
            !help.contains("gen-assets"),
            "hidden command leaked:\n{help}"
        );
    }

    #[test]
    fn gen_assets_requires_a_directory() {
        let err = parse_err(&["gen-assets"]);
        assert_eq!(err.kind(), ErrorKind::MissingRequiredArgument);
    }

    #[test]
    fn rejects_an_unknown_completion_shell() {
        let err = parse_err(&["completions", "tcsh"]);
        assert_eq!(err.kind(), ErrorKind::InvalidValue);
        assert!(err.to_string().contains("tcsh"), "{err}");
    }

    #[test]
    fn parses_custom_config_before_and_after_command() {
        let before = parse(&["--config", "/custom/path", "check"]);
        let after = parse(&["check", "--config", "/custom/path"]);
        let equals = parse(&["pair", "--timeout", "30", "--config=/custom/path"]);
        let short = parse(&["rssi", "-c", "/custom/path"]);

        for cli in [before, after, equals, short] {
            assert_eq!(cli.config, PathBuf::from("/custom/path"));
        }
    }

    #[test]
    fn parses_help_flag_anywhere() {
        for args in [
            &["--help"][..],
            &["-h"][..],
            &["check", "-h"][..],
            &["pair", "--help"][..],
        ] {
            let err = parse_err(args);
            assert_eq!(err.kind(), ErrorKind::DisplayHelp, "args: {args:?}");
        }
    }

    #[test]
    fn parses_version_flag() {
        for args in [&["--version"][..], &["-V"][..], &["check", "--version"][..]] {
            let err = parse_err(args);
            assert_eq!(err.kind(), ErrorKind::DisplayVersion, "args: {args:?}");
        }
    }

    #[test]
    fn help_text_lists_every_subcommand() {
        let help = parse_err(&["--help"]).to_string();
        for name in ["check", "qr", "pair", "keygen", "rssi", "completions"] {
            assert!(help.contains(name), "`{name}` missing from:\n{help}");
        }
        assert!(help.contains("--config"));
    }

    #[test]
    fn png_flag_is_only_available_on_qr_and_pair() {
        for args in [
            &["check", "--png"][..],
            &["keygen", "--png"][..],
            &["rssi", "--png"][..],
        ] {
            assert_eq!(
                parse_err(args).kind(),
                ErrorKind::UnknownArgument,
                "args: {args:?}"
            );
        }
    }

    #[test]
    fn png_help_documents_the_default_and_optional_value() {
        for args in [&["qr", "--help"][..], &["pair", "--help"][..]] {
            let help = parse_err(args).to_string();
            assert!(help.contains("--png"), "args: {args:?}:\n{help}");
            assert!(help.contains(DEFAULT_PNG_NAME), "args: {args:?}:\n{help}");
        }
    }

    #[test]
    fn rejects_unknown_command() {
        let err = parse_err(&["frobnicate"]);
        assert_eq!(err.kind(), ErrorKind::InvalidSubcommand);
        assert!(err.to_string().contains("frobnicate"));
    }

    #[test]
    fn rejects_missing_command() {
        let err = parse_err(&[]);
        // clap reports the missing required subcommand together with the help
        // text; the process still exits with the usage-error status (2).
        assert_eq!(
            err.kind(),
            ErrorKind::DisplayHelpOnMissingArgumentOrSubcommand
        );
    }

    #[test]
    fn rejects_missing_config_value() {
        let err = parse_err(&["--config"]);
        assert!(err.to_string().contains("--config"), "{err}");
    }

    #[test]
    fn rejects_non_numeric_timeout() {
        let err = parse_err(&["pair", "--timeout", "soon"]);
        assert_eq!(err.kind(), ErrorKind::ValueValidation);
        assert!(err.to_string().contains("soon"), "{err}");
    }

    #[test]
    fn rejects_unexpected_arguments() {
        let err = parse_err(&["check", "extra"]);
        assert_eq!(err.kind(), ErrorKind::UnknownArgument);

        let err = parse_err(&["keygen", "--bogus"]);
        assert_eq!(err.kind(), ErrorKind::UnknownArgument);
    }
}
