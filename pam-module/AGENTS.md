# PAM Module (`pam-module`) — Agent Instructions

## Tech Stack
- **Language:** Rust (edition 2021+), `crate-type = ["cdylib"]`, output `libpam_ble_prox.so`.
- **Crates:** `pamsm`, `bluer` (features: `bluetoothd`, `id`), `tokio` (features: `rt`, `time`, `macros`), `hmac`, `sha2`, `subtle`, `hex`, `serde` (feature: `derive`), `toml`, `libc` (for `syslog`).

## Critical Implementation Rules
1. **FFI & Panic Safety:**
   - Wrap the entire `pam_sm_authenticate` entrypoint in `std::panic::catch_unwind`. A panic crossing into C/PAM will crash `sudo` or `hyprlock`.
   - Never print to `stdout` or `stderr` (corrupts PAM conversations). Log errors/warnings exclusively via `libc::syslog` (`LOG_AUTHPRIV`).
   - Implement `pam_sm_setcred` returning `PamError::IGNORE`.
2. **Configuration (`/etc/pam_ble_prox.toml`):**
   - Fields: `secret_hex` (64 hex chars -> 32 bytes), `min_rssi` (`i16`, default `-65`), `timeout_ms` (`u64`, default `600`), `adapter` (`String`, default `"hci0"`).
   - Missing/unreadable/malformed config -> log warning to syslog and return `PamError::IGNORE`.
3. **BlueZ / `bluer` Scanner Specifics:**
   - Target hardware adapter is Actions ATS2851 (USB `10d7:b012`, BT 5.3). Do NOT attempt BR/EDR pairing/bonding; use passive LE scanning only.
   - Build a single-threaded Tokio runtime (`Builder::new_current_thread().enable_all().build()`) locally per auth call so no background threads linger in the host process.
   - Before starting discovery, clear cached devices on the adapter (`adapter.remove_device(addr)`) to prevent authenticating against stale BlueZ cached RSSI/ManufacturerData.
   - Set `DiscoveryFilter { transport: DiscoveryTransport::Le, duplicate_data: false, ..Default::default() }`.
   - Subscribe to `adapter.discover_devices_with_changes().await` inside `tokio::time::timeout`. Inspect both `DeviceAdded` and `DeviceProperty::ManufacturerData` / `DeviceProperty::Rssi` updates.
   - Stop discovery immediately once a packet passes HMAC verification and `rssi >= config.min_rssi`, then return `PamError::SUCCESS`.

## Verification
- Include unit tests (`cargo test`) covering: valid current slot, `slot - 1`, `slot + 1`, expired `slot - 2`, corrupted HMAC tag, and deterministic test vector output.
- Build check: `cargo clippy --all-targets` and `cargo build --release` must pass with zero warnings.
