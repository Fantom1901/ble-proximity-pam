package com.bleprox.beacon

import android.Manifest
import android.bluetooth.BluetoothAdapter
import android.bluetooth.BluetoothManager
import android.content.ActivityNotFoundException
import android.content.ClipData
import android.content.ClipboardManager
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.provider.Settings
import android.util.Log
import androidx.activity.ComponentActivity
import androidx.activity.compose.setContent
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.height
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Button
import androidx.compose.material3.Card
import androidx.compose.material3.LocalTextStyle
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Scaffold
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.Text
import androidx.compose.runtime.Composable
import androidx.compose.runtime.LaunchedEffect
import androidx.compose.runtime.collectAsState
import androidx.compose.runtime.getValue
import androidx.compose.runtime.mutableStateOf
import androidx.compose.runtime.remember
import androidx.compose.runtime.saveable.rememberSaveable
import androidx.compose.runtime.setValue
import androidx.compose.ui.Alignment
import androidx.compose.ui.Modifier
import androidx.compose.ui.draw.clip
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.tooling.preview.Preview
import androidx.compose.ui.unit.dp
import androidx.core.content.ContextCompat
import androidx.lifecycle.lifecycleScope
import com.bleprox.beacon.crypto.BleCrypto
import com.bleprox.beacon.data.SecretRepository
import com.bleprox.beacon.service.BeaconForegroundService
import com.bleprox.beacon.service.BeaconState
import com.bleprox.beacon.ui.theme.BeaconTheme
import com.google.mlkit.vision.barcode.common.Barcode
import com.google.mlkit.vision.codescanner.GmsBarcodeScanner
import com.google.mlkit.vision.codescanner.GmsBarcodeScannerOptions
import com.google.mlkit.vision.codescanner.GmsBarcodeScanning
import kotlinx.coroutines.delay
import kotlinx.coroutines.launch

/**
 * Single-screen control panel for the BLE proximity beacon.
 *
 * The activity owns everything that needs a `Context` — the secret store, the
 * runtime-permission launchers and the service intents — while
 * [BeaconScreen] stays a plain function of [BeaconState] plus callbacks.
 */
class MainActivity : ComponentActivity() {

    private lateinit var secretRepository: SecretRepository

    private val snackbarHostState = SnackbarHostState()

    /**
     * QR scanner hosted by Google Play services. Created lazily so the scanner
     * module is only requested when the "Scan QR" button is first used.
     */
    private val qrScanner: GmsBarcodeScanner by lazy {
        val options = GmsBarcodeScannerOptions.Builder()
            .setBarcodeFormats(Barcode.FORMAT_QR_CODE)
            .enableAutoZoom()
            .build()
        GmsBarcodeScanning.getClient(this, options)
    }

    /**
     * One-shot signal for the Compose tree: the secret captured by the QR
     * scanner, ready to be placed in the key field.
     */
    private val scannedSecret = mutableStateOf<String?>(null)

    /**
     * Fired when the user answers the runtime-permission dialog. The launcher is
     * only ever used by the start flow, so a granted result simply resumes it.
     */
    private val permissionLauncher = registerForActivityResult(
        ActivityResultContracts.RequestMultiplePermissions(),
    ) {
        if (missingPermissions().isEmpty()) {
            proceedToStart()
        } else {
            showMessage(getString(R.string.msg_permissions_required))
        }
    }

    /**
     * Fired after the system "turn on Bluetooth" dialog closes; starts the
     * beacon straight away when the user accepted.
     */
    private val enableBluetoothLauncher = registerForActivityResult(
        ActivityResultContracts.StartActivityForResult(),
    ) {
        if (isBluetoothEnabled() == true) {
            startBeaconService()
        } else {
            showMessage(getString(R.string.msg_bluetooth_disabled))
        }
    }

    override fun onCreate(savedInstanceState: Bundle?) {
        super.onCreate(savedInstanceState)

        secretRepository = SecretRepository(this)

        // Generate the master key on first launch so the field is never empty.
        val initialSecret = secretRepository.getOrCreateSecretHex()

        setContent {
            BeaconTheme {
                var secretInput by rememberSaveable { mutableStateOf(initialSecret) }
                val state by BeaconForegroundService.state.collectAsState()

                // Adopt a secret captured by the QR scanner. The repository has
                // already been updated by the scan callback, so this only has to
                // refresh what the field displays.
                val scanned by scannedSecret
                LaunchedEffect(scanned) {
                    scanned?.let { secretInput = it }
                }

                // Persist edits as they settle. The field is read-only while the
                // beacon runs, so this never races with the service.
                LaunchedEffect(secretInput) {
                    delay(SAVE_DEBOUNCE_MS)
                    if (BleCrypto.parseHexSecret(secretInput) != null) {
                        secretRepository.setSecretHex(secretInput)
                    }
                }

                BeaconScreen(
                    state = state,
                    secretInput = secretInput,
                    onSecretChange = { secretInput = it },
                    onGenerateKey = {
                        secretInput = secretRepository.generateRandomSecretHex()
                        showMessage(getString(R.string.msg_key_generated))
                    },
                    onCopyKey = {
                        copyToClipboard(secretInput)
                        showMessage(getString(R.string.msg_key_copied))
                    },
                    onScanQr = { startQrScan() },
                    onToggleBeacon = {
                        if (state.isRunning) {
                            stopBeaconService()
                        } else {
                            // Make sure the service reads exactly what is on
                            // screen, even if the debounced save has not landed.
                            if (BleCrypto.parseHexSecret(secretInput) != null) {
                                secretRepository.setSecretHex(secretInput)
                            }
                            onStartBeaconClicked()
                        }
                    },
                    onOpenBatterySettings = { openBatterySettings() },
                    snackbarHostState = snackbarHostState,
                )
            }
        }
    }

    // ------------------------------------------------------------ start/stop --

    private fun onStartBeaconClicked() {
        val missing = missingPermissions()
        if (missing.isNotEmpty()) {
            permissionLauncher.launch(missing.toTypedArray())
            return
        }
        proceedToStart()
    }

    /** Checks the adapter, then hands off to the foreground service. */
    private fun proceedToStart() {
        when (isBluetoothEnabled()) {
            // `null` means the state cannot be read (no permission yet); let the
            // service surface a precise error instead of guessing here.
            true, null -> startBeaconService()
            false -> {
                showMessage(getString(R.string.msg_bluetooth_disabled))
                requestEnableBluetooth()
            }
        }
    }

    private fun startBeaconService() {
        val intent = Intent(this, BeaconForegroundService::class.java)
            .setAction(BeaconForegroundService.ACTION_START)
        ContextCompat.startForegroundService(this, intent)
    }

    /**
     * Uses a plain `startService`: the service is already in the foreground, and
     * routing a stop through `startForegroundService` would make it owe a
     * notification it is about to remove.
     */
    private fun stopBeaconService() {
        val intent = Intent(this, BeaconForegroundService::class.java)
            .setAction(BeaconForegroundService.ACTION_STOP)
        startService(intent)
    }

    // ---------------------------------------------------------------- qr scan --

    /**
     * Opens the Play-services code scanner. The scanning UI runs outside this
     * app, so no `CAMERA` permission is declared or requested.
     */
    private fun startQrScan() {
        qrScanner.startScan()
            .addOnSuccessListener { barcode -> handleScannedSecret(barcode.rawValue) }
            .addOnFailureListener { error ->
                // Most commonly the scanner module / Google Play services is
                // missing or out of date; report it instead of crashing.
                Log.w(TAG, "QR scan failed", error)
                showMessage(getString(R.string.msg_qr_scan_failed))
            }
    }

    /**
     * Applies a scanned payload.
     *
     * Only the raw 64-character hex secret defined in `AGENTS.md` is accepted;
     * anything else leaves the stored key untouched. A valid key is persisted
     * immediately and the beacon is started so a PC running `bleprox pair`
     * catches the first advertisement without a second tap.
     */
    private fun handleScannedSecret(rawValue: String?) {
        val secretHex = rawValue?.trim()?.lowercase()
        if (secretHex == null || BleCrypto.parseHexSecret(secretHex) == null) {
            showMessage(getString(R.string.msg_qr_invalid))
            return
        }

        // Save first: the service reads the secret from the repository, so the
        // beacon picks up the scanned key rather than whatever was on screen.
        secretRepository.setSecretHex(secretHex)
        scannedSecret.value = secretHex
        showMessage(getString(R.string.msg_qr_scanned))

        // Same path as the Start Beacon button, including the permission flow.
        onStartBeaconClicked()
    }

    // -------------------------------------------------------------- helpers --

    /** Runtime permissions the advertiser needs on this API level. */
    private fun requiredPermissions(): List<String> = buildList {
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.S) {
            add(Manifest.permission.BLUETOOTH_ADVERTISE)
            add(Manifest.permission.BLUETOOTH_CONNECT)
        }
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.TIRAMISU) {
            add(Manifest.permission.POST_NOTIFICATIONS)
        }
    }

    private fun missingPermissions(): List<String> = requiredPermissions().filter {
        ContextCompat.checkSelfPermission(this, it) != PackageManager.PERMISSION_GRANTED
    }

    /**
     * Reads [BluetoothAdapter.isEnabled], or `null` when the answer is not
     * available (no adapter, or `BLUETOOTH_CONNECT` not granted on API 31+).
     */
    private fun isBluetoothEnabled(): Boolean? {
        val canReadState = Build.VERSION.SDK_INT < Build.VERSION_CODES.S ||
            ContextCompat.checkSelfPermission(
                this,
                Manifest.permission.BLUETOOTH_CONNECT,
            ) == PackageManager.PERMISSION_GRANTED
        if (!canReadState) return null

        val adapter = (getSystemService(Context.BLUETOOTH_SERVICE) as? BluetoothManager)
            ?.adapter
            ?: return null

        return try {
            adapter.isEnabled
        } catch (e: SecurityException) {
            Log.w(TAG, "Bluetooth state is not readable", e)
            null
        }
    }

    private fun requestEnableBluetooth() {
        try {
            enableBluetoothLauncher.launch(Intent(BluetoothAdapter.ACTION_REQUEST_ENABLE))
        } catch (e: ActivityNotFoundException) {
            Log.w(TAG, "No activity can handle ACTION_REQUEST_ENABLE", e)
            showMessage(getString(R.string.msg_bluetooth_settings_unavailable))
        }
    }

    private fun copyToClipboard(text: String) {
        val clipboard = getSystemService(ClipboardManager::class.java) ?: return
        clipboard.setPrimaryClip(ClipData.newPlainText(getString(R.string.clipboard_label), text))
    }

    /** Opens this app's system settings page, where OneUI exposes battery mode. */
    private fun openBatterySettings() {
        val intent = Intent(Settings.ACTION_APPLICATION_DETAILS_SETTINGS).apply {
            data = Uri.fromParts("package", packageName, null)
        }
        startActivity(intent)
    }

    private fun showMessage(text: String) {
        lifecycleScope.launch { snackbarHostState.showSnackbar(text) }
    }

    private companion object {
        const val TAG = "MainActivity"

        /** How long the key field must be quiet before it is written to disk. */
        const val SAVE_DEBOUNCE_MS = 400L
    }
}

// -------------------------------------------------------------------- UI --

@Composable
private fun BeaconScreen(
    state: BeaconState,
    secretInput: String,
    onSecretChange: (String) -> Unit,
    onGenerateKey: () -> Unit,
    onCopyKey: () -> Unit,
    onScanQr: () -> Unit,
    onToggleBeacon: () -> Unit,
    onOpenBatterySettings: () -> Unit,
    snackbarHostState: SnackbarHostState,
) {
    val secretValid = BleCrypto.parseHexSecret(secretInput) != null

    Scaffold(
        snackbarHost = { SnackbarHost(snackbarHostState) },
    ) { contentPadding ->
        Column(
            modifier = Modifier
                .fillMaxSize()
                .padding(contentPadding)
                .verticalScroll(rememberScrollState())
                .padding(horizontal = 16.dp, vertical = 16.dp),
            verticalArrangement = Arrangement.spacedBy(16.dp),
        ) {
            Header()
            StatusCard(state)
            KeyCard(
                secretInput = secretInput,
                secretValid = secretValid,
                editingEnabled = !state.isRunning,
                onSecretChange = onSecretChange,
                onGenerateKey = onGenerateKey,
                onCopyKey = onCopyKey,
                onScanQr = onScanQr,
            )
            Button(
                onClick = onToggleBeacon,
                enabled = state.isRunning || secretValid,
                modifier = Modifier
                    .fillMaxWidth()
                    .height(56.dp),
            ) {
                Text(
                    text = stringResource(
                        if (state.isRunning) R.string.action_stop_beacon
                        else R.string.action_start_beacon,
                    ),
                    style = MaterialTheme.typography.titleMedium,
                )
            }
            DiagnosticsCard(state)
            BatterySettingsCard(onOpenBatterySettings)
        }
    }
}

@Composable
private fun Header() {
    Column(verticalArrangement = Arrangement.spacedBy(4.dp)) {
        Text(
            text = stringResource(R.string.ui_title),
            style = MaterialTheme.typography.headlineSmall,
        )
        Text(
            text = stringResource(R.string.ui_subtitle),
            style = MaterialTheme.typography.bodyMedium,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
    }
}

@Composable
private fun StatusCard(state: BeaconState) {
    val accent = if (state.isRunning) {
        MaterialTheme.colorScheme.primary
    } else {
        MaterialTheme.colorScheme.outline
    }

    Card(modifier = Modifier.fillMaxWidth()) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Row(
                verticalAlignment = Alignment.CenterVertically,
                horizontalArrangement = Arrangement.spacedBy(12.dp),
            ) {
                Box(
                    modifier = Modifier
                        .size(12.dp)
                        .clip(CircleShape)
                        .background(accent),
                )
                Text(
                    text = stringResource(
                        if (state.isRunning) R.string.status_active else R.string.status_stopped,
                    ),
                    style = MaterialTheme.typography.titleMedium,
                )
            }

            state.errorMessage?.let { message ->
                Text(
                    text = message,
                    style = MaterialTheme.typography.bodyMedium,
                    color = MaterialTheme.colorScheme.error,
                )
            }
        }
    }
}

@Composable
private fun KeyCard(
    secretInput: String,
    secretValid: Boolean,
    editingEnabled: Boolean,
    onSecretChange: (String) -> Unit,
    onGenerateKey: () -> Unit,
    onCopyKey: () -> Unit,
    onScanQr: () -> Unit,
) {
    Card(modifier = Modifier.fillMaxWidth()) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Text(
                text = stringResource(R.string.section_key_title),
                style = MaterialTheme.typography.titleMedium,
            )

            OutlinedTextField(
                value = secretInput,
                onValueChange = onSecretChange,
                // Locked while broadcasting so the advertised tag cannot drift
                // away from what the PAM module is verifying.
                enabled = editingEnabled,
                modifier = Modifier.fillMaxWidth(),
                label = { Text(stringResource(R.string.key_field_label)) },
                singleLine = true,
                isError = !secretValid,
                textStyle = LocalTextStyle.current.copy(fontFamily = FontFamily.Monospace),
                keyboardOptions = KeyboardOptions(imeAction = ImeAction.Done),
                supportingText = {
                    Text(
                        text = stringResource(
                            if (secretValid) R.string.key_valid else R.string.key_invalid,
                        ),
                        color = if (secretValid) {
                            MaterialTheme.colorScheme.primary
                        } else {
                            MaterialTheme.colorScheme.error
                        },
                    )
                },
            )

            Row(horizontalArrangement = Arrangement.spacedBy(12.dp)) {
                OutlinedButton(
                    onClick = onGenerateKey,
                    enabled = editingEnabled,
                    modifier = Modifier.weight(1f),
                ) {
                    Text(stringResource(R.string.action_generate_key))
                }
                OutlinedButton(
                    onClick = onCopyKey,
                    enabled = secretValid,
                    modifier = Modifier.weight(1f),
                ) {
                    Text(stringResource(R.string.action_copy_key))
                }
                OutlinedButton(
                    onClick = onScanQr,
                    // Locked while broadcasting: a new key would silently change
                    // what the PAM module is verifying mid-session.
                    enabled = editingEnabled,
                    modifier = Modifier.weight(1f),
                ) {
                    Text(stringResource(R.string.action_scan_qr))
                }
            }
        }
    }
}

@Composable
private fun DiagnosticsCard(state: BeaconState) {
    Card(modifier = Modifier.fillMaxWidth()) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .padding(16.dp),
            verticalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Text(
                text = stringResource(R.string.section_diagnostics_title),
                style = MaterialTheme.typography.titleMedium,
            )
            DiagnosticRow(
                label = stringResource(R.string.label_time_slot),
                value = if (state.currentSlot > 0L) {
                    state.currentSlot.toString()
                } else {
                    stringResource(R.string.value_none)
                },
                monospace = false,
            )
            DiagnosticRow(
                label = stringResource(R.string.label_payload),
                value = state.lastPayloadHex.ifEmpty { stringResource(R.string.value_none) },
                monospace = true,
            )
        }
    }
}

@Composable
private fun DiagnosticRow(label: String, value: String, monospace: Boolean) {
    Column(verticalArrangement = Arrangement.spacedBy(2.dp)) {
        Text(
            text = label,
            style = MaterialTheme.typography.labelMedium,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
        Text(
            text = value,
            style = MaterialTheme.typography.bodyMedium,
            fontFamily = if (monospace) FontFamily.Monospace else FontFamily.Default,
        )
    }
}

@Composable
private fun BatterySettingsCard(onOpenBatterySettings: () -> Unit) {
    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
        OutlinedButton(
            onClick = onOpenBatterySettings,
            modifier = Modifier.fillMaxWidth(),
        ) {
            Text(stringResource(R.string.action_battery_settings))
        }
        Text(
            text = stringResource(R.string.action_battery_settings_hint),
            style = MaterialTheme.typography.bodySmall,
            color = MaterialTheme.colorScheme.onSurfaceVariant,
        )
    }
}

@Preview(showBackground = true, widthDp = 400, heightDp = 900)
@Composable
private fun BeaconScreenPreview() {
    BeaconTheme {
        BeaconScreen(
            state = BeaconState(
                isRunning = true,
                currentSlot = 340_000_000L,
                lastPayloadHex = "000000001443fd0091bcfd623f52790e18c171dd09323b3e",
            ),
            secretInput = "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff",
            onSecretChange = {},
            onGenerateKey = {},
            onCopyKey = {},
            onScanQr = {},
            onToggleBeacon = {},
            onOpenBatterySettings = {},
            snackbarHostState = remember { SnackbarHostState() },
        )
    }
}
