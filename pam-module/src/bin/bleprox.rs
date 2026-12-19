//! `bleprox` — the single management CLI for the BLE proximity PAM module.
//!
//! It folds every user-facing operation into one binary (see the repository
//! `AGENTS.md`): verify that a beacon is in range, render the pairing QR code,
//! wait for a device to pair, generate a fresh master secret, and calibrate the
//! RSSI threshold.
//!
//! ```text
//! bleprox check   [--config <PATH>]
//! bleprox qr      [--config <PATH>]
//! bleprox pair    [--timeout <SECS>] [--config <PATH>]
//! bleprox keygen  [--no-pair] [--config <PATH>]
//! bleprox rssi    [--duration <SECS>] [--config <PATH>]
//! bleprox --help
//! ```
//!
//! Unlike the PAM module, this binary is a normal CLI and may write to
//! `stdout`/`stderr`. The `--config` flag is accepted both before and after the
//! subcommand and defaults to `/etc/pam_ble_prox.toml`.
//!
//! Exit codes: `0` — success / beacon verified / paired; `1` — no beacon found
//! or pairing timed out; `2` — configuration, argument or scanning error.

use std::fmt;
use std::path::{Path, PathBuf};
use std::process::ExitCode;
use std::time::{Duration, Instant};

use pam_ble_prox::config::{Config, ConfigError, DEFAULT_CONFIG_PATH, SECRET_LEN};
use pam_ble_prox::crypto;
use pam_ble_prox::scanner::{self, ScanError};

/// Exit code returned when no valid beacon was found in time.
const EXIT_NO_BEACON: u8 = 1;

/// Exit code returned for configuration, argument or scanning errors.
const EXIT_ERROR: u8 = 2;

/// Default pairing window for `bleprox pair` / `bleprox keygen`, in seconds.
const DEFAULT_PAIR_SECS: u64 = 90;

/// Default calibration window for `bleprox rssi`, in seconds.
const DEFAULT_RSSI_SECS: u64 = 15;

/// Lowest sane RSSI floor (dBm) used by the calibrator so weak packets are
/// reported even when the configured threshold is much higher.
const RSSI_FLOOR: i16 = -100;

/// Help text shown for `--help`/`-h` and on argument errors.
const USAGE: &str = "\
bleprox — manage the BLE proximity PAM module

Usage:
    bleprox <COMMAND> [OPTIONS]

Commands:
    check     Verify that a valid beacon is currently in range
    qr        Print the master secret and render it as a QR code
    pair      Show the QR code and wait for a beacon (default 90 s)
    keygen    Generate a fresh master secret and store it in the config
    rssi      Report the RSSI of valid beacons for calibration

Options:
    --config <PATH>   Config file to use (default: /etc/pam_ble_prox.toml)
    -h, --help        Show this help

Command options:
    pair --timeout <SECS>     How long to wait for a beacon (default 90)
    keygen --no-pair          Only write the key; do not wait for pairing
    rssi --duration <SECS>    How long to calibrate (default 15)
";

/// Parsed command line.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Cli {
    command: Command,
    config_path: PathBuf,
}

/// A single `bleprox` subcommand and its options.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum Command {
    /// One-shot beacon presence check.
    Check,
    /// Render the master secret as a QR code.
    Qr,
    /// Show the QR code and wait for a valid beacon.
    Pair { timeout_secs: u64 },
    /// Generate and persist a fresh master secret.
    Keygen { pair: bool },
    /// Continuously report RSSI readings for calibration.
    Rssi { duration_secs: u64 },
    /// Print the usage text.
    Help,
}

impl Cli {
    /// Parses the arguments (excluding `argv[0]`).
    fn parse<I, S>(args: I) -> Result<Self, CliError>
    where
        I: IntoIterator<Item = S>,
        S: Into<String>,
    {
        let mut rest: Vec<String> = args.into_iter().map(Into::into).collect();
        let mut config_path = PathBuf::from(DEFAULT_CONFIG_PATH);

        // `--config` and `--help` are global: pull them out of the stream first
        // so they are accepted both before and after the subcommand.
        let mut index = 0;
        while index < rest.len() {
            let arg = rest[index].clone();

            if arg == "--help" || arg == "-h" {
                return Ok(Self {
                    command: Command::Help,
                    config_path,
                });
            }
            if arg == "--config" {
                let value = rest
                    .get(index + 1)
                    .ok_or(CliError::MissingValue("--config"))?;
                config_path = PathBuf::from(value);
                rest.drain(index..=index + 1);
                continue;
            }
            if let Some(value) = arg.strip_prefix("--config=") {
                if value.is_empty() {
                    return Err(CliError::MissingValue("--config"));
                }
                config_path = PathBuf::from(value);
                rest.remove(index);
                continue;
            }

            index += 1;
        }

        let mut rest = rest.into_iter();
        let name = rest.next().ok_or(CliError::MissingCommand)?;
        let tail: Vec<String> = rest.collect();

        let command = match name.as_str() {
            "check" => {
                expect_no_arguments(&tail)?;
                Command::Check
            }
            "qr" => {
                expect_no_arguments(&tail)?;
                Command::Qr
            }
            "pair" => Command::Pair {
                timeout_secs: parse_secs_option("--timeout", &tail, DEFAULT_PAIR_SECS)?,
            },
            "keygen" => Command::Keygen {
                pair: parse_no_pair(&tail)?,
            },
            "rssi" => Command::Rssi {
                duration_secs: parse_secs_option("--duration", &tail, DEFAULT_RSSI_SECS)?,
            },
            other => return Err(CliError::UnknownCommand(other.to_owned())),
        };

        Ok(Self {
            command,
            config_path,
        })
    }
}

/// Rejects any argument for a subcommand that takes none.
fn expect_no_arguments(args: &[String]) -> Result<(), CliError> {
    match args.first() {
        Some(arg) => Err(CliError::UnexpectedArgument(arg.clone())),
        None => Ok(()),
    }
}

/// Parses a single optional `--flag <SECS>` / `--flag=<SECS>` option.
fn parse_secs_option(flag: &'static str, args: &[String], default: u64) -> Result<u64, CliError> {
    let mut value = None;
    let mut index = 0;

    while index < args.len() {
        let arg = &args[index];

        if arg == flag {
            let raw = args.get(index + 1).ok_or(CliError::MissingValue(flag))?;
            value = Some(parse_secs(flag, raw)?);
            index += 2;
            continue;
        }
        if let Some(raw) = arg
            .strip_prefix(flag)
            .and_then(|rest| rest.strip_prefix('='))
        {
            value = Some(parse_secs(flag, raw)?);
            index += 1;
            continue;
        }

        return Err(CliError::UnexpectedArgument(arg.clone()));
    }

    Ok(value.unwrap_or(default))
}

/// Parses a whole number of seconds.
fn parse_secs(flag: &str, raw: &str) -> Result<u64, CliError> {
    raw.parse::<u64>().map_err(|_| CliError::InvalidValue {
        flag: flag.to_owned(),
        value: raw.to_owned(),
    })
}

/// Parses the boolean `--no-pair` flag for `keygen`. Pairing is on by default.
fn parse_no_pair(args: &[String]) -> Result<bool, CliError> {
    let mut pair = true;

    for arg in args {
        match arg.as_str() {
            "--no-pair" => pair = false,
            other => return Err(CliError::UnexpectedArgument(other.to_owned())),
        }
    }

    Ok(pair)
}

/// Everything that can go wrong while parsing the command line.
#[derive(Debug, Clone, PartialEq, Eq)]
enum CliError {
    /// No subcommand was given.
    MissingCommand,
    /// The subcommand is not one we know.
    UnknownCommand(String),
    /// A flag that needs a value was the last argument.
    MissingValue(&'static str),
    /// A numeric option did not parse.
    InvalidValue { flag: String, value: String },
    /// An argument was supplied where none was expected.
    UnexpectedArgument(String),
}

impl fmt::Display for CliError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::MissingCommand => write!(f, "no command given"),
            Self::UnknownCommand(name) => write!(f, "unknown command `{name}`"),
            Self::MissingValue(flag) => write!(f, "`{flag}` requires a value"),
            Self::InvalidValue { flag, value } => {
                write!(f, "`{flag}` expects a number of seconds, got `{value}`")
            }
            Self::UnexpectedArgument(arg) => write!(f, "unexpected argument `{arg}`"),
        }
    }
}

impl std::error::Error for CliError {}

/// Everything that can abort a `bleprox` command.
#[derive(Debug)]
enum Error {
    /// The configuration could not be loaded or written.
    Config(ConfigError),
    /// The proximity scan could not run.
    Scan(ScanError),
    /// The QR code could not be rendered.
    Qr(qr2term::QrError),
    /// A freshly generated secret was not valid hex (should never happen).
    Secret(hex::FromHexError),
    /// The system clock is set before the Unix epoch.
    ClockUnavailable,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Config(source) => write!(f, "{source}"),
            Self::Scan(source) => write!(f, "{source}"),
            Self::Qr(source) => write!(f, "failed to render the QR code: {source}"),
            Self::Secret(source) => write!(f, "generated secret is not valid hex: {source}"),
            Self::ClockUnavailable => write!(f, "system clock is set before the Unix epoch"),
        }
    }
}

impl std::error::Error for Error {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Config(source) => Some(source),
            Self::Scan(source) => Some(source),
            Self::Qr(source) => Some(source),
            Self::Secret(source) => Some(source),
            Self::ClockUnavailable => None,
        }
    }
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => code,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::from(EXIT_ERROR)
        }
    }
}

/// Parses the arguments and dispatches to the selected subcommand.
fn run() -> Result<ExitCode, Error> {
    let cli = match Cli::parse(std::env::args().skip(1)) {
        Ok(cli) => cli,
        Err(err) => {
            eprintln!("error: {err}");
            eprintln!();
            eprint!("{USAGE}");
            return Ok(ExitCode::from(EXIT_ERROR));
        }
    };

    match cli.command {
        Command::Help => {
            print!("{USAGE}");
            Ok(ExitCode::SUCCESS)
        }
        Command::Check => run_check(&load_config(&cli.config_path)?, &cli.config_path),
        Command::Qr => run_qr(&load_config(&cli.config_path)?),
        Command::Pair { timeout_secs } => run_pair(&load_config(&cli.config_path)?, timeout_secs),
        Command::Keygen { pair } => run_keygen(&cli.config_path, pair),
        Command::Rssi { duration_secs } => run_rssi(&load_config(&cli.config_path)?, duration_secs),
    }
}

/// Loads and validates the configuration.
fn load_config(path: &Path) -> Result<Config, Error> {
    Config::load_from(path).map_err(Error::Config)
}

/// `bleprox check`: one-shot beacon presence check.
fn run_check(config: &Config, path: &Path) -> Result<ExitCode, Error> {
    let Some(slot) = crypto::current_time_slot() else {
        return Err(Error::ClockUnavailable);
    };

    println!("config:      {}", path.display());
    println!("adapter:     {}", config.adapter);
    println!("min_rssi:    {} dBm", config.min_rssi);
    println!("timeout_ms:  {}", config.timeout_ms);
    println!();
    println!("time_slot:   {slot}");
    println!(
        "reference payload ({} bytes, hex) — paste into nRF Connect as \
         manufacturer data for company id 0x{:04X}:",
        crypto::PAYLOAD_LEN,
        crypto::COMPANY_ID,
    );
    println!(
        "  {}",
        hex::encode(crypto::build_payload(&config.secret, slot))
    );
    println!();
    println!("scanning for up to {} ms ...", config.timeout_ms);

    let started = Instant::now();
    match scanner::scan_once(config) {
        Ok(Some(rssi)) => {
            println!(
                "result: VERIFIED (RSSI: {rssi} dBm) after {:?}",
                started.elapsed()
            );
            Ok(ExitCode::SUCCESS)
        }
        Ok(None) => {
            println!(
                "result: NO BEACON (would fall back to the password) after {:?}",
                started.elapsed()
            );
            Ok(ExitCode::from(EXIT_NO_BEACON))
        }
        Err(err) => Err(Error::Scan(err)),
    }
}

/// `bleprox qr`: print the master secret and render it as a QR code.
fn run_qr(config: &Config) -> Result<ExitCode, Error> {
    let secret = config.secret_hex();
    println!("{secret}");
    println!();
    qr2term::print_qr(&secret).map_err(Error::Qr)?;
    Ok(ExitCode::SUCCESS)
}

/// `bleprox pair`: show the pairing material, then wait for a valid beacon.
fn run_pair(config: &Config, timeout_secs: u64) -> Result<ExitCode, Error> {
    print_pairing_material(config)?;
    println!();
    pair_until(config, timeout_secs)
}

/// Prints the raw secret and its QR code, plus the pairing hint.
fn print_pairing_material(config: &Config) -> Result<(), Error> {
    let secret = config.secret_hex();
    println!("{secret}");
    println!();
    qr2term::print_qr(&secret).map_err(Error::Qr)?;
    println!();
    println!("Scan this QR code in the Android app (Ctrl+C to cancel)...");
    Ok(())
}

/// Polls [`scanner::scan_once`] until a beacon is found or the deadline passes.
fn pair_until(config: &Config, timeout_secs: u64) -> Result<ExitCode, Error> {
    let deadline = Instant::now() + Duration::from_secs(timeout_secs);

    loop {
        if Instant::now() >= deadline {
            println!("Timed out after {timeout_secs} s without a valid beacon.");
            return Ok(ExitCode::from(EXIT_NO_BEACON));
        }

        match scanner::scan_once(config) {
            Ok(Some(rssi)) => {
                println!("PAIRED! Valid beacon detected (RSSI: {rssi} dBm).");
                return Ok(ExitCode::SUCCESS);
            }
            // Nothing valid this pass; keep listening until the deadline.
            Ok(None) => {}
            Err(err) => return Err(Error::Scan(err)),
        }
    }
}

/// `bleprox keygen`: generate a fresh secret, persist it, optionally pair.
fn run_keygen(config_path: &Path, pair: bool) -> Result<ExitCode, Error> {
    let secret_hex = Config::generate_secret_hex().map_err(Error::Config)?;

    // Keep any existing tuning when the file is already there; otherwise start
    // from the documented defaults (min_rssi -65, timeout_ms 600, hci0).
    let mut config = if config_path.exists() {
        Config::load_from(config_path).map_err(Error::Config)?
    } else {
        Config::from_toml_str(&format!(r#"secret_hex = "{secret_hex}""#)).map_err(Error::Config)?
    };

    let mut secret = [0u8; SECRET_LEN];
    hex::decode_to_slice(&secret_hex, &mut secret).map_err(Error::Secret)?;
    config.secret = secret;

    config.save_to(config_path).map_err(Error::Config)?;
    println!(
        "Generated a fresh master secret and wrote {}.",
        config_path.display()
    );

    if pair {
        println!();
        run_pair(&config, DEFAULT_PAIR_SECS)
    } else {
        println!();
        println!("{secret_hex}");
        Ok(ExitCode::SUCCESS)
    }
}

/// `bleprox rssi`: continuously report valid-beacon RSSI for calibration.
fn run_rssi(config: &Config, duration_secs: u64) -> Result<ExitCode, Error> {
    // Scan with a permissive floor so even weak packets are reported, but keep
    // the real secret so the HMAC check still gates every reading.
    let mut scanning = config.clone();
    scanning.min_rssi = RSSI_FLOOR;

    println!(
        "Calibrating RSSI for {duration_secs} s \
         (configured min_rssi: {} dBm; HMAC verification still enforced) ...",
        config.min_rssi
    );

    let deadline = Instant::now() + Duration::from_secs(duration_secs);

    loop {
        if Instant::now() >= deadline {
            return Ok(ExitCode::SUCCESS);
        }

        match scanner::scan_once(&scanning) {
            Ok(Some(rssi)) => {
                let verdict = if rssi >= config.min_rssi {
                    format!("PASS >= {} dBm", config.min_rssi)
                } else {
                    format!("TOO FAR < {} dBm", config.min_rssi)
                };
                println!("RSSI: {rssi} dBm  [{verdict}]");
            }
            Ok(None) => {}
            Err(err) => return Err(Error::Scan(err)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn parse(args: &[&str]) -> Cli {
        Cli::parse(args.iter().copied()).expect("arguments should parse")
    }

    #[test]
    fn parses_check() {
        let cli = parse(&["check"]);
        assert_eq!(cli.command, Command::Check);
        assert_eq!(cli.config_path, PathBuf::from(DEFAULT_CONFIG_PATH));
    }

    #[test]
    fn parses_qr() {
        assert_eq!(parse(&["qr"]).command, Command::Qr);
    }

    #[test]
    fn parses_pair_with_timeout() {
        assert_eq!(
            parse(&["pair", "--timeout", "30"]).command,
            Command::Pair { timeout_secs: 30 }
        );
    }

    #[test]
    fn parses_pair_default_timeout() {
        assert_eq!(
            parse(&["pair"]).command,
            Command::Pair {
                timeout_secs: DEFAULT_PAIR_SECS
            }
        );
    }

    #[test]
    fn parses_keygen_no_pair() {
        assert_eq!(
            parse(&["keygen", "--no-pair"]).command,
            Command::Keygen { pair: false }
        );
    }

    #[test]
    fn parses_keygen_pairs_by_default() {
        assert_eq!(parse(&["keygen"]).command, Command::Keygen { pair: true });
    }

    #[test]
    fn parses_rssi() {
        assert_eq!(
            parse(&["rssi"]).command,
            Command::Rssi {
                duration_secs: DEFAULT_RSSI_SECS
            }
        );
        assert_eq!(
            parse(&["rssi", "--duration", "5"]).command,
            Command::Rssi { duration_secs: 5 }
        );
    }

    #[test]
    fn parses_custom_config_before_and_after_command() {
        let before = parse(&["--config", "/custom/path", "check"]);
        let after = parse(&["check", "--config", "/custom/path"]);
        let equals = parse(&["pair", "--timeout", "30", "--config=/custom/path"]);

        for cli in [before, after, equals] {
            assert_eq!(cli.config_path, PathBuf::from("/custom/path"));
        }
    }

    #[test]
    fn parses_help_flag_anywhere() {
        assert_eq!(parse(&["--help"]).command, Command::Help);
        assert_eq!(parse(&["check", "-h"]).command, Command::Help);
    }

    #[test]
    fn rejects_unknown_command() {
        let err = Cli::parse(["frobnicate"]).expect_err("unknown command must fail");
        assert_eq!(err, CliError::UnknownCommand("frobnicate".to_owned()));
    }

    #[test]
    fn rejects_missing_command() {
        let err = Cli::parse(std::iter::empty::<String>()).expect_err("no command must fail");
        assert_eq!(err, CliError::MissingCommand);
    }

    #[test]
    fn rejects_missing_config_value() {
        let err = Cli::parse(["--config"]).expect_err("missing value must fail");
        assert_eq!(err, CliError::MissingValue("--config"));
    }

    #[test]
    fn rejects_non_numeric_timeout() {
        let err = Cli::parse(["pair", "--timeout", "soon"]).expect_err("bad value must fail");
        assert_eq!(
            err,
            CliError::InvalidValue {
                flag: "--timeout".to_owned(),
                value: "soon".to_owned(),
            }
        );
    }

    #[test]
    fn rejects_unexpected_arguments() {
        let err = Cli::parse(["check", "extra"]).expect_err("extra argument must fail");
        assert_eq!(err, CliError::UnexpectedArgument("extra".to_owned()));

        let err = Cli::parse(["keygen", "--bogus"]).expect_err("unknown flag must fail");
        assert_eq!(err, CliError::UnexpectedArgument("--bogus".to_owned()));
    }
}
