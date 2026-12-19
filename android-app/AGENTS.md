# Android Beacon Client (`android-app`) — Agent Instructions

## Tech Stack
- **Language:** Kotlin + Coroutines.
- **UI:** Jetpack Compose (Material 3, single screen).
- **Target SDK:** `minSdk = 26`, `targetSdk = 35` (optimized for Samsung OneUI).
- **BLE API:** `android.bluetooth.le.BluetoothLeAdvertiser` (Legacy Advertising API via `AdvertiseSettings` / `AdvertiseData`).

## Critical Implementation Rules
1. **Wire Format Compliance:**
   - Follow root `AGENTS.md` strictly: Company ID `0xFFFF`, 24-byte payload (`8-byte u64 BE time_slot` + `16-byte truncated HMAC-SHA256`).
   - Do NOT call `setIncludeDeviceName(true)` or `setIncludeTxPowerLevel(true)` on `AdvertiseData` — legacy packets have a 31-byte ceiling, and `0xFFFF` + 24 bytes consumes 27 bytes.
2. **OneUI Background Survival:**
   - Run advertiser loop inside a `ForegroundService` with `android:foregroundServiceType="connectedDevice"`.
   - Declare permissions: `BLUETOOTH_ADVERTISE`, `BLUETOOTH_CONNECT`, `FOREGROUND_SERVICE`, `FOREGROUND_SERVICE_CONNECTED_DEVICE`, `POST_NOTIFICATIONS`.
   - Show a persistent low-priority notification (`NotificationManager.IMPORTANCE_LOW`) with a "Stop" action.
   - Use `ADVERTISE_MODE_LOW_LATENCY` (~100ms broadcast interval) and `ADVERTISE_TX_POWER_MEDIUM` (limits range to ~2-3 meters).
3. **Slot Rotation Loop:**
   - Check `System.currentTimeMillis() / 5000L` every `500ms` in a service coroutine.
   - Only restart `BluetoothLeAdvertiser` (`stopAdvertising` -> `startAdvertising`) when the `time_slot` value actually changes, avoiding unnecessary radio churn.
4. **UI Features:**
   - Input field for 64-char hex secret with an inline copy-to-clipboard `trailingIcon` (for easy transfer to `/etc/pam_ble_prox.toml`) plus a "Generate" button.
   - A **Scan QR** button that opens the Google code scanner (`com.google.android.gms:play-services-code-scanner`) to read the secret produced by `bleprox qr`. The scanner is provided by Google Play services, so the app MUST NOT declare the `CAMERA` permission in `AndroidManifest.xml` — do not add it, even though the scanner uses the camera.
   - The scanned payload is the raw 64-character lowercase hex `secret_hex` with no prefix or wrapper (see root `AGENTS.md`). Validate it with the same 64-char hex check used for manual entry, reject anything else, and persist it through the existing `SecretRepository` path.
   - On a successful scan of a valid key, start `BeaconForegroundService` automatically (same `ACTION_START` path as the Start button, including the runtime-permission flow) so pairing needs no second tap.
   - OneUI-style master-switch plinth (whole card is clickable, with a `Switch` on the right) that runs the same permission/Bluetooth start flow and switches to the soft accent fill while active, plus a live service state indicator and current `time_slot` / hex preview for debugging.
   - Runtime permission request flow for Android 12+ (`BLUETOOTH_ADVERTISE`) and Android 13+ (`POST_NOTIFICATIONS`).
