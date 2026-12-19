# Changelog

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

## [0.3.2] - 2026-12-19

### Fixed

- Scanning no longer drops the user's active Bluetooth peripherals. The cache
  cleanup that runs before every scan (`sudo`, `bleprox check`, `bleprox pair`,
  `bleprox rssi`) used to call `remove_device` on *every* cached device, which
  forcibly disconnected connected or paired peripherals such as wireless
  headphones, mice and keyboards. The scanner now skips any device that is
  connected or paired (`BluezDevice::is_connected` / `is_paired`), since the
  beacon advertises in `ADV_NONCONN_IND` without pairing or connecting and can
  therefore never be one of them. Only inactive, unpaired cache entries are
  removed.

### Changed

- Component version bumped to `0.3.2` (`pam-module/Cargo.toml`).

## [0.3.1] - 2026-12-19

### Fixed

- Packaging no longer depends on `pam-module/target/release/assets/` being
  populated by the build script. `install.sh` and CI now run the new hidden
  `bleprox gen-assets <DIR>` command after the build, so a custom
  `CARGO_TARGET_DIR`, a non-default target triple or a stale Cargo cache cannot
  leave `bleprox.1` and the completion scripts missing. `build.rs` remains a
  best-effort convenience and now only emits a warning instead of failing the
  build.
- `install.sh` refreshes the man page index with `makewhatis` when it is
  available, so `man bleprox` resolves immediately on Arch Linux (`mandoc.db`).

### Changed

- Component version bumped to `0.3.1` (`pam-module/Cargo.toml`).

## [0.3.0] - 2026-12-19

### Added

- `bleprox qr --png [PATH]` and `bleprox pair --png [PATH]`: export the pairing
  QR code as a black-on-white PNG (12 px per module, 4-module quiet zone) so
  pairing no longer depends on a Unicode-capable terminal. `--png` alone writes
  `./bleprox-qr.png`, `--png PATH` writes to `PATH`. The file is written
  atomically with mode `0600`, and when the command runs through `sudo` its
  ownership is handed back to the invoking user (`SUDO_UID`/`SUDO_GID`) so it
  opens in any image viewer.
- Generated documentation and completions: `bleprox.1` plus `zsh`, `bash` and
  `fish` completion scripts, rendered at build time from the real command tree
  (`clap_mangen` / `clap_complete`) into `target/<profile>/assets/`.
  `install.sh` installs them so `man bleprox` and Tab completion work,
  `uninstall.sh` removes them again, and CI attaches them to the
  `pam-module-linux-x86_64` artifact.
- `bleprox completions <SHELL>` prints a completion script for `zsh`, `bash` or
  `fish` to stdout.

### Changed

- The `bleprox` argument parser moved to `clap` (derive). The command tree now
  lives in `src/cli.rs`, where the build script reuses it to render the man page
  and the completions. All existing subcommands and flags are unchanged, and the
  standard `--help`/`-h` and `--version`/`-V` now work, including after the
  subcommand.
- Component versions bumped to `0.3.0` (`pam-module/Cargo.toml`,
  `android-app` `versionCode = 4`).

## [0.2.1] - 2026-12-19

### Added

- Compact vector icons for the Android UI (copy, QR scanner, refresh, chevron),
  so the redesign needs no `material-icons-extended` dependency.

### Changed

- Redesigned the Android app around a dark, card-based layout: a near-black
  palette (`#0A0A0C` background, `#17171B` cards), a blue accent (`#3E91FF`)
  and 24 dp card rounding.
- Replaced the Start/Stop button with a master toggle card: tapping the whole
  card toggles the beacon and fills it with the soft accent colour while
  broadcasting.
- Moved the copy-to-clipboard action inside the secret field as an inline
  trailing icon, leaving exactly two action buttons (`Scan QR`, `Generate`).
- Component versions bumped to `0.2.1` (`pam-module/Cargo.toml`,
  `android-app` `versionCode = 3`).

## [0.2.0] - 2026-12-19

### Added

- Unified `bleprox` management CLI replacing the one-off `ble_prox_check` debug
  binary, with five subcommands: `check`, `pair`, `qr`, `keygen` and `rssi`.
- Terminal QR rendering via `qr2term`, used by `bleprox qr` and `bleprox pair`.
- Interactive pairing in `install.sh`: a freshly generated key is shown as a QR
  code and the installer waits for the phone to appear.
- Android **Scan QR** button backed by the Google Code Scanner (Google Play
  services). The scanned 64-character hex secret is validated, persisted and the
  beacon is started automatically — no second tap and no `CAMERA` permission.

### Changed

- The `pam-module` scanner now reports the measured RSSI (`scan_once`), which
  powers `bleprox pair` and `bleprox rssi`.
- Calibrating `min_rssi` no longer needs an external scanner app: `bleprox rssi`
  prints live RSSI readings with a `PASS` / `TOO FAR` verdict.
- Component versions bumped to `0.2.0` (`pam-module/Cargo.toml`,
  `android-app` `versionCode = 2`).

### Removed

- The `ble_prox_check` debug binary, folded into `bleprox`. `install.sh` and
  `uninstall.sh` remove any leftover copy.

## [0.1.0] - 2026-12-19

### Added

- Initial release: a Linux-PAM `auth` module (`libpam_ble_prox.so`) that verifies
  rotating BLE advertisements over BlueZ with a constant-time HMAC check and an
  RSSI proximity threshold, falling back to the password on any error.
- Android beacon app (Kotlin + Jetpack Compose) running a `ForegroundService`
  that broadcasts the rotating 24-byte manufacturer-specific payload.

[0.3.2]: https://github.com/Fantom1901/ble-proximity-pam/compare/v0.3.1...v0.3.2
[0.3.1]: https://github.com/Fantom1901/ble-proximity-pam/compare/v0.3.0...v0.3.1
[0.3.0]: https://github.com/Fantom1901/ble-proximity-pam/compare/v0.2.1...v0.3.0
[0.2.1]: https://github.com/Fantom1901/ble-proximity-pam/compare/v0.2.0...v0.2.1
[0.2.0]: https://github.com/Fantom1901/ble-proximity-pam/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/Fantom1901/ble-proximity-pam/releases/tag/v0.1.0
