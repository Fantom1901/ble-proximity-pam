# BLE Proximity PAM

Passwordless Linux PAM authentication using a rotating cryptographic BLE advertisement from an Android companion app.

## Architecture
- **`pam-module/`** — Rust `cdylib` (`libpam_ble_prox.so`) implementing PAM `auth` hooks via BlueZ (`bluer`) with RSSI thresholding and constant-time HMAC-SHA256 verification.
- **`android-app/`** — Native Kotlin + Jetpack Compose app running a `ForegroundService` (`connectedDevice`) that broadcasts a 24-byte `ManufacturerData` payload (`0xFFFF`) rotating every 5 seconds.

## Quick Setup
1. Build PAM module: `cd pam-module && cargo build --release --all-targets`
2. Install library: `sudo install -m 0755 -o root -g root target/release/libpam_ble_prox.so /usr/lib/security/pam_ble_prox.so`
3. Copy `pam_ble_prox.example.toml` to `/etc/pam_ble_prox.toml` (`chmod 0600`) and paste the 64-char hex secret from the Android app.
4. Add `auth sufficient pam_ble_prox.so` to the top of `/etc/pam.d/sudo` or `/etc/pam.d/hyprlock`.
