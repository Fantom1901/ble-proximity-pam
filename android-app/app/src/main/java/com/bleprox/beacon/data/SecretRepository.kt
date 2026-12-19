package com.bleprox.beacon.data

import android.content.Context
import androidx.core.content.edit
import com.bleprox.beacon.crypto.BleCrypto

/**
 * Persists the 64-character hex master secret shared with the PAM module.
 *
 * The secret lives in the app's private [Context.MODE_PRIVATE] preferences, so
 * it is only readable by this app's UID. The user is expected to copy the value
 * into `/etc/pam_ble_prox.toml` on the Linux side.
 */
class SecretRepository(context: Context) {

    private val prefs = context.applicationContext
        .getSharedPreferences(PREFS_NAME, Context.MODE_PRIVATE)

    /**
     * Returns the stored secret hex, or `null` when nothing valid has been
     * stored yet.
     */
    fun getSecretHex(): String? =
        prefs.getString(KEY_SECRET_HEX, null)
            ?.takeIf { BleCrypto.parseHexSecret(it) != null }

    /**
     * Stores [hex] after normalising it to lowercase.
     *
     * Returns `false` and leaves the stored value untouched when [hex] is not a
     * valid 64-character hex secret.
     */
    fun setSecretHex(hex: String): Boolean {
        val normalised = hex.trim().lowercase()
        if (BleCrypto.parseHexSecret(normalised) == null) return false

        prefs.edit { putString(KEY_SECRET_HEX, normalised) }
        return true
    }

    /** Returns the stored secret as raw bytes, or `null` when unset or invalid. */
    fun getSecret(): ByteArray? = getSecretHex()?.let(BleCrypto::parseHexSecret)

    /**
     * Returns the stored secret, generating and persisting a fresh one the
     * first time the app needs it.
     */
    fun getOrCreateSecretHex(): String =
        getSecretHex() ?: generateRandomSecretHex()

    /** Generates, persists and returns a brand new secret. */
    fun generateRandomSecretHex(): String {
        val generated = BleCrypto.generateRandomSecretHex()
        prefs.edit { putString(KEY_SECRET_HEX, generated) }
        return generated
    }

    companion object {
        private const val PREFS_NAME = "ble_prox_prefs"
        private const val KEY_SECRET_HEX = "secret_hex"
    }
}
