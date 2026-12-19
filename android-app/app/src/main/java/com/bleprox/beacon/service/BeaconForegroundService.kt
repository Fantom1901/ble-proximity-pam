package com.bleprox.beacon.service

import android.Manifest
import android.app.Notification
import android.app.NotificationChannel
import android.app.NotificationManager
import android.app.PendingIntent
import android.app.Service
import android.bluetooth.BluetoothManager
import android.bluetooth.le.AdvertiseCallback
import android.bluetooth.le.AdvertiseData
import android.bluetooth.le.AdvertiseSettings
import android.bluetooth.le.BluetoothLeAdvertiser
import android.content.Context
import android.content.Intent
import android.content.pm.PackageManager
import android.content.pm.ServiceInfo
import android.os.Build
import android.os.IBinder
import android.util.Log
import androidx.core.app.NotificationCompat
import androidx.core.app.NotificationManagerCompat
import androidx.core.content.ContextCompat
import com.bleprox.beacon.MainActivity
import com.bleprox.beacon.R
import com.bleprox.beacon.crypto.BleCrypto
import com.bleprox.beacon.data.SecretRepository
import kotlinx.coroutines.CoroutineScope
import kotlinx.coroutines.Dispatchers
import kotlinx.coroutines.Job
import kotlinx.coroutines.SupervisorJob
import kotlinx.coroutines.cancel
import kotlinx.coroutines.delay
import kotlinx.coroutines.flow.MutableStateFlow
import kotlinx.coroutines.flow.StateFlow
import kotlinx.coroutines.flow.asStateFlow
import kotlinx.coroutines.isActive
import kotlinx.coroutines.launch
import kotlinx.coroutines.suspendCancellableCoroutine
import kotlin.coroutines.resume

/**
 * Snapshot of what the beacon is doing, published for the UI to collect.
 */
data class BeaconState(
    /** `true` while the advertiser is running. */
    val isRunning: Boolean = false,
    /** Time slot currently being broadcast, or `0` when idle. */
    val currentSlot: Long = 0L,
    /** Lowercase hex of the payload currently on the air, empty when idle. */
    val lastPayloadHex: String = "",
    /** Why the service stopped, or `null` when everything is fine. */
    val errorMessage: String? = null,
)

/**
 * Hosts the BLE advertiser loop so broadcasting survives the app going to the
 * background (including Samsung OneUI's aggressive app freezing).
 *
 * Start it with [ACTION_START] and stop it with [ACTION_STOP]; the same action
 * backs the "Stop" button on the persistent notification.
 */
class BeaconForegroundService : Service() {

    private val scope = CoroutineScope(SupervisorJob() + Dispatchers.Default)

    private var advertisingJob: Job? = null
    private var advertiser: BluetoothLeAdvertiser? = null

    /** Callback of the advertisement currently on the air, if any. */
    private var activeCallback: AdvertiseCallback? = null

    override fun onBind(intent: Intent?): IBinder? = null

    override fun onStartCommand(intent: Intent?, flags: Int, startId: Int): Int {
        when (intent?.action) {
            ACTION_STOP -> {
                // Teardown happens in onDestroy().
                stopSelf()
                return START_NOT_STICKY
            }

            // A null action means the system restarted us after a kill.
            ACTION_START, null -> startBeacon()

            else -> return START_NOT_STICKY
        }
        return START_STICKY
    }

    override fun onDestroy() {
        scope.cancel()
        stopAdvertising()
        removeNotification()

        // Keep `errorMessage` so the UI can still surface why we stopped; the
        // rest of the snapshot describes a service that is no longer running.
        _state.value = BeaconState(errorMessage = _state.value.errorMessage)

        super.onDestroy()
    }

    // ---------------------------------------------------------------- start --

    private fun startBeacon() {
        // onStartCommand can arrive more than once; never run two loops.
        if (advertisingJob?.isActive == true) return

        val advertiser = resolveAdvertiser()
        if (advertiser == null) {
            fail(getString(R.string.error_bluetooth_unavailable))
            return
        }
        this.advertiser = advertiser

        val secretHex = SecretRepository(this).getOrCreateSecretHex()
        val secret = BleCrypto.parseHexSecret(secretHex)
        if (secret == null) {
            fail(getString(R.string.error_secret_invalid))
            return
        }

        createNotificationChannel()
        startForegroundNotification()

        advertisingJob = scope.launch { advertisingLoop(advertiser, secret) }
    }

    /**
     * Returns a usable LE advertiser, or `null` with a log line explaining why.
     */
    private fun resolveAdvertiser(): BluetoothLeAdvertiser? {
        if (!hasAdvertisePermission()) {
            Log.w(TAG, "BLUETOOTH_ADVERTISE permission has not been granted")
            return null
        }

        return try {
            val manager = getSystemService(Context.BLUETOOTH_SERVICE) as? BluetoothManager
            val adapter = manager?.adapter
            // `isEnabled()` needs BLUETOOTH_CONNECT on API 31+; a missing grant
            // surfaces as a SecurityException and is handled below.
            if (adapter == null || !adapter.isEnabled) null else adapter.bluetoothLeAdvertiser
        } catch (e: SecurityException) {
            Log.w(TAG, "Bluetooth adapter is not accessible", e)
            null
        }
    }

    /** `BLUETOOTH_ADVERTISE` only exists as a runtime permission from API 31. */
    private fun hasAdvertisePermission(): Boolean =
        Build.VERSION.SDK_INT < Build.VERSION_CODES.S ||
            ContextCompat.checkSelfPermission(
                this,
                Manifest.permission.BLUETOOTH_ADVERTISE,
            ) == PackageManager.PERMISSION_GRANTED

    /** Records [message] and shuts the service down. */
    private fun fail(message: String) {
        Log.w(TAG, message)
        _state.value = BeaconState(isRunning = false, errorMessage = message)
        stopSelf()
    }

    // ----------------------------------------------------------- advertise --

    /**
     * Re-broadcasts only when the time slot actually changes, to avoid needless
     * radio churn.
     */
    private suspend fun CoroutineScope.advertisingLoop(
        advertiser: BluetoothLeAdvertiser,
        secret: ByteArray,
    ) {
        var activeSlot: Long? = null

        while (isActive) {
            val slot = BleCrypto.currentTimeSlot()
            if (slot != activeSlot) {
                val payload = BleCrypto.buildPayload(secret, slot)
                if (advertise(advertiser, payload)) {
                    activeSlot = slot
                    _state.value = BeaconState(
                        isRunning = true,
                        currentSlot = slot,
                        lastPayloadHex = BleCrypto.toHex(payload),
                    )
                } else {
                    // Leave the slot unset so the next tick retries.
                    activeSlot = null
                }
            }
            delay(SLOT_POLL_INTERVAL_MS)
        }
    }

    /**
     * Puts [payload] on the air, replacing whatever was advertised before.
     *
     * Returns `true` once the platform confirms the advertisement started.
     */
    private suspend fun advertise(
        advertiser: BluetoothLeAdvertiser,
        payload: ByteArray,
    ): Boolean {
        // A second startAdvertising() while one is live is rejected, so the
        // previous advertisement always goes down first.
        stopAdvertising()

        val settings = AdvertiseSettings.Builder()
            .setAdvertiseMode(AdvertiseSettings.ADVERTISE_MODE_LOW_LATENCY)
            .setTxPowerLevel(AdvertiseSettings.ADVERTISE_TX_POWER_MEDIUM)
            .setConnectable(false)
            .setTimeout(0)
            .build()

        // Manufacturer data only: the 24-byte payload plus the 2-byte company id
        // consumes 27 of the 31 bytes a legacy packet allows, so neither the
        // device name nor the TX power level may be included.
        val data = AdvertiseData.Builder()
            .addManufacturerData(BleCrypto.COMPANY_ID, payload)
            .build()

        return try {
            suspendCancellableCoroutine { continuation ->
                val callback = object : AdvertiseCallback() {
                    override fun onStartSuccess(settingsInEffect: AdvertiseSettings) {
                        if (continuation.isActive) continuation.resume(true)
                    }

                    override fun onStartFailure(errorCode: Int) {
                        Log.w(TAG, "startAdvertising() failed with error code $errorCode")
                        if (continuation.isActive) continuation.resume(false)
                    }
                }

                activeCallback = callback
                continuation.invokeOnCancellation { advertiser.stopAdvertising(callback) }
                advertiser.startAdvertising(settings, data, callback)
            }
        } catch (e: SecurityException) {
            Log.w(TAG, "startAdvertising() denied", e)
            false
        }
    }

    /** Takes the current advertisement off the air, if there is one. */
    private fun stopAdvertising() {
        val callback = activeCallback ?: return
        activeCallback = null

        val advertiser = this.advertiser ?: return
        try {
            advertiser.stopAdvertising(callback)
        } catch (e: SecurityException) {
            Log.w(TAG, "stopAdvertising() denied", e)
        }
    }

    // -------------------------------------------------------- notification --

    private fun createNotificationChannel() {
        val manager = getSystemService(NotificationManager::class.java) ?: return
        val channel = NotificationChannel(
            CHANNEL_ID,
            getString(R.string.notification_channel_name),
            // Low importance: persistent, but never buzzes or pops up.
            NotificationManager.IMPORTANCE_LOW,
        ).apply {
            description = getString(R.string.notification_channel_description)
            setShowBadge(false)
        }
        manager.createNotificationChannel(channel)
    }

    private fun startForegroundNotification() {
        val notification = buildNotification()
        if (Build.VERSION.SDK_INT >= Build.VERSION_CODES.Q) {
            startForeground(
                NOTIFICATION_ID,
                notification,
                ServiceInfo.FOREGROUND_SERVICE_TYPE_CONNECTED_DEVICE,
            )
        } else {
            startForeground(NOTIFICATION_ID, notification)
        }
    }

    private fun buildNotification(): Notification {
        val contentIntent = PendingIntent.getActivity(
            this,
            REQUEST_CONTENT,
            Intent(this, MainActivity::class.java),
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )
        val stopIntent = PendingIntent.getService(
            this,
            REQUEST_STOP,
            Intent(this, BeaconForegroundService::class.java).setAction(ACTION_STOP),
            PendingIntent.FLAG_UPDATE_CURRENT or PendingIntent.FLAG_IMMUTABLE,
        )

        return NotificationCompat.Builder(this, CHANNEL_ID)
            .setSmallIcon(R.drawable.ic_beacon_notification)
            .setContentTitle(getString(R.string.notification_title))
            .setContentText(getString(R.string.notification_text))
            .setContentIntent(contentIntent)
            .setOngoing(true)
            .setSilent(true)
            .setShowWhen(false)
            .setPriority(NotificationCompat.PRIORITY_LOW)
            .setCategory(NotificationCompat.CATEGORY_SERVICE)
            .setForegroundServiceBehavior(NotificationCompat.FOREGROUND_SERVICE_IMMEDIATE)
            .addAction(0, getString(R.string.notification_action_stop), stopIntent)
            .build()
    }

    private fun removeNotification() {
        stopForeground(STOP_FOREGROUND_REMOVE)
        NotificationManagerCompat.from(this).cancel(NOTIFICATION_ID)
    }

    companion object {
        /** Starts (or restarts) broadcasting. */
        const val ACTION_START = "com.bleprox.beacon.action.START"

        /** Stops broadcasting and tears the service down. */
        const val ACTION_STOP = "com.bleprox.beacon.action.STOP"

        private const val TAG = "BeaconService"
        private const val CHANNEL_ID = "beacon_advertising"
        private const val NOTIFICATION_ID = 1
        private const val REQUEST_CONTENT = 0
        private const val REQUEST_STOP = 1

        /**
         * How often the time slot is re-checked. A slot lasts 5 s, so 500 ms
         * keeps the advertisement aligned with the verifier's ±1 slot window.
         */
        private const val SLOT_POLL_INTERVAL_MS = 500L

        private val _state = MutableStateFlow(BeaconState())

        /** Live state of the beacon, collectable from the UI. */
        val state: StateFlow<BeaconState> = _state.asStateFlow()
    }
}
