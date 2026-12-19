package com.bleprox.beacon.crypto

import java.nio.ByteBuffer
import org.junit.Assert.assertArrayEquals
import org.junit.Assert.assertEquals
import org.junit.Assert.assertFalse
import org.junit.Assert.assertNotEquals
import org.junit.Assert.assertNotNull
import org.junit.Assert.assertNull
import org.junit.Assert.assertTrue
import org.junit.Test

class BleCryptoTest {

    private companion object {
        /** `1700000000 / 5` — the slot used by the shared reference vectors. */
        const val VECTOR_SLOT = 340_000_000L

        /** Must match `VECTOR_PAYLOAD_ZERO_KEY` in `pam-module/src/crypto.rs`. */
        const val VECTOR_PAYLOAD_ZERO_KEY =
            "000000001443fd0091bcfd623f52790e18c171dd09323b3e"

        /** Must match `VECTOR_PAYLOAD_ONES_KEY` in `pam-module/src/crypto.rs`. */
        const val VECTOR_PAYLOAD_ONES_KEY =
            "000000001443fd00fc30fedc53819b22a2631c5e595fd876"

        const val VALID_SECRET_HEX =
            "00112233445566778899aabbccddeeff00112233445566778899aabbccddeeff"
    }

    // ------------------------------------------------------- protocol consts --

    @Test
    fun `protocol constants match the wire contract`() {
        assertEquals(0xFFFF, BleCrypto.COMPANY_ID)
        assertEquals(24, BleCrypto.PAYLOAD_LEN)
        assertEquals(5L, BleCrypto.SLOT_DURATION_SECS)
        assertEquals(16, BleCrypto.TAG_LEN)

        // The payload plus the 2-byte company id must fit a legacy packet.
        assertTrue(BleCrypto.PAYLOAD_LEN + 2 <= 31)
    }

    // ---------------------------------------------- cross-platform vectors --

    @Test
    fun `payload matches the rust reference vector for an all-zero key`() {
        val payload = BleCrypto.buildPayload(ByteArray(32) { 0x00 }, VECTOR_SLOT)

        assertEquals(VECTOR_PAYLOAD_ZERO_KEY, BleCrypto.toHex(payload))
    }

    @Test
    fun `payload matches the rust reference vector for an all-ones key`() {
        val payload = BleCrypto.buildPayload(ByteArray(32) { 0xFF.toByte() }, VECTOR_SLOT)

        assertEquals(VECTOR_PAYLOAD_ONES_KEY, BleCrypto.toHex(payload))
    }

    @Test
    fun `reference vector payload has the documented layout`() {
        val payload = BleCrypto.buildPayload(ByteArray(32) { 0x00 }, VECTOR_SLOT)

        assertEquals(BleCrypto.PAYLOAD_LEN, payload.size)
        // time_slot = 340000000 = 0x1443FD00, big-endian.
        assertArrayEquals(
            byteArrayOf(0x00, 0x00, 0x00, 0x00, 0x14, 0x43, 0xFD.toByte(), 0x00),
            payload.copyOfRange(0, 8),
        )
        // The tag is the first 16 bytes of the full 32-byte HMAC-SHA256 digest.
        assertArrayEquals(
            BleCrypto.computeTag(ByteArray(32) { 0x00 }, VECTOR_SLOT),
            payload.copyOfRange(8, BleCrypto.PAYLOAD_LEN),
        )
    }

    // ------------------------------------------------------------ time slot --

    @Test
    fun `currentTimeSlot divides unix seconds by the slot duration`() {
        assertEquals(VECTOR_SLOT, BleCrypto.currentTimeSlot(1_700_000_000_000L))
    }

    @Test
    fun `currentTimeSlot only advances on slot boundaries`() {
        assertEquals(0L, BleCrypto.currentTimeSlot(0L))
        assertEquals(0L, BleCrypto.currentTimeSlot(4_999L))
        assertEquals(1L, BleCrypto.currentTimeSlot(5_000L))
        assertEquals(1L, BleCrypto.currentTimeSlot(9_999L))
        assertEquals(2L, BleCrypto.currentTimeSlot(10_000L))
    }

    @Test
    fun `currentTimeSlot uses the wall clock by default`() {
        // 5 s of slack: the call cannot straddle more than one boundary.
        val expected = System.currentTimeMillis() / 1000L / 5L
        assertTrue(kotlin.math.abs(BleCrypto.currentTimeSlot() - expected) <= 1L)
    }

    // -------------------------------------------------------------- toHex --

    @Test
    fun `toHex emits lowercase and masks signed bytes`() {
        assertEquals("", BleCrypto.toHex(ByteArray(0)))
        assertEquals("00", BleCrypto.toHex(byteArrayOf(0x00)))
        assertEquals("000f10ff", BleCrypto.toHex(byteArrayOf(0x00, 0x0F, 0x10, 0xFF.toByte())))
        assertEquals("ff", BleCrypto.toHex(byteArrayOf((-1).toByte())))
    }

    // ------------------------------------------------------ parseHexSecret --

    @Test
    fun `parseHexSecret decodes a valid lowercase secret`() {
        val secret = BleCrypto.parseHexSecret(VALID_SECRET_HEX)

        assertNotNull(secret)
        assertEquals(BleCrypto.SECRET_LEN, secret!!.size)
        assertEquals(0x00, secret[0].toInt())
        assertEquals(0x11, secret[1].toInt())
        assertEquals(0xEE.toByte(), secret[14])
        assertEquals(0xFF.toByte(), secret[31])
    }

    @Test
    fun `parseHexSecret accepts uppercase`() {
        val lower = BleCrypto.parseHexSecret(VALID_SECRET_HEX)
        val upper = BleCrypto.parseHexSecret(VALID_SECRET_HEX.uppercase())

        assertArrayEquals(lower, upper)
    }

    @Test
    fun `parseHexSecret trims surrounding whitespace`() {
        val expected = BleCrypto.parseHexSecret(VALID_SECRET_HEX)

        assertArrayEquals(expected, BleCrypto.parseHexSecret("  $VALID_SECRET_HEX\n"))
        assertArrayEquals(expected, BleCrypto.parseHexSecret("\t$VALID_SECRET_HEX  "))
    }

    @Test
    fun `parseHexSecret rejects an odd length secret`() {
        // 63 characters: valid digits, but not a whole number of bytes.
        assertNull(BleCrypto.parseHexSecret(VALID_SECRET_HEX.dropLast(1)))
    }

    @Test
    fun `parseHexSecret rejects wrong lengths`() {
        assertNull(BleCrypto.parseHexSecret(""))
        assertNull(BleCrypto.parseHexSecret(VALID_SECRET_HEX.dropLast(2))) // 62
        assertNull(BleCrypto.parseHexSecret(VALID_SECRET_HEX + "ab")) // 66
        assertNull(BleCrypto.parseHexSecret(VALID_SECRET_HEX + "a")) // 65
    }

    @Test
    fun `parseHexSecret rejects non-hex characters`() {
        // Same length, one bad digit at the very end.
        assertNull(BleCrypto.parseHexSecret(VALID_SECRET_HEX.dropLast(1) + "z"))

        // Whitespace *inside* the value is not trimmed away.
        assertNull(BleCrypto.parseHexSecret(VALID_SECRET_HEX.dropLast(1) + " "))

        // `0x` prefix, dashes, and other hex-ish decorations are all rejected.
        assertNull(BleCrypto.parseHexSecret("0x" + VALID_SECRET_HEX.drop(2)))
        assertNull(BleCrypto.parseHexSecret(VALID_SECRET_HEX.dropLast(1) + "-"))
    }

    // ------------------------------------------- generateRandomSecretHex --

    @Test
    fun `generateRandomSecretHex returns a valid 64 character secret`() {
        repeat(16) {
            val hex = BleCrypto.generateRandomSecretHex()

            assertEquals(BleCrypto.SECRET_HEX_LEN, hex.length)
            assertEquals(hex.lowercase(), hex)
            assertTrue("not hex: $hex", hex.all { it in "0123456789abcdef" })

            val secret = BleCrypto.parseHexSecret(hex)
            assertNotNull(secret)
            assertEquals(BleCrypto.SECRET_LEN, secret!!.size)
        }
    }

    @Test
    fun `generateRandomSecretHex does not repeat itself`() {
        val first = BleCrypto.generateRandomSecretHex()
        val second = BleCrypto.generateRandomSecretHex()

        assertNotEquals(first, second)
    }

    // ----------------------------------------------------------- round trip --

    @Test
    fun `a generated secret round-trips through the payload builder`() {
        val secret = BleCrypto.parseHexSecret(BleCrypto.generateRandomSecretHex())!!

        val payload = BleCrypto.buildPayload(secret, 42L)

        assertEquals(BleCrypto.PAYLOAD_LEN, payload.size)
        assertEquals(BleCrypto.toHex(ByteBuffer.allocate(8).putLong(42L).array()), BleCrypto.toHex(payload.copyOfRange(0, 8)))
        assertEquals(BleCrypto.toHex(BleCrypto.computeTag(secret, 42L)), BleCrypto.toHex(payload.copyOfRange(8, 24)))
        assertFalse(BleCrypto.toHex(payload).isEmpty())
    }
}
