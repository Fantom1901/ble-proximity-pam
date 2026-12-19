package com.bleprox.beacon.crypto

import java.nio.ByteBuffer
import java.security.SecureRandom
import javax.crypto.Mac
import javax.crypto.spec.SecretKeySpec

/**
 * Cryptographic core of the BLE proximity protocol.
 *
 * Pure JVM code with no Android dependencies, so it is directly unit-testable
 * and can be cross-checked against the Rust verifier in `pam-module/`.
 *
 * # Wire format (see the repository `AGENTS.md`)
 *
 * The manufacturer-specific payload is exactly [PAYLOAD_LEN] (24) bytes:
 *
 * ```
 * offset  len  field
 * 0       8    time_slot  (u64, BIG-endian) = floor(unix_timestamp_secs / 5)
 * 8       16   mac_tag    (first 16 bytes of HMAC-SHA256(master_secret, time_slot_be))
 * ```
 *
 * The 24-byte payload, prefixed on the wire by the little-endian company
 * identifier [COMPANY_ID], must fit the 31-byte legacy advertising limit, so the
 * device name and TX power level must never be added to the packet.
 */
object BleCrypto {

    /** Manufacturer-specific-data company identifier, transmitted as `FF FF`. */
    const val COMPANY_ID = 0xFFFF

    /** Exact length of the manufacturer-specific payload, in bytes. */
    const val PAYLOAD_LEN = 24

    /** Duration of a single time slot, in seconds. */
    const val SLOT_DURATION_SECS = 5L

    /** Length of the truncated HMAC tag, in bytes. */
    const val TAG_LEN = 16

    /** Length of the master secret, in bytes. */
    const val SECRET_LEN = 32

    /** Length of the master secret in hex characters. */
    const val SECRET_HEX_LEN = SECRET_LEN * 2

    private const val MAC_ALGORITHM = "HmacSHA256"
    private const val SLOT_BYTES = 8
    private const val HEX_DIGITS = "0123456789abcdef"

    private val secureRandom = SecureRandom()

    /**
     * Returns the time slot for [nowMillis]: `floor(unix_timestamp_secs / 5)`.
     */
    fun currentTimeSlot(nowMillis: Long = System.currentTimeMillis()): Long =
        (nowMillis / 1000L) / SLOT_DURATION_SECS

    /**
     * Decodes a 64-character hex master secret into [SECRET_LEN] bytes.
     *
     * The input is trimmed first, so a trailing newline from a copy-paste is
     * harmless. Returns `null` for anything that is not exactly 64 ASCII hex
     * characters — including odd-length strings and stray whitespace inside the
     * value.
     */
    fun parseHexSecret(hex: String): ByteArray? {
        val trimmed = hex.trim()
        if (trimmed.length != SECRET_HEX_LEN) return null

        val secret = ByteArray(SECRET_LEN)
        for (i in 0 until SECRET_LEN) {
            val high = hexDigit(trimmed[i * 2])
            val low = hexDigit(trimmed[i * 2 + 1])
            if (high < 0 || low < 0) return null
            secret[i] = ((high shl 4) or low).toByte()
        }
        return secret
    }

    /**
     * Generates a fresh [SECRET_LEN]-byte master secret from a CSPRNG and
     * returns it as 64 lowercase hex characters.
     */
    fun generateRandomSecretHex(): String {
        val bytes = ByteArray(SECRET_LEN)
        secureRandom.nextBytes(bytes)
        return toHex(bytes)
    }

    /**
     * Computes the truncated authentication tag for [timeSlot]: the first
     * [TAG_LEN] bytes of `HMAC-SHA256(key = secret, msg = timeSlot_be)`.
     */
    fun computeTag(secret: ByteArray, timeSlot: Long): ByteArray {
        val mac = Mac.getInstance(MAC_ALGORITHM)
        mac.init(SecretKeySpec(secret, MAC_ALGORITHM))

        val full = mac.doFinal(encodeSlot(timeSlot))
        return full.copyOf(TAG_LEN)
    }

    /**
     * Builds the [PAYLOAD_LEN]-byte manufacturer-specific payload for
     * [timeSlot]: the 8-byte big-endian slot followed by the [TAG_LEN]-byte tag.
     */
    fun buildPayload(secret: ByteArray, timeSlot: Long): ByteArray {
        val payload = ByteArray(PAYLOAD_LEN)
        encodeSlot(timeSlot).copyInto(payload, destinationOffset = 0)
        computeTag(secret, timeSlot).copyInto(payload, destinationOffset = SLOT_BYTES)
        return payload
    }

    /** Formats [bytes] as lowercase hex. */
    fun toHex(bytes: ByteArray): String {
        val out = CharArray(bytes.size * 2)
        for (i in bytes.indices) {
            val value = bytes[i].toInt() and 0xFF
            out[i * 2] = HEX_DIGITS[value ushr 4]
            out[i * 2 + 1] = HEX_DIGITS[value and 0x0F]
        }
        return String(out)
    }

    /** Encodes [timeSlot] as 8 big-endian bytes. */
    private fun encodeSlot(timeSlot: Long): ByteArray =
        ByteBuffer.allocate(SLOT_BYTES).putLong(timeSlot).array()

    /** Returns the value of a strict ASCII hex digit, or `-1` if [c] is not one. */
    private fun hexDigit(c: Char): Int = when (c) {
        in '0'..'9' -> c - '0'
        in 'a'..'f' -> c - 'a' + 10
        in 'A'..'F' -> c - 'A' + 10
        else -> -1
    }
}
