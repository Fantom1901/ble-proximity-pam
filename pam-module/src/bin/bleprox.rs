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
//! bleprox --version
//! ```
//!
//! The command tree itself lives in [`pam_ble_prox::cli`] (a `clap` derive
//! definition) so it can be reused for man-page and completion generation. The
//! `--config` flag is global: it is accepted both before and after the
//! subcommand and defaults to `/etc/pam_ble_prox.toml`.
//!
//! Unlike the PAM module, this binary is a normal CLI and may write to
//! `stdout`/`stderr`.
//!
//! Exit codes: `0` — success / beacon verified / paired; `1` — no beacon found
//! or pairing timed out; `2` — configuration, argument or scanning error.

use std::fmt;
use std::io::Write;
use std::path::Path;
use std::process::ExitCode;
use std::time::{Duration, Instant};

use clap::{CommandFactory, Parser};
use clap_complete::Shell;
use pam_ble_prox::cli::{BIN_NAME, Cli, Commands, DEFAULT_PAIR_SECS};
use pam_ble_prox::config::{Config, ConfigError, SECRET_LEN};
use pam_ble_prox::crypto;
use pam_ble_prox::qr_png::{self, QrPngError};
use pam_ble_prox::scanner::{self, ScanError};

/// Exit code returned when no valid beacon was found in time.
const EXIT_NO_BEACON: u8 = 1;

/// Exit code returned for configuration, argument or scanning errors.
const EXIT_ERROR: u8 = 2;

/// Lowest sane RSSI floor (dBm) used by the calibrator so weak packets are
/// reported even when the configured threshold is much higher.
const RSSI_FLOOR: i16 = -100;

/// Everything that can abort a `bleprox` command.
#[derive(Debug)]
enum Error {
    /// The configuration could not be loaded or written.
    Config(ConfigError),
    /// The proximity scan could not run.
    Scan(ScanError),
    /// The QR code could not be rendered.
    Qr(qr2term::QrError),
    /// The QR code PNG could not be written.
    QrPng(QrPngError),
    /// A freshly generated secret was not valid hex (should never happen).
    Secret(hex::FromHexError),
    /// Writing to stdout failed (e.g. the reader went away).
    Io(std::io::Error),
    /// The system clock is set before the Unix epoch.
    ClockUnavailable,
}

impl fmt::Display for Error {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Config(source) => write!(f, "{source}"),
            Self::Scan(source) => write!(f, "{source}"),
            Self::Qr(source) => write!(f, "failed to render the QR code: {source}"),
            Self::QrPng(source) => write!(f, "failed to write the QR code PNG: {source}"),
            Self::Secret(source) => write!(f, "generated secret is not valid hex: {source}"),
            Self::Io(source) => write!(f, "failed to write to stdout: {source}"),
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
            Self::QrPng(source) => Some(source),
            Self::Secret(source) => Some(source),
            Self::Io(source) => Some(source),
            Self::ClockUnavailable => None,
        }
    }
}

fn main() -> ExitCode {
    // `clap` owns `--help`/`--version` (exit code 0) and usage errors
    // (exit code 2), matching the exit-code contract above.
    let cli = Cli::parse();

    match run(cli) {
        Ok(code) => code,
        Err(err) => {
            eprintln!("error: {err}");
            ExitCode::from(EXIT_ERROR)
        }
    }
}

/// Dispatches the parsed command line to the selected subcommand.
fn run(cli: Cli) -> Result<ExitCode, Error> {
    let Cli {
        config: config_path,
        command,
    } = cli;
    let path = config_path.as_path();

    match command {
        Commands::Check => run_check(&load_config(path)?, path),
        Commands::Qr { png } => run_qr(&load_config(path)?, png.as_deref()),
        Commands::Pair { timeout_secs, png } => {
            run_pair(&load_config(path)?, timeout_secs, png.as_deref())
        }
        Commands::Keygen { no_pair } => run_keygen(path, !no_pair),
        Commands::Rssi { duration_secs } => run_rssi(&load_config(path)?, duration_secs),
        Commands::Completions { shell } => run_completions(shell),
        Commands::GenAssets { dir } => run_gen_assets(&dir),
    }
}

/// `bleprox completions`: print a shell completion script to stdout.
///
/// The script is generated from the same [`Cli`] definition the binary parses,
/// so it never drifts from the real command tree. It is buffered first so that
/// piping into `head` (a closed stdout) ends quietly instead of panicking.
fn run_completions(shell: Shell) -> Result<ExitCode, Error> {
    let mut command = Cli::command();
    let mut script = Vec::new();
    clap_complete::generate(shell, &mut command, BIN_NAME, &mut script);

    let mut stdout = std::io::stdout().lock();
    match stdout.write_all(&script).and_then(|()| stdout.flush()) {
        Ok(()) => Ok(ExitCode::SUCCESS),
        Err(err) if err.kind() == std::io::ErrorKind::BrokenPipe => Ok(ExitCode::SUCCESS),
        Err(err) => Err(Error::Io(err)),
    }
}

/// `bleprox gen-assets`: write the man page and completions into `dir`.
///
/// Deterministic replacement for relying on `build.rs`: `install.sh` and CI
/// call this after the build so packaging works no matter where Cargo put its
/// target directory. The files are rendered from the very same [`Cli`]
/// definition this binary parses.
fn run_gen_assets(dir: &Path) -> Result<ExitCode, Error> {
    std::fs::create_dir_all(dir).map_err(Error::Io)?;

    let mut man_page = Vec::new();
    clap_mangen::Man::new(Cli::command())
        .render(&mut man_page)
        .map_err(Error::Io)?;
    let man_path = dir.join(format!("{BIN_NAME}.1"));
    std::fs::write(&man_path, man_page).map_err(Error::Io)?;
    println!("Saved man page to {}", man_path.display());

    for shell in [Shell::Zsh, Shell::Bash, Shell::Fish] {
        let path = clap_complete::generate_to(shell, &mut Cli::command(), BIN_NAME, dir)
            .map_err(Error::Io)?;
        println!("Saved {shell} completions to {}", path.display());
    }

    Ok(ExitCode::SUCCESS)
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
fn run_qr(config: &Config, png: Option<&Path>) -> Result<ExitCode, Error> {
    let secret = config.secret_hex();
    println!("{secret}");
    println!();
    print_terminal_qr(&secret, png)?;
    if let Some(path) = png {
        println!();
        save_qr_png(&secret, path)?;
    }
    Ok(ExitCode::SUCCESS)
}

/// Prints the QR code for `secret` to the terminal.
///
/// A `--png` export must work on terminals that cannot render Unicode block
/// characters, so a rendering failure is only fatal when no PNG was requested.
fn print_terminal_qr(secret: &str, png: Option<&Path>) -> Result<(), Error> {
    match qr2term::print_qr(secret) {
        Ok(()) => Ok(()),
        Err(err) if png.is_some() => {
            eprintln!("warning: cannot draw the QR code in this terminal ({err}); using the PNG");
            Ok(())
        }
        Err(err) => Err(Error::Qr(err)),
    }
}

/// Writes the pairing QR code to `path` as a PNG and reports the location.
fn save_qr_png(secret: &str, path: &Path) -> Result<(), Error> {
    qr_png::write_qr_png(secret, path).map_err(Error::QrPng)?;
    println!(
        "Saved QR code PNG to {} (mode 0600 — delete this file after scanning).",
        path.display()
    );
    Ok(())
}

/// `bleprox pair`: show the pairing material, then wait for a valid beacon.
fn run_pair(config: &Config, timeout_secs: u64, png: Option<&Path>) -> Result<ExitCode, Error> {
    print_pairing_material(config, png)?;
    println!();
    pair_until(config, timeout_secs)
}

/// Prints the raw secret and its QR code, plus the pairing hint.
fn print_pairing_material(config: &Config, png: Option<&Path>) -> Result<(), Error> {
    let secret = config.secret_hex();
    println!("{secret}");
    println!();
    print_terminal_qr(&secret, png)?;
    println!();
    if let Some(path) = png {
        save_qr_png(&secret, path)?;
        println!();
    }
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
        run_pair(&config, DEFAULT_PAIR_SECS, None)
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
