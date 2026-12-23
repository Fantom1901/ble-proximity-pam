# BLE Proximity PAM

[![CI / Release](https://github.com/Fantom1901/ble-proximity-pam/actions/workflows/ci-release.yml/badge.svg?branch=main)](https://github.com/Fantom1901/ble-proximity-pam/actions/workflows/ci-release.yml)
[![Latest release](https://img.shields.io/github/v/release/Fantom1901/ble-proximity-pam)](https://github.com/Fantom1901/ble-proximity-pam/releases/latest)

Passwordless Linux authentication using a rotating cryptographic BLE advertisement from an Android companion app. Walk up to the machine with your phone in your pocket, and `sudo` (or `hyprlock`) unlocks without typing a password.

## How it works

The Android app broadcasts a 24-byte `ManufacturerSpecificData` payload that changes every 5 seconds:

| Offset | Size | Field |
| --- | --- | --- |
| `0..8`  | 8  | `time_slot` — `floor(unix_timestamp_seconds / 5)`, `u64` **big-endian** |
| `8..24` | 16 | `mac_tag` — first 16 bytes of `HMAC-SHA256(master_secret, time_slot)` |

Company ID is `0xFFFF`, the advertising type is legacy non-connectable (`ADV_NONCONN_IND`), and the payload is transmitted as-is — no device name, no TX power level — so it fits inside the 31-byte legacy advertising limit.

The PAM module passively scans for that advertisement, verifies the HMAC with a constant-time comparison, checks that `time_slot` is within `[now - 1, now + 1]` (±5 s of clock drift), and requires the RSSI to be at least `min_rssi` (proximity, not just presence). Anything unexpected — missing config, scan error, timeout, weak signal — returns `PAM_IGNORE` so the normal password prompt still works. There is no MAC address binding: the phone uses a rotating Resolvable Private Address, and matching is done purely on Company ID + HMAC.

## Repository layout

```
pam-module/               Rust cdylib -> libpam_ble_prox.so, plus the bleprox CLI
android-app/              Kotlin + Jetpack Compose beacon app
install.sh                interactive installer (builds, installs, wires up PAM)
uninstall.sh              reverses install.sh
pam_ble_prox.example.toml reference configuration for /etc/pam_ble_prox.toml
```

## Requirements

- **Linux** with BlueZ and a BLE-capable adapter (tested against an Actions ATS2851, USB `10d7:b012`).
- **Rust** 1.85+ (the module uses edition 2024) with `cargo`.
- `libdbus-1-dev` and `pkg-config` to build (or `dbus` and `pkgconf` on Arch Linux) — `bluer` talks to BlueZ over D-Bus.
- **Android 8.0+** (API 26) phone for the beacon app.

## Installation

> **PAM module directory.** `/usr/lib/security/` is the standard location on Arch Linux, Fedora and RHEL. On Debian/Ubuntu the PAM module directory is `/lib/x86_64-linux-gnu/security/` (or `/usr/lib/x86_64-linux-gnu/security/`) — install `libpam_ble_prox.so` there instead.

### Automated installer

```bash
git clone https://github.com/Fantom1901/ble-proximity-pam.git
cd ble-proximity-pam
./install.sh
```

The script is interactive and does the following:

1. Refuses to run as `root` — run it as your normal user so `cargo` does not leave root-owned files in `pam-module/target/`.
2. Builds the module with `cargo build --release --all-targets`.
3. Installs the shared object to `/usr/lib/security/pam_ble_prox.so` and the management CLI to `/usr/local/bin/bleprox` (both `0755 root:root`), and removes the obsolete `/usr/local/bin/ble_prox_check` if it is still present.
4. Installs the generated man page to `/usr/local/share/man/man1/bleprox.1` (so `man bleprox` works) and Tab-completion scripts into the system directory of every installed shell: `_bleprox` for zsh, `bleprox` for bash and `bleprox.fish` for fish. Shells that are not present are skipped.
5. Creates `/etc/pam_ble_prox.toml` (`0600 root:root`) if it does not exist yet. It asks whether you already have a 64-character hex key or want a fresh one generated. For a freshly generated key it prints a QR code in the terminal and runs `sudo bleprox pair`, waiting for the phone to pair (see below); if you supply your own key it prints it so you can paste it into the app.
6. Asks (`[y/N]`) whether to add `auth sufficient pam_ble_prox.so` to `/etc/pam.d/sudo` and, if present, `/etc/pam.d/hyprlock`. Each file is backed up to `<file>.bak.<timestamp>` first, and the line is inserted immediately after the `#%PAM-1.0` header. Re-running the installer will not duplicate the entry.

Once it finishes, verify the whole chain from a terminal:

```bash
sudo bleprox check
```

It prints the current time slot and the exact 24-byte payload the module expects, then scans and reports whether a valid beacon was found.

### Manual installation

```bash
# 1. Build
cd pam-module
cargo build --release --all-targets

# 2. Install the module and the management CLI
sudo install -m 0755 -o root -g root target/release/libpam_ble_prox.so /usr/lib/security/pam_ble_prox.so
sudo install -m 0755 -o root -g root target/release/bleprox /usr/local/bin/bleprox

# 3. Create the configuration
sudo install -m 0600 -o root -g root ../pam_ble_prox.example.toml /etc/pam_ble_prox.toml
sudoedit /etc/pam_ble_prox.toml   # paste the 64-char hex key from the app
```

Then add this as the **first** line after `#%PAM-1.0` in `/etc/pam.d/sudo`:

```
auth sufficient pam_ble_prox.so
```

`sufficient` means "if the beacon is in range, accept and stop; otherwise fall through to the next rule". Your password keeps working, so a flat battery never locks you out.

> The man page and the completion scripts are rendered during the build. To (re)generate them deterministically — for example with a custom `CARGO_TARGET_DIR` or a non-default target triple — run `./pam-module/target/release/bleprox gen-assets DIR`. Copy the resulting `bleprox.1`, `_bleprox`, `bleprox.bash` and `bleprox.fish` into the matching system directories to get them without running `install.sh`.

> On Debian/Ubuntu, target `/lib/x86_64-linux-gnu/security/pam_ble_prox.so` (or `/usr/lib/x86_64-linux-gnu/security/`) in step 2 instead of `/usr/lib/security/`.

> Keep a root shell open while you test a new PAM rule. A broken `/etc/pam.d/sudo` is much easier to fix from a session you already have.

## Management CLI (`bleprox`)

`install.sh` installs a single management tool, `bleprox`, to `/usr/local/bin/bleprox`. It is the only CLI entry point — there is no separate debug binary. Every subcommand accepts `--config <PATH>` (default `/etc/pam_ble_prox.toml`), `--help` and `--version`:

| Command | What it does |
| --- | --- |
| `sudo bleprox check` | One-shot verification: prints the config in use, the current `time_slot` and the exact 24-byte payload the module expects, then scans and reports `VERIFIED (RSSI: … dBm)` or `NO BEACON`. Exit code `0` means a valid beacon was found. |
| `sudo bleprox pair [--timeout <SECS>] [--png [PATH]]` | Prints the secret and its QR code, then waits (default `90` s) for a valid beacon and prints the observed RSSI — confirming the shared secret and the radio link in one step. `--png [PATH]` also saves the QR code as a PNG file. |
| `sudo bleprox qr [--png [PATH]]` | Renders the configured `secret_hex` as a QR code in the terminal so the Android app can scan it. `--png` writes `./bleprox-qr.png`, `--png PATH` writes to `PATH`; the image is created with mode `0600` and, when run through `sudo`, ownership is handed back to the invoking user (`SUDO_UID`/`SUDO_GID`) so it opens in any image viewer. |
| `sudo bleprox keygen [--no-pair]` | Generates a fresh 32-byte master secret and stores it in the config. Without `--no-pair` it then drops straight into the pairing flow above. |
| `sudo bleprox rssi [--duration <SECS>]` | Continuously prints the measured RSSI of valid beacons (default `15` s) with a `PASS` / `TOO FAR` verdict, for calibrating `min_rssi`. |
| `bleprox completions <SHELL>` | Prints a Tab-completion script for `zsh`, `bash` or `fish` to stdout. The same scripts are installed automatically by `install.sh`. |

## Configuring the Android app

Install one of the release APKs (see below) and open it.

### Pairing in one step (recommended)

The fastest path shares the secret and starts the beacon in a single pass:

1. On the machine, show the pairing QR code. `install.sh` does this for you on a fresh install, or run it any time with:

   ```bash
   sudo bleprox qr        # print the QR code, or
   sudo bleprox pair      # print the QR code and wait for the phone
   ```

2. In the app, tap **Scan QR** and point the camera at the terminal. The app validates the scanned value, stores it, and **starts the beacon automatically** — no second tap.
3. `bleprox pair` reports `PAIRED! Valid beacon detected (RSSI: … dBm)` as soon as the first valid advertisement arrives.

Both sides now hold the exact same 64-character hex secret.

### Entering the key manually

You can also transfer the key by hand: tap **Generate Key** in the app and copy the value into `/etc/pam_ble_prox.toml` with `sudoedit`, or paste the key printed by `install.sh` when you supplied one. The app's **Copy Key** button puts the current value on the clipboard for easy transfer.

### Verifying and background survival

Tap **Start Beacon**. The screen then shows live diagnostics — the current `time_slot` and the 24-byte payload being broadcast — which you can compare against `sudo bleprox check` on the machine.

On Samsung OneUI, tap **Battery Optimization Settings** and set the battery mode to **Unrestricted**, otherwise the system may freeze the foreground service and stop the advertisements.

## Calibrating `min_rssi`

`min_rssi` is the signal-strength floor a beacon must exceed to be accepted. It is what turns "the phone is somewhere in the building" into "the phone is at this desk".

- Default: `-65` dBm, which is roughly 2–3 m through the air.
- The allowed range is `-100..=0`; **higher (less negative) values require the phone to be closer.**

To calibrate, put the phone where you want the unlock to happen and read the live RSSI with the built-in calibrator. It verifies the HMAC on every packet, so only your beacon is measured, and prints the reading with a `PASS` / `TOO FAR` verdict against the configured threshold:

```bash
sudo bleprox rssi                 # 15 s by default
sudo bleprox rssi --duration 30
```

Watch the value for a few seconds:

| Symptom | Fix |
| --- | --- |
| Unlocks from the next room / through a wall | Raise `min_rssi`, e.g. `-55` |
| Does not unlock with the phone right next to the laptop | Lower `min_rssi`, e.g. `-75` |
| Works, but occasionally misses on a fast approach | Keep `min_rssi` and raise `timeout_ms` (default `600`) |

Edit `/etc/pam_ble_prox.toml` with `sudoedit`, then re-check with `sudo bleprox check`. No rebuild or restart is needed — the module re-reads the file on every authentication attempt.

If you are not sure, start permissive (`-75`), confirm the setup works at all, then tighten it in steps of 5 dBm until it only triggers at the distance you want.

## Android app

<details>
<summary>Android companion app screenshots</summary>
<br>
<p align="center">
  <img src="assets/bleproxapp.jpg" width="260" alt="Beacon idle state" />
  &nbsp;&nbsp;&nbsp;&nbsp;
  <img src="assets/bleproxappOn.jpg" width="260" alt="Beacon broadcasting" />
</p>
</details>


### Release APKs

Every tagged release attaches four APKs:

| APK | Architecture | Use it for |
| --- | --- | --- |
| `app-arm64-v8a-release.apk` | 64-bit ARM | Virtually every phone made since ~2016 |
| `app-armeabi-v7a-release.apk` | 32-bit ARM | Older or very low-end devices |
| `app-x86_64-release.apk` | 64-bit x86 | Emulators and x86 tablets |
| `app-universal-release.apk` | all of the above | When you do not want to think about it |

Pick the one matching your phone (`adb shell getprop ro.product.cpu.abi` tells you which ABI it uses), or just take the universal APK. Install it with `adb install <apk>` or by opening the file on the device.

### Building locally

```bash
cd android-app
./gradlew testDebugUnitTest
./gradlew assembleRelease
```

The four APKs land in `android-app/app/build/outputs/apk/release/`.

`assembleRelease` always produces an installable APK: if the environment provides a keystore it signs with that, otherwise it falls back to the debug keystore. To sign with your own key:

```bash
export ANDROID_KEYSTORE_PATH=/path/to/release.keystore
export ANDROID_KEYSTORE_PASSWORD=...
export ANDROID_KEY_ALIAS=...
export ANDROID_KEY_PASSWORD=...
./gradlew assembleRelease
```

The same four variables are what CI reads, so a repository with those secrets configured signs its releases with a stable, reproducible key.

## CI / CD

[`.github/workflows/ci-release.yml`](.github/workflows/ci-release.yml) runs on pushes to `main`, on pull requests, on `v*` tags and on manual dispatch:

| Job | What it does |
| --- | --- |
| `rust-pam` | Installs `libdbus-1-dev`/`pkg-config`, caches Cargo, runs `cargo fmt --check`, `cargo clippy --all-targets -- -D warnings`, `cargo test` and `cargo build --release --all-targets`, then uploads `libpam_ble_prox.so`, `bleprox` and the generated `bleprox.1` man page together with the `_bleprox`, `bleprox.bash` and `bleprox.fish` completion scripts as the `pam-module-linux-x86_64` artifact. |
| `android-apk` | Sets up JDK 17 and the Gradle cache, runs `./gradlew testDebugUnitTest`, generates a throwaway keystore unless the signing secrets are set, builds `./gradlew assembleRelease` and uploads all four APKs. |
| `release` | Only on `v*` tags: downloads both artifact sets and publishes them as a GitHub Release. |

To publish a release:

```bash
git tag -a v0.3.0 -m "v0.3.0"
git push origin v0.3.0
```

### Optional repository secrets

Set these four to sign release APKs with a persistent key instead of a per-run throwaway one:

`ANDROID_KEYSTORE_PATH`, `ANDROID_KEYSTORE_PASSWORD`, `ANDROID_KEY_ALIAS`, `ANDROID_KEY_PASSWORD`

## Uninstall

```bash
./uninstall.sh
```

It removes the `pam_ble_prox.so` line from `/etc/pam.d/sudo` and `/etc/pam.d/hyprlock` (backing each file up first), deletes `/usr/lib/security/pam_ble_prox.so` and `/usr/local/bin/bleprox`, removes the installed man page (`/usr/local/share/man/man1/bleprox.1`) and the zsh/bash/fish completion scripts where they exist, and asks whether `/etc/pam_ble_prox.toml` — and therefore the master secret — should be deleted too.

## Security notes

- The master secret never leaves the machine or the phone. `/etc/pam_ble_prox.toml` is `0600 root:root`, and the app stores its copy in private `MODE_PRIVATE` preferences that are excluded from both cloud backup and device transfer.
- The secret is never committed to version control (see `.gitignore`), and the release APKs are signed so the update path cannot be hijacked.
- A valid HMAC only proves *knowledge of the secret*, not proximity — the RSSI threshold is what enforces distance. Anyone who learns the secret and stands close enough can authenticate, so treat the key like a password.
- The Android app deliberately advertises as non-connectable and never bonds, so nothing pairs with the phone.

## Troubleshooting

| Symptom | Check |
| --- | --- |
| `bleprox check` says `NO BEACON` | Is the app showing `ACTIVE`? Is the secret identical on both sides? Is Bluetooth on? |
| Works in `bleprox check` but not for `sudo` | Is the line in `/etc/pam.d/sudo`, right after `#%PAM-1.0`, and is the module path `/usr/lib/security/pam_ble_prox.so`? |
| Used to work, stopped after a while | OneUI battery optimisation — set the app to **Unrestricted**. |
| `PAM_IGNORE` for every attempt | Check the module's warnings in the auth log: `journalctl -t sudo` or `grep pam_ble_prox /var/log/auth.log`. |

The module never writes to stdout/stderr — doing so would corrupt the PAM conversation — so all of its diagnostics go to `LOG_AUTHPRIV`.
