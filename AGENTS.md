# BLE Proximity PAM — Architecture & Protocol Contract

Monorepo for passwordless Linux authentication (PAM) via Android BLE beacon proximity.

## Repository Structure
- `pam-module/` — Rust `cdylib` (`libpam_ble_prox.so`) implementing Linux-PAM `auth` hooks via BlueZ (`bluer`).
- `pam-module/src/bin/bleprox.rs` — the single management CLI binary (`bleprox`), installed to `/usr/local/bin/bleprox`. It replaces the old one-off debug CLI: everything a user needs to inspect, provision and calibrate a beacon lives here.
- `android-app/` — Native Android app (Kotlin + Jetpack Compose) running a `ForegroundService` that broadcasts rotating cryptographic BLE advertisements.
- `pam_ble_prox.example.toml` — Reference configuration file for `/etc/pam_ble_prox.toml`.

## Management CLI (`bleprox`)
There is exactly one CLI entry point — no separate debug binaries. `bleprox` takes a subcommand:

- `check` — one-shot verification: derive the expected payload for the current `time_slot` and report whether a valid beacon is in range.
- `qr` — render the configured `secret_hex` as a QR code in the terminal (for pairing the Android app). `--png [PATH]` also saves it as a `0600` PNG file (default `./bleprox-qr.png`, `qrcode` matrix + `png` encoder, no `image` crate).
- `pair` — wait for a valid beacon and print the observed RSSI, so a key can be provisioned and the link confirmed in one step.
- `keygen` — generate a fresh 32-byte master secret and print it as 64 lowercase hex characters.
- `rssi` — continuously report the RSSI of valid beacons, for `min_rssi` calibration.
- `completions <SHELL>` — print a `zsh`/`bash`/`fish` completion script to stdout. The same scripts plus `bleprox.1` are generated at build time into `pam-module/target/<profile>/assets/`, or explicitly with the hidden `bleprox gen-assets <DIR>` command that `install.sh` and CI use.

### QR payload contract (STRICT)
The QR code MUST encode **only the raw 64-character lowercase hex `secret_hex`** — no `pam_ble_prox://` scheme, no JSON, no key/value wrapper, no trailing newline. Android therefore decodes the payload with a single `isValidSecret()`-style regex (`^[0-9a-f]{64}$`) and MUST NOT implement any QR-specific parsing logic. Any change to this payload shape has to be made on both sides in the same change.

## BLE Wire Protocol Contract (STRICT)
Both sides MUST implement this exact binary layout without deviation:
- **Advertising Type:** Legacy Non-Connectable Undirected (`ADV_NONCONN_IND`). No device name in payload (must fit within 31-byte legacy BLE limit).
- **AD Structure:** `Manufacturer Specific Data` only.
- **Company ID (Vendor ID):** `0xFFFF` (`u16`, Little-Endian in wire: `FF FF`).
- **Payload Length:** Exactly **24 bytes**:
  - `bytes[0..8]`: `time_slot` (`u64`, **Big-Endian**) = `floor(unix_timestamp_seconds / 5)`.
  - `bytes[8..24]`: `mac_tag` (`16 bytes`) = first 16 bytes of `HMAC-SHA256(key = master_secret_32_bytes, message = bytes[0..8])`.

## Security & Verification Rules
1. **No MAC Address Binding:** Android uses Resolvable Private Addresses (RPA) that rotate every ~15 minutes. Never filter or authenticate by MAC address; match strictly by Company ID `0xFFFF` and valid HMAC.
2. **Clock Drift Tolerance:** Verifier accepts `time_slot` within `[now_slot - 1, now_slot + 1]` (±5 seconds).
3. **Constant-Time Comparison:** Tag verification MUST use constant-time equality (`subtle::ConstantTimeEq`).
4. **Fail-Safe Default:** Any error, timeout, missing config, or out-of-range RSSI on the PAM side MUST return `PAM_IGNORE` (fallback to standard password), never `PAM_AUTH_ERR` or a panic.

## Git & Secrets Hygiene
- Never commit `pam_ble_prox.toml`, keys, or `.so`/`.apk` build artifacts.
- Keep `AGENTS.md` files updated if protocol constants change.
