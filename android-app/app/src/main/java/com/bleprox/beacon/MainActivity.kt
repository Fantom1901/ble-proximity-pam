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
import android.graphics.Color
import android.net.Uri
import android.os.Build
import android.os.Bundle
import android.provider.Settings
import android.util.Log
import androidx.activity.ComponentActivity
import androidx.activity.SystemBarStyle
import androidx.activity.compose.setContent
import androidx.activity.enableEdgeToEdge
import androidx.activity.result.contract.ActivityResultContracts
import androidx.compose.foundation.background
import androidx.compose.foundation.layout.Arrangement
import androidx.compose.foundation.layout.Box
import androidx.compose.foundation.layout.Column
import androidx.compose.foundation.layout.Row
import androidx.compose.foundation.layout.Spacer
import androidx.compose.foundation.layout.fillMaxSize
import androidx.compose.foundation.layout.fillMaxWidth
import androidx.compose.foundation.layout.padding
import androidx.compose.foundation.layout.size
import androidx.compose.foundation.layout.width
import androidx.compose.foundation.rememberScrollState
import androidx.compose.foundation.shape.CircleShape
import androidx.compose.foundation.shape.RoundedCornerShape
import androidx.compose.foundation.text.KeyboardOptions
import androidx.compose.foundation.verticalScroll
import androidx.compose.material3.Card
import androidx.compose.material3.CardDefaults
import androidx.compose.material3.FilledTonalButton
import androidx.compose.material3.HorizontalDivider
import androidx.compose.material3.Icon
import androidx.compose.material3.IconButton
import androidx.compose.material3.LocalTextStyle
import androidx.compose.material3.MaterialTheme
import androidx.compose.material3.OutlinedButton
import androidx.compose.material3.OutlinedTextField
import androidx.compose.material3.Scaffold
import androidx.compose.material3.SnackbarHost
import androidx.compose.material3.SnackbarHostState
import androidx.compose.material3.Surface
import androidx.compose.material3.Switch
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
import androidx.compose.ui.res.painterResource
import androidx.compose.ui.res.stringResource
import androidx.compose.ui.text.font.FontFamily
import androidx.compose.ui.text.font.FontWeight
import androidx.compose.ui.text.input.ImeAction
import androidx.compose.ui.text.style.TextOverflow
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

        // Draw behind the system bars and keep their icons light, since the
        // theme is always dark regardless of the system's light/dark mode.
        enableEdgeToEdge(
            statusBarStyle = SystemBarStyle.dark(Color.TRANSPARENT),
            navigationBarStyle = SystemBarStyle.dark(Color.TRANSPARENT),
        )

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

/**
 * OneUI-style single screen: a large viewing-area header, then stacked cards
 * with generous 24 dp rounding and a thin, settings-like rhythm.
 */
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
    ) { innerPadding ->
        Column(
            modifier = Modifier
                .fillMaxSize()
                .padding(innerPadding)
                .verticalScroll(rememberScrollState())
                .padding(horizontal = 20.dp)
                .padding(top = 12.dp, bottom = 28.dp),
            verticalArrangement = Arrangement.spacedBy(16.dp),
        ) {
            Header(isRunning = state.isRunning)
            MasterSwitchCard(
                isRunning = state.isRunning,
                // Starting needs a valid key; stopping is always allowed.
                enabled = state.isRunning || secretValid,
                onToggle = onToggleBeacon,
            )
            KeyCard(
                secretInput = secretInput,
                secretValid = secretValid,
                editingEnabled = !state.isRunning,
                onSecretChange = onSecretChange,
                onGenerateKey = onGenerateKey,
                onCopyKey = onCopyKey,
                onScanQr = onScanQr,
            )
            DiagnosticsCard(state)
            BatterySettingsRow(onOpenBatterySettings)
        }
    }
}

/** Large OneUI "viewing area" title with a status line underneath. */
@Composable
private fun Header(isRunning: Boolean) {
    val accent = if (isRunning) {
        MaterialTheme.colorScheme.primary
    } else {
        MaterialTheme.colorScheme.outline
    }

    Column(verticalArrangement = Arrangement.spacedBy(8.dp)) {
        Text(
            text = stringResource(R.string.ui_title),
            style = MaterialTheme.typography.headlineMedium,
            fontWeight = FontWeight.Bold,
        )
        Row(
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(8.dp),
        ) {
            Box(
                modifier = Modifier
                    .size(8.dp)
                    .clip(CircleShape)
                    .background(accent),
            )
            Text(
                text = stringResource(
                    if (isRunning) R.string.ui_status_running else R.string.ui_status_idle,
                ),
                style = MaterialTheme.typography.bodyMedium,
                color = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
    }
}

/**
 * The master switch plinth: one wide, fully clickable card. Tapping anywhere —
 * the card or the [Switch] — runs the same permission / Bluetooth / service
 * flow, and the fill turns soft blue while the beacon is live.
 */
@Composable
private fun MasterSwitchCard(
    isRunning: Boolean,
    enabled: Boolean,
    onToggle: () -> Unit,
) {
    val container = if (isRunning) {
        MaterialTheme.colorScheme.primaryContainer
    } else {
        MaterialTheme.colorScheme.surface
    }
    val subtitleColor = if (isRunning) {
        MaterialTheme.colorScheme.onPrimaryContainer.copy(alpha = 0.75f)
    } else {
        MaterialTheme.colorScheme.onSurfaceVariant
    }

    Card(
        onClick = onToggle,
        enabled = enabled,
        shape = RoundedCornerShape(26.dp),
        colors = CardDefaults.cardColors(containerColor = container),
        modifier = Modifier.fillMaxWidth(),
    ) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 20.dp, vertical = 18.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(16.dp),
        ) {
            Column(
                modifier = Modifier.weight(1f),
                verticalArrangement = Arrangement.spacedBy(2.dp),
            ) {
                Text(
                    text = stringResource(R.string.plinth_title),
                    style = MaterialTheme.typography.titleLarge,
                    fontWeight = FontWeight.SemiBold,
                )
                Text(
                    text = stringResource(
                        if (isRunning) {
                            R.string.plinth_subtitle_running
                        } else {
                            R.string.plinth_subtitle_idle
                        },
                    ),
                    style = MaterialTheme.typography.bodyMedium,
                    color = subtitleColor,
                )
            }
            Switch(
                checked = isRunning,
                onCheckedChange = { onToggle() },
                enabled = enabled,
            )
        }
    }
}

/**
 * Master-key card: the 64-character hex secret with an inline copy button, and
 * exactly two actions underneath.
 */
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
    Card(
        shape = RoundedCornerShape(24.dp),
        colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surface),
        modifier = Modifier.fillMaxWidth(),
    ) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .padding(20.dp),
            verticalArrangement = Arrangement.spacedBy(14.dp),
        ) {
            Text(
                text = stringResource(R.string.section_key_title),
                style = MaterialTheme.typography.titleMedium,
                fontWeight = FontWeight.SemiBold,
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
                shape = RoundedCornerShape(16.dp),
                textStyle = LocalTextStyle.current.copy(fontFamily = FontFamily.Monospace),
                keyboardOptions = KeyboardOptions(imeAction = ImeAction.Done),
                trailingIcon = {
                    // Copy lives inside the field so the action row stays
                    // uncluttered and holds exactly two buttons.
                    IconButton(
                        onClick = onCopyKey,
                        enabled = secretValid,
                    ) {
                        Icon(
                            painter = painterResource(R.drawable.ic_copy),
                            contentDescription = stringResource(R.string.action_copy_key),
                        )
                    }
                },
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

            Row(horizontalArrangement = Arrangement.spacedBy(10.dp)) {
                FilledTonalButton(
                    onClick = onScanQr,
                    // Locked while broadcasting: a new key would silently change
                    // what the PAM module is verifying mid-session.
                    enabled = editingEnabled,
                    modifier = Modifier.weight(1f),
                ) {
                    Icon(
                        painter = painterResource(R.drawable.ic_qr_scan),
                        contentDescription = null,
                        modifier = Modifier.size(18.dp),
                    )
                    Spacer(Modifier.width(8.dp))
                    Text(
                        text = stringResource(R.string.action_scan_qr),
                        maxLines = 1,
                        softWrap = false,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
                OutlinedButton(
                    onClick = onGenerateKey,
                    enabled = editingEnabled,
                    modifier = Modifier.weight(1f),
                ) {
                    Icon(
                        painter = painterResource(R.drawable.ic_refresh),
                        contentDescription = null,
                        modifier = Modifier.size(18.dp),
                    )
                    Spacer(Modifier.width(8.dp))
                    Text(
                        text = stringResource(R.string.action_generate_key),
                        maxLines = 1,
                        softWrap = false,
                        overflow = TextOverflow.Ellipsis,
                    )
                }
            }
        }
    }
}

/** OneUI settings-style diagnostics list. */
@Composable
private fun DiagnosticsCard(state: BeaconState) {
    Card(
        shape = RoundedCornerShape(24.dp),
        colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surface),
        modifier = Modifier.fillMaxWidth(),
    ) {
        Column(
            modifier = Modifier
                .fillMaxWidth()
                .padding(20.dp),
            verticalArrangement = Arrangement.spacedBy(14.dp),
        ) {
            Text(
                text = stringResource(R.string.section_diagnostics_title),
                style = MaterialTheme.typography.titleMedium,
                fontWeight = FontWeight.SemiBold,
            )

            Row(
                modifier = Modifier.fillMaxWidth(),
                verticalAlignment = Alignment.CenterVertically,
            ) {
                Text(
                    text = stringResource(R.string.label_time_slot),
                    style = MaterialTheme.typography.bodyMedium,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                    modifier = Modifier.weight(1f),
                )
                Text(
                    text = if (state.currentSlot > 0L) {
                        state.currentSlot.toString()
                    } else {
                        stringResource(R.string.value_none)
                    },
                    style = MaterialTheme.typography.bodyMedium,
                    fontFamily = FontFamily.Monospace,
                )
            }

            HorizontalDivider(
                thickness = 0.5.dp,
                color = MaterialTheme.colorScheme.outlineVariant,
            )

            Column(verticalArrangement = Arrangement.spacedBy(6.dp)) {
                Text(
                    text = stringResource(R.string.label_payload),
                    style = MaterialTheme.typography.labelMedium,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
                Text(
                    text = payloadPreview(state.lastPayloadHex),
                    style = MaterialTheme.typography.bodySmall,
                    fontFamily = FontFamily.Monospace,
                    // Never clipped: the hex wraps onto at most two lines.
                    softWrap = true,
                )
            }

            state.errorMessage?.let { message ->
                Surface(
                    color = MaterialTheme.colorScheme.errorContainer,
                    shape = RoundedCornerShape(12.dp),
                ) {
                    Text(
                        text = message,
                        style = MaterialTheme.typography.bodySmall,
                        color = MaterialTheme.colorScheme.onErrorContainer,
                        modifier = Modifier.padding(horizontal = 12.dp, vertical = 10.dp),
                    )
                }
            }
        }
    }
}

/**
 * Renders the 48-character payload hex as at most two monospace lines, or the
 * em-dash placeholder when idle.
 */
@Composable
private fun payloadPreview(payloadHex: String): String =
    if (payloadHex.isEmpty()) {
        stringResource(R.string.value_none)
    } else {
        payloadHex.chunked(24).joinToString("\n")
    }

/** Clickable OneUI settings row that opens the app's battery settings. */
@Composable
private fun BatterySettingsRow(onClick: () -> Unit) {
    Card(
        onClick = onClick,
        shape = RoundedCornerShape(24.dp),
        colors = CardDefaults.cardColors(containerColor = MaterialTheme.colorScheme.surface),
        modifier = Modifier.fillMaxWidth(),
    ) {
        Row(
            modifier = Modifier
                .fillMaxWidth()
                .padding(horizontal = 20.dp, vertical = 18.dp),
            verticalAlignment = Alignment.CenterVertically,
            horizontalArrangement = Arrangement.spacedBy(12.dp),
        ) {
            Column(
                modifier = Modifier.weight(1f),
                verticalArrangement = Arrangement.spacedBy(2.dp),
            ) {
                Text(
                    text = stringResource(R.string.battery_row_title),
                    style = MaterialTheme.typography.titleMedium,
                    fontWeight = FontWeight.SemiBold,
                )
                Text(
                    text = stringResource(R.string.battery_row_subtitle),
                    style = MaterialTheme.typography.bodySmall,
                    color = MaterialTheme.colorScheme.onSurfaceVariant,
                )
            }
            Icon(
                painter = painterResource(R.drawable.ic_chevron_right),
                contentDescription = null,
                tint = MaterialTheme.colorScheme.onSurfaceVariant,
            )
        }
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
