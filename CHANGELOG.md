# Changelog

All notable changes to this project are documented in this file.

The format is based on [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and this project adheres to [Semantic Versioning](https://semver.org/spec/v2.0.0.html).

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

[0.2.1]: https://github.com/Fantom1901/ble-proximity-pam/compare/v0.2.0...v0.2.1
[0.2.0]: https://github.com/Fantom1901/ble-proximity-pam/compare/v0.1.0...v0.2.0
[0.1.0]: https://github.com/Fantom1901/ble-proximity-pam/releases/tag/v0.1.0
