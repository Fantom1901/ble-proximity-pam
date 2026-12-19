//! Debug CLI for manually verifying the BLE proximity stack from a terminal,
//! before installing `libpam_ble_prox.so` into `/etc/pam.d/`.
//!
//! Usage:
//!
//! ```text
//! sudo ble_prox_check [CONFIG_PATH]
//! ```
//!
//! `CONFIG_PATH` defaults to `/etc/pam_ble_prox.toml`.
//!
//! It prints the current time slot and the reference 24-byte advertisement for
//! that slot, so the payload can be pasted into nRF Connect on the phone to
//! test the verifier without the Android app. Then it runs the same proximity
//! scan the PAM module performs and reports the outcome and the elapsed time.
//!
//! Exit codes: `0` — verified; `1` — no beacon found; `2` — error.

use std::process::ExitCode;
use std::time::Instant;

use pam_ble_prox::config::{Config, DEFAULT_CONFIG_PATH};
use pam_ble_prox::{crypto, scanner};

/// Exit code returned when no valid beacon was found in time.
const EXIT_NO_BEACON: u8 = 1;

/// Exit code returned for configuration, clock or scanning errors.
const EXIT_ERROR: u8 = 2;

fn main() -> ExitCode {
    let path = std::env::args()
        .nth(1)
        .unwrap_or_else(|| DEFAULT_CONFIG_PATH.to_owned());

    let config = match Config::load_from(&path) {
        Ok(config) => config,
        Err(err) => {
            eprintln!("error: {err}");
            return ExitCode::from(EXIT_ERROR);
        }
    };

    let Some(slot) = crypto::current_time_slot() else {
        eprintln!("error: system clock is set before the Unix epoch");
        return ExitCode::from(EXIT_ERROR);
    };

    println!("config:      {path}");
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
    let outcome = scanner::check_proximity(&config);
    let elapsed = started.elapsed();

    match outcome {
        Ok(true) => {
            println!("result: VERIFIED (valid beacon in range) after {elapsed:?}");
            ExitCode::SUCCESS
        }
        Ok(false) => {
            println!("result: NO BEACON (would fall back to the password) after {elapsed:?}");
            ExitCode::from(EXIT_NO_BEACON)
        }
        Err(err) => {
            eprintln!("result: ERROR after {elapsed:?}: {err}");
            ExitCode::from(EXIT_ERROR)
        }
    }
}
