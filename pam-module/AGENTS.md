# PAM Module (`pam-module`) — Agent Instructions

## Tech Stack
- **Language:** Rust (edition 2021+), `crate-type = ["cdylib"]`, output `libpam_ble_prox.so`.
- **Crates:** `pamsm`, `bluer` (features: `bluetoothd`, `id`), `tokio` (features: `rt`, `time`, `macros`), `hmac`, `sha2`, `subtle`, `hex`, `serde` (feature: `derive`), `toml`, `libc` (for `syslog`), `qr2term` (terminal QR rendering, used only by the `bleprox` binary), `clap` (feature `derive`, CLI parsing in `src/cli.rs`), `clap_complete` (completion scripts), `qrcode` (no default features) + `png` (PNG export in `src/qr_png.rs`). Build dependencies: `clap`, `clap_complete`, `clap_mangen` (man page, `build.rs`).
- **Binaries:** `libpam_ble_prox.so` (the PAM module) and `bleprox` (the management CLI). There is no longer a separate `ble_prox_check` debug binary — all tooling is folded into `bleprox`.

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
   - Before starting discovery, clear cached devices on the adapter (`adapter.remove_device(addr)`) to prevent authenticating against stale BlueZ cached RSSI/ManufacturerData. **Skip any device that is connected or paired** (`device.is_connected().await` / `device.is_paired().await`): the beacon never connects or pairs, so such devices are always the user's own peripherals and removing them would forcibly drop live connections (headphones, mice, keyboards).
   - Set `DiscoveryFilter { transport: DiscoveryTransport::Le, duplicate_data: false, ..Default::default() }`.
   - Subscribe to `adapter.discover_devices_with_changes().await` inside `tokio::time::timeout`. Inspect both `DeviceAdded` and `DeviceProperty::ManufacturerData` / `DeviceProperty::Rssi` updates.
   - Stop discovery immediately once a packet passes HMAC verification and `rssi >= config.min_rssi`, then return `PamError::SUCCESS`.
   - Expose the scanner as `scan_once(&Config) -> Result<Option<i16>, ScanError>`: it performs a single bounded discovery pass and returns the **actual RSSI of the first valid beacon** it catches (`None` when the timeout expires with nothing valid). `check_proximity` stays a thin wrapper over it for PAM — it maps `Ok(Some(rssi))` to `PamError::SUCCESS`, and `Ok(None)` / `Err(_)` to `PamError::IGNORE`, so the PAM path keeps the fail-safe default. The `pair` and `rssi` subcommands call `scan_once` directly to report the measured dBm.

## Management CLI (`src/bin/bleprox.rs`)
- The `clap`-derived command tree (`Cli`, `Commands`) lives in `src/cli.rs` so it can be reused for man-page and shell-completion generation; `src/bin/bleprox.rs` only dispatches.
- A single binary `bleprox`, built with `cargo build --release --all-targets` and installed to `/usr/local/bin/bleprox`. Subcommands:
  - `check` — one-shot verification of the current `time_slot` and beacon presence (exit code `0` = found).
  - `qr` — render the configured `secret_hex` as a QR code in the terminal using `qr2term`. The encoded payload is the raw 64-character lowercase hex string only (see root `AGENTS.md`); `qr2term`'s default rendering (no quiet-zone framing changes, no labels inside the code) is sufficient. `--png [PATH]` additionally writes a scannable PNG (`src/qr_png.rs`: 12 px/module, 4-module quiet zone, 8-bit grayscale) atomically with mode `0600`, hand-back to `SUDO_UID`/`SUDO_GID` when run via `sudo`, and a terminal-side rendering failure is non-fatal in that case.
  - `pair` — call `scan_once` and print the observed RSSI, confirming both the secret and the radio link. Accepts the same `--png [PATH]` export as `qr`.
  - `keygen` — generate a fresh 32-byte secret via the OS CSPRNG and print it as 64 lowercase hex chars.
  - `rssi` — poll `scan_once` in a loop and print live RSSI readings for `min_rssi` calibration.
  - `completions <SHELL>` — print a `zsh`/`bash`/`fish` completion script generated from the same `Cli` tree to stdout (buffered, so a closed pipe is not fatal).
- `build.rs` compiles `src/cli.rs` (and the dependency-free `src/paths.rs`) through `#[path]` and writes `bleprox.1`, `_bleprox`, `bleprox.bash` and `bleprox.fish` into `target/<profile>/assets/` on a best-effort basis (a failure only warns). The authoritative generator is the hidden `bleprox gen-assets <DIR>` command, which `install.sh` and CI run explicitly after the build so a custom `CARGO_TARGET_DIR`, target triple or cached build cannot drop these files. `install.sh` installs the man page to `/usr/local/share/man/man1/bleprox.1` and the completions into the distro's shell directories when they exist; `uninstall.sh` removes them and CI attaches the four files to the release artifact.
- The binary MAY write to `stdout`/`stderr` (it is a normal CLI). The PAM module itself still MUST NOT — see rule 1 above.

## Verification
- Include unit tests (`cargo test`) covering: valid current slot, `slot - 1`, `slot + 1`, expired `slot - 2`, corrupted HMAC tag, and deterministic test vector output.
- Build check: `cargo clippy --all-targets` and `cargo build --release` must pass with zero warnings.
