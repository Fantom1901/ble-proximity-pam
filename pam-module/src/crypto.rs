//! Pure cryptographic core of the BLE proximity protocol.
//!
//! This module is deliberately free of any BlueZ or PAM dependency so that it
//! can be unit-tested in isolation and cross-checked against the Android client
//! on the other side of the wire.
//!
//! # Wire format (see the repository `AGENTS.md`, "BLE Wire Protocol Contract")
//!
//! The manufacturer-specific payload is exactly [`PAYLOAD_LEN`] (24) bytes and
//! is split as follows:
//!
//! ```text
//! offset  len  field
//! 0       8    time_slot  (u64, BIG-endian) = floor(unix_timestamp_secs / 5)
//! 8       16   mac_tag    (first 16 bytes of HMAC-SHA256(master_secret, time_slot_be))
//! ```
//!
//! The full 24-byte payload, prefixed on the wire by the little-endian company
//! identifier [`COMPANY_ID`], must fit in the 31-byte legacy advertising limit.

use std::time::{SystemTime, UNIX_EPOCH};

use hmac::{Hmac, KeyInit, Mac};
use sha2::Sha256;
use subtle::ConstantTimeEq;

/// Manufacturer-specific-data company identifier (Bluetooth SIG "no company"
/// placeholder), transmitted little-endian as `FF FF`.
pub const COMPANY_ID: u16 = 0xFFFF;

/// Exact length of the manufacturer-specific payload, in bytes.
pub const PAYLOAD_LEN: usize = 24;

/// Duration of a single time slot, in seconds.
pub const SLOT_DURATION_SECS: u64 = 5;

/// Length of the truncated HMAC tag, in bytes.
pub const TAG_LEN: usize = 16;

/// Number of bytes used to encode `time_slot` on the wire.
const SLOT_BYTES: usize = 8;

/// Accepted clock-drift window, in slots, on either side of `now_slot`
/// (±5 seconds).
const SLOT_WINDOW: u64 = 1;

/// HMAC-SHA256 instantiated over the shared 32-byte master secret.
type HmacSha256 = Hmac<Sha256>;

/// Compile-time guarantee that the payload still fits the 31-byte legacy
/// advertising-data limit once the 2-byte company identifier is prepended.
const _: () = assert!(PAYLOAD_LEN + 2 <= 31);

/// Returns the current time slot: `floor(unix_timestamp_secs / SLOT_DURATION_SECS)`.
///
/// Returns `None` if the system clock is set before the Unix epoch, which the
/// caller must treat as a fail-safe condition (`PAM_IGNORE`).
pub fn current_time_slot() -> Option<u64> {
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).ok()?.as_secs();
    Some(secs / SLOT_DURATION_SECS)
}

/// Computes the truncated authentication tag for `time_slot`:
/// the first [`TAG_LEN`] bytes of `HMAC-SHA256(key = secret, msg = time_slot_be)`.
pub fn compute_tag(secret: &[u8; 32], time_slot: u64) -> [u8; TAG_LEN] {
    let mut mac = HmacSha256::new_from_slice(secret).expect("HMAC accepts a key of any length");
    mac.update(&time_slot.to_be_bytes());

    let digest = mac.finalize().into_bytes();

    let mut tag = [0u8; TAG_LEN];
    tag.copy_from_slice(&digest[..TAG_LEN]);
    tag
}

/// Builds the 24-byte manufacturer-specific payload for `time_slot`.
pub fn build_payload(secret: &[u8; 32], time_slot: u64) -> [u8; PAYLOAD_LEN] {
    let mut payload = [0u8; PAYLOAD_LEN];
    payload[..SLOT_BYTES].copy_from_slice(&time_slot.to_be_bytes());
    payload[SLOT_BYTES..].copy_from_slice(&compute_tag(secret, time_slot));
    payload
}

/// Verifies a received payload against the shared secret.
///
/// Returns `true` only if all of the following hold:
///
/// 1. `payload` is exactly [`PAYLOAD_LEN`] bytes long;
/// 2. its `time_slot` falls within `now_slot ± SLOT_WINDOW` slots (saturating,
///    so `now_slot == 0` cannot underflow);
/// 3. its tag matches the expected tag in constant time.
///
/// Any other input — including malformed lengths — yields `false`. This
/// function never panics, so the caller can map `false` straight onto
/// `PAM_IGNORE` (see the fail-safe rule in `AGENTS.md`).
pub fn verify_payload(secret: &[u8; 32], payload: &[u8], now_slot: u64) -> bool {
    if payload.len() != PAYLOAD_LEN {
        return false;
    }

    let mut slot_bytes = [0u8; SLOT_BYTES];
    slot_bytes.copy_from_slice(&payload[..SLOT_BYTES]);
    let packet_slot = u64::from_be_bytes(slot_bytes);

    // Reject anything outside the tolerated clock-drift window before doing any
    // HMAC work. Saturating arithmetic keeps `now_slot == 0` panic-free.
    let lower = now_slot.saturating_sub(SLOT_WINDOW);
    let upper = now_slot.saturating_add(SLOT_WINDOW);
    if packet_slot < lower || packet_slot > upper {
        return false;
    }

    let expected = compute_tag(secret, packet_slot);
    let received = &payload[SLOT_BYTES..];

    // `payload.len() == PAYLOAD_LEN`, so `received` is exactly TAG_LEN bytes;
    // `subtle` still handles a length mismatch without early-exiting.
    bool::from(expected.as_slice().ct_eq(received))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Fixed master secret used by the cross-platform test vectors below.
    const ZERO_SECRET: [u8; 32] = [0x00; 32];

    /// Second fixed master secret, to prove the key actually feeds the HMAC.
    const ONES_SECRET: [u8; 32] = [0xFF; 32];

    /// `1700000000 / 5`, i.e. the slot at Unix time 1700000000.
    const VECTOR_SLOT: u64 = 340_000_000;

    /// Expected payload for `ZERO_SECRET` at `VECTOR_SLOT`.
    const VECTOR_PAYLOAD_ZERO_KEY: &str = "000000001443fd0091bcfd623f52790e18c171dd09323b3e";

    /// Expected payload for `ONES_SECRET` at `VECTOR_SLOT`.
    const VECTOR_PAYLOAD_ONES_KEY: &str = "000000001443fd00fc30fedc53819b22a2631c5e595fd876";

    #[test]
    fn constants_match_protocol_contract() {
        assert_eq!(COMPANY_ID, 0xFFFF);
        assert_eq!(PAYLOAD_LEN, 24);
        assert_eq!(SLOT_DURATION_SECS, 5);
        assert_eq!(TAG_LEN, 16);
    }

    #[test]
    fn current_time_slot_tracks_system_clock() {
        let slot = current_time_slot().expect("clock is after the Unix epoch");

        let expected = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock is after the Unix epoch")
            .as_secs()
            / SLOT_DURATION_SECS;

        // Allow a one-slot difference in case the test straddles a boundary.
        assert!(slot.abs_diff(expected) <= 1, "{slot} vs {expected}");
    }

    #[test]
    fn accepts_current_and_adjacent_slots() {
        let now_slot: u64 = 340_000_000;

        for offset in [-1i64, 0, 1] {
            let slot = now_slot.checked_add_signed(offset).expect("in range");
            let payload = build_payload(&ZERO_SECRET, slot);
            assert!(
                verify_payload(&ZERO_SECRET, &payload, now_slot),
                "slot offset {offset} should be accepted"
            );
        }
    }

    #[test]
    fn rejects_slots_outside_window() {
        let now_slot: u64 = 340_000_000;

        for offset in [-2i64, 2, -100, 100] {
            let slot = now_slot.checked_add_signed(offset).expect("in range");
            let payload = build_payload(&ZERO_SECRET, slot);
            assert!(
                !verify_payload(&ZERO_SECRET, &payload, now_slot),
                "slot offset {offset} should be rejected"
            );
        }
    }

    #[test]
    fn rejects_flipped_bit_in_tag() {
        let now_slot = 340_000_000;
        let mut payload = build_payload(&ZERO_SECRET, now_slot);

        // Flip the lowest bit of the first tag byte, and of the last one.
        for index in [SLOT_BYTES, PAYLOAD_LEN - 1] {
            payload[index] ^= 0x01;
            assert!(
                !verify_payload(&ZERO_SECRET, &payload, now_slot),
                "corrupted tag byte {index} must be rejected"
            );
            payload[index] ^= 0x01;
        }

        // Sanity check: restoring the bit makes the payload valid again.
        assert!(verify_payload(&ZERO_SECRET, &payload, now_slot));
    }

    #[test]
    fn rejects_flipped_bit_in_slot() {
        let now_slot = 340_000_000;
        let original = build_payload(&ZERO_SECRET, now_slot);

        // Flipping a high bit of the slot pushes it far outside the window.
        let mut far = original;
        far[0] ^= 0x01;
        assert!(!verify_payload(&ZERO_SECRET, &far, now_slot));

        // Flipping the lowest bit moves the slot by exactly one — still inside
        // the window, so only the HMAC check can catch it.
        let mut near = original;
        near[SLOT_BYTES - 1] ^= 0x01;
        let near_slot = u64::from_be_bytes(near[..SLOT_BYTES].try_into().expect("8 bytes"));
        assert_eq!(
            near_slot.abs_diff(now_slot),
            1,
            "the flip must stay inside the ±1 slot window"
        );
        assert!(
            !verify_payload(&ZERO_SECRET, &near, now_slot),
            "slot/tag mismatch must be rejected"
        );
    }

    #[test]
    fn rejects_wrong_length() {
        let now_slot = 340_000_000;
        let payload = build_payload(&ZERO_SECRET, now_slot);

        let short = &payload[..PAYLOAD_LEN - 1]; // 23 bytes
        let long = [&payload[..], &[0u8][..]].concat(); // 25 bytes
        assert_eq!(short.len(), 23);
        assert_eq!(long.len(), 25);

        assert!(!verify_payload(&ZERO_SECRET, short, now_slot));
        assert!(!verify_payload(&ZERO_SECRET, &long, now_slot));
        assert!(!verify_payload(&ZERO_SECRET, &[], now_slot));
    }

    #[test]
    fn rejects_payload_built_with_other_secret() {
        let now_slot = 340_000_000;
        let payload = build_payload(&ONES_SECRET, now_slot);

        assert!(!verify_payload(&ZERO_SECRET, &payload, now_slot));
        assert!(verify_payload(&ONES_SECRET, &payload, now_slot));
    }

    #[test]
    fn handles_zero_slot_without_panicking() {
        // `now_slot == 0` must not underflow: the window is [0, 1].
        assert!(verify_payload(
            &ZERO_SECRET,
            &build_payload(&ZERO_SECRET, 0),
            0
        ));
        assert!(verify_payload(
            &ZERO_SECRET,
            &build_payload(&ZERO_SECRET, 1),
            0
        ));
        assert!(!verify_payload(
            &ZERO_SECRET,
            &build_payload(&ZERO_SECRET, 2),
            0
        ));
        assert!(!verify_payload(
            &ZERO_SECRET,
            &build_payload(&ZERO_SECRET, u64::MAX),
            0
        ));
    }

    #[test]
    fn handles_maximum_slot_without_panicking() {
        // `now_slot == u64::MAX` must not overflow: the window is [MAX - 1, MAX].
        assert!(verify_payload(
            &ZERO_SECRET,
            &build_payload(&ZERO_SECRET, u64::MAX),
            u64::MAX
        ));
        assert!(!verify_payload(
            &ZERO_SECRET,
            &build_payload(&ZERO_SECRET, u64::MAX - 2),
            u64::MAX
        ));
    }

    #[test]
    fn deterministic_test_vector_zero_key() {
        let payload = build_payload(&ZERO_SECRET, VECTOR_SLOT);

        assert_eq!(
            hex::encode(payload),
            VECTOR_PAYLOAD_ZERO_KEY,
            "wire format changed — the Android client would stop matching"
        );

        // The tag is the first 16 bytes of the full 32-byte HMAC-SHA256 digest.
        assert_eq!(
            hex::encode(compute_tag(&ZERO_SECRET, VECTOR_SLOT)),
            "91bcfd623f52790e18c171dd09323b3e"
        );

        // And the whole thing round-trips through the verifier.
        assert!(verify_payload(&ZERO_SECRET, &payload, VECTOR_SLOT));
    }

    #[test]
    fn deterministic_test_vector_ones_key() {
        let payload = build_payload(&ONES_SECRET, VECTOR_SLOT);

        assert_eq!(hex::encode(payload), VECTOR_PAYLOAD_ONES_KEY);
        assert!(verify_payload(&ONES_SECRET, &payload, VECTOR_SLOT));
    }
}
