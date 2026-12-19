//! Passive BLE proximity scanning over BlueZ.
//!
//! The module never pairs, bonds or connects: it runs a passive LE discovery
//! session, watches for manufacturer-specific advertisements, and stops as soon
//! as one of them proves possession of the shared secret *and* is close enough.
//!
//! Everything here is best-effort and fail-safe. Any failure is reported as a
//! typed [`ScanError`] (or `Ok(false)` for "no beacon found in time") so the PAM
//! entrypoint can fall back to the standard password prompt.

use std::collections::{HashMap, HashSet};
use std::fmt;
use std::time::Duration;

use bluer::{
    Adapter, AdapterEvent, Address, DeviceEvent, DeviceProperty, DiscoveryFilter,
    DiscoveryTransport, Session,
};
use futures::stream::{LocalBoxStream, SelectAll, StreamExt};
use tokio::time::timeout;

use crate::config::Config;
use crate::crypto;

/// Per-device stream of the property updates we care about, tagged with the
/// address of the device they came from.
type DeviceEventStream = LocalBoxStream<'static, (Address, DeviceProperty)>;

/// Scans for a nearby, authentic beacon.
///
/// Builds a fresh single-threaded Tokio runtime for the duration of the call so
/// that no background threads survive inside the host process (`sudo`,
/// `hyprlock`, ...), then runs [`scan_async`] to completion.
///
/// Returns `Ok(true)` when a valid beacon was seen within `config.timeout_ms`,
/// and `Ok(false)` when none was. Errors are only reported for conditions that
/// prevent scanning altogether.
pub fn check_proximity(config: &Config) -> Result<bool, ScanError> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(ScanError::Runtime)?;

    runtime.block_on(scan_async(config))
}

/// Async implementation behind [`check_proximity`].
async fn scan_async(config: &Config) -> Result<bool, ScanError> {
    let now_slot = crypto::current_time_slot().ok_or(ScanError::ClockUnavailable)?;

    let session = Session::new().await.map_err(ScanError::Session)?;
    let adapter = session
        .adapter(&config.adapter)
        .map_err(|source| ScanError::adapter(&config.adapter, source))?;

    // BlueZ caches device properties (including RSSI and ManufacturerData) from
    // previous runs. Clear the cache first so a stale, still-cached advertisement
    // can never be mistaken for a live one.
    for address in adapter
        .device_addresses()
        .await
        .map_err(|source| ScanError::adapter(&config.adapter, source))?
    {
        // A busy or connected device cannot be removed; that is fine, it simply
        // stays cached and will not match on a fresh RSSI.
        let _ = adapter.remove_device(address).await;
    }

    adapter
        .set_discovery_filter(DiscoveryFilter {
            transport: DiscoveryTransport::Le,
            duplicate_data: false,
            ..Default::default()
        })
        .await
        .map_err(|source| ScanError::adapter(&config.adapter, source))?;

    // Dropping this stream tears down the discovery session in BlueZ.
    let events = adapter
        .discover_devices_with_changes()
        .await
        .map_err(|source| ScanError::adapter(&config.adapter, source))?;

    let scanned = timeout(
        Duration::from_millis(config.timeout_ms),
        scan_events(&adapter, events, config, now_slot),
    )
    .await;

    match scanned {
        // Timed out without a match — normal, fall back to the password.
        Err(_elapsed) => Ok(false),
        Ok(result) => result,
    }
}

/// Drives the adapter event stream until a candidate passes verification.
async fn scan_events(
    adapter: &Adapter,
    events: impl futures::Stream<Item = AdapterEvent>,
    config: &Config,
    now_slot: u64,
) -> Result<bool, ScanError> {
    let mut state = ScanState::new();
    let mut adapter_events = Box::pin(events);

    loop {
        tokio::select! {
            Some(event) = adapter_events.next() => {
                match event {
                    AdapterEvent::DeviceAdded(address) => {
                        if observe_device(adapter, address, &mut state, config, now_slot).await? {
                            return Ok(true);
                        }
                    }
                    AdapterEvent::DeviceRemoved(address) => state.forget(address),
                    // Adapter-level property changes are irrelevant here.
                    AdapterEvent::PropertyChanged(_) => {}
                }
            }
            Some((address, property)) = state.device_events.next() => {
                if state.apply(address, &property, config, now_slot) {
                    return Ok(true);
                }
            }
            // Both streams ended: discovery is over and nothing matched.
            else => return Ok(false),
        }
    }
}

/// Snapshots a device's current properties and, the first time we see it,
/// subscribes to its property updates.
///
/// Returns `true` if the device already satisfies the proximity check.
async fn observe_device(
    adapter: &Adapter,
    address: Address,
    state: &mut ScanState,
    config: &Config,
    now_slot: u64,
) -> Result<bool, ScanError> {
    let device = adapter
        .device(address)
        .map_err(|source| ScanError::adapter(&config.adapter, source))?;

    // A device may be announced before its properties are populated, and
    // `discover_devices_with_changes` re-announces it on every change, so
    // re-reading the snapshot here is both safe and useful.
    if let Ok(Some(data)) = device.manufacturer_data().await {
        state.candidates.entry(address).or_default().mfg_payload = extract_payload(&data);
    }
    if let Ok(Some(rssi)) = device.rssi().await {
        state.candidates.entry(address).or_default().rssi = Some(rssi);
    }

    if let Some(candidate) = state.candidates.get(&address)
        && candidate.is_valid(config, now_slot)
    {
        return Ok(true);
    }

    // Subscribe once per device. Updates are merged into the same `select!`
    // loop rather than awaited inline, so a chatty device can never stall the
    // adapter event stream.
    if state.subscribed.insert(address) {
        if let Ok(device_events) = device.events().await {
            state.device_events.push(
                device_events
                    .filter_map(move |event| async move {
                        match event {
                            DeviceEvent::PropertyChanged(
                                property @ (DeviceProperty::ManufacturerData(_)
                                | DeviceProperty::Rssi(_)),
                            ) => Some((address, property)),
                            _ => None,
                        }
                    })
                    .boxed_local(),
            );
        } else {
            // The device vanished between announcement and subscription; keep
            // the snapshot we already have and move on.
            state.subscribed.remove(&address);
        }
    }

    Ok(false)
}

/// Extracts the manufacturer-specific payload advertised under
/// [`crypto::COMPANY_ID`], ignoring any other company identifiers.
fn extract_payload(data: &HashMap<u16, Vec<u8>>) -> Option<Vec<u8>> {
    data.get(&crypto::COMPANY_ID).cloned()
}

/// Aggregated advertisement state for a single discovered device.
///
/// BlueZ reports `ManufacturerData` and `RSSI` as independent property-changed
/// events, in no guaranteed order, so both halves of the proximity check must be
/// latched separately and re-evaluated whenever either one arrives.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
struct Candidate {
    /// Raw manufacturer-specific payload for [`crypto::COMPANY_ID`], if seen.
    mfg_payload: Option<Vec<u8>>,
    /// Most recent RSSI reading in dBm, if seen.
    rssi: Option<i16>,
}

impl Candidate {
    /// Merges a property update into the candidate.
    ///
    /// Returns `true` if the update actually changed the tracked state.
    fn apply(&mut self, property: &DeviceProperty) -> bool {
        match property {
            DeviceProperty::ManufacturerData(data) => {
                let payload = extract_payload(data);
                if payload == self.mfg_payload {
                    return false;
                }
                self.mfg_payload = payload;
                true
            }
            DeviceProperty::Rssi(rssi) => {
                if self.rssi == Some(*rssi) {
                    return false;
                }
                self.rssi = Some(*rssi);
                true
            }
            _ => false,
        }
    }

    /// Returns `true` only when the device is close enough *and* its
    /// advertisement authenticates against the shared secret.
    fn is_valid(&self, config: &Config, now_slot: u64) -> bool {
        // Cheap checks first: signal strength, then presence of the payload.
        let Some(rssi) = self.rssi else {
            return false;
        };
        if rssi < config.min_rssi {
            return false;
        }

        let Some(payload) = self.mfg_payload.as_deref() else {
            return false;
        };

        crypto::verify_payload(&config.secret, payload, now_slot)
    }
}

/// Mutable bookkeeping for one scan.
struct ScanState {
    /// Latest known state per device address.
    candidates: HashMap<Address, Candidate>,
    /// Addresses whose per-device event stream has already been subscribed to.
    subscribed: HashSet<Address>,
    /// Merged per-device property updates.
    device_events: SelectAll<DeviceEventStream>,
}

impl ScanState {
    fn new() -> Self {
        Self {
            candidates: HashMap::new(),
            subscribed: HashSet::new(),
            device_events: SelectAll::new(),
        }
    }

    /// Applies a per-device update and re-runs the proximity check.
    fn apply(
        &mut self,
        address: Address,
        property: &DeviceProperty,
        config: &Config,
        now_slot: u64,
    ) -> bool {
        let Some(candidate) = self.candidates.get_mut(&address) else {
            return false;
        };
        candidate.apply(property);
        candidate.is_valid(config, now_slot)
    }

    /// Drops all state for a device that is no longer present.
    fn forget(&mut self, address: Address) {
        self.candidates.remove(&address);
        self.subscribed.remove(&address);
    }
}

/// Everything that can prevent a proximity scan from running.
#[derive(Debug)]
pub enum ScanError {
    /// The single-threaded Tokio runtime could not be created.
    Runtime(std::io::Error),
    /// The D-Bus system bus / BlueZ session could not be reached.
    Session(bluer::Error),
    /// The configured adapter is missing or rejected an operation.
    Adapter {
        /// Adapter name that failed, e.g. `"hci0"`.
        adapter: String,
        /// Underlying BlueZ error.
        source: bluer::Error,
    },
    /// The system clock is set before the Unix epoch.
    ClockUnavailable,
}

impl ScanError {
    fn adapter(name: &str, source: bluer::Error) -> Self {
        Self::Adapter {
            adapter: name.to_owned(),
            source,
        }
    }
}

impl fmt::Display for ScanError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::Runtime(source) => {
                write!(f, "failed to create the Tokio runtime: {source}")
            }
            Self::Session(source) => {
                write!(f, "failed to connect to BlueZ over D-Bus: {source}")
            }
            Self::Adapter { adapter, source } => {
                write!(f, "adapter `{adapter}` is unavailable: {source}")
            }
            Self::ClockUnavailable => {
                write!(f, "system clock is set before the Unix epoch")
            }
        }
    }
}

impl std::error::Error for ScanError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Runtime(source) => Some(source),
            Self::Session(source) | Self::Adapter { source, .. } => Some(source),
            Self::ClockUnavailable => None,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::crypto::build_payload;

    const SECRET: [u8; 32] = [0x42; 32];
    const NOW_SLOT: u64 = 340_000_000;

    fn config(min_rssi: i16) -> Config {
        Config {
            secret: SECRET,
            min_rssi,
            timeout_ms: 600,
            adapter: "hci0".to_owned(),
        }
    }

    fn mfg(payload: &[u8]) -> DeviceProperty {
        DeviceProperty::ManufacturerData(HashMap::from([(crypto::COMPANY_ID, payload.to_vec())]))
    }

    fn valid_payload() -> Vec<u8> {
        build_payload(&SECRET, NOW_SLOT).to_vec()
    }

    #[test]
    fn accepts_when_manufacturer_data_arrives_first() {
        let config = config(-65);
        let mut candidate = Candidate::default();

        assert!(candidate.apply(&mfg(&valid_payload())));
        assert!(!candidate.is_valid(&config, NOW_SLOT), "RSSI still missing");

        assert!(candidate.apply(&DeviceProperty::Rssi(-50)));
        assert!(candidate.is_valid(&config, NOW_SLOT));
    }

    #[test]
    fn accepts_when_rssi_arrives_first() {
        let config = config(-65);
        let mut candidate = Candidate::default();

        assert!(candidate.apply(&DeviceProperty::Rssi(-50)));
        assert!(
            !candidate.is_valid(&config, NOW_SLOT),
            "payload still missing"
        );

        assert!(candidate.apply(&mfg(&valid_payload())));
        assert!(candidate.is_valid(&config, NOW_SLOT));
    }

    #[test]
    fn rejects_weak_signal_even_with_valid_payload() {
        let config = config(-65);
        let mut candidate = Candidate::default();

        candidate.apply(&mfg(&valid_payload()));
        candidate.apply(&DeviceProperty::Rssi(-66));
        assert!(!candidate.is_valid(&config, NOW_SLOT));

        // The threshold itself is inclusive.
        candidate.apply(&DeviceProperty::Rssi(-65));
        assert!(candidate.is_valid(&config, NOW_SLOT));

        // A later, weaker reading invalidates a previously good candidate.
        candidate.apply(&DeviceProperty::Rssi(-90));
        assert!(!candidate.is_valid(&config, NOW_SLOT));
    }

    #[test]
    fn rejects_invalid_payload() {
        let config = config(-65);

        let mut corrupted = valid_payload();
        corrupted[8] ^= 0x01;
        let mut candidate = Candidate::default();
        candidate.apply(&mfg(&corrupted));
        candidate.apply(&DeviceProperty::Rssi(-40));
        assert!(!candidate.is_valid(&config, NOW_SLOT));

        // Correct length, wrong slot.
        let mut candidate = Candidate::default();
        candidate.apply(&mfg(&build_payload(&SECRET, NOW_SLOT - 2)));
        candidate.apply(&DeviceProperty::Rssi(-40));
        assert!(!candidate.is_valid(&config, NOW_SLOT));
    }

    #[test]
    fn rejects_other_company_ids() {
        let config = config(-65);
        let mut candidate = Candidate::default();

        // Same bytes, but advertised under a different company identifier.
        candidate.apply(&DeviceProperty::ManufacturerData(HashMap::from([(
            0x1234u16,
            valid_payload(),
        )])));
        candidate.apply(&DeviceProperty::Rssi(-40));

        assert_eq!(candidate.mfg_payload, None);
        assert!(!candidate.is_valid(&config, NOW_SLOT));
    }

    #[test]
    fn drops_payload_when_company_id_disappears() {
        let config = config(-65);
        let mut candidate = Candidate::default();

        candidate.apply(&mfg(&valid_payload()));
        candidate.apply(&DeviceProperty::Rssi(-40));
        assert!(candidate.is_valid(&config, NOW_SLOT));

        // The device now advertises a different company id.
        assert!(
            candidate.apply(&DeviceProperty::ManufacturerData(HashMap::from([(
                0x1234u16,
                vec![0u8; crypto::PAYLOAD_LEN],
            )])))
        );
        assert!(!candidate.is_valid(&config, NOW_SLOT));
    }

    #[test]
    fn apply_reports_only_real_changes() {
        let mut candidate = Candidate::default();

        assert!(candidate.apply(&DeviceProperty::Rssi(-50)));
        assert!(
            !candidate.apply(&DeviceProperty::Rssi(-50)),
            "unchanged RSSI"
        );

        assert!(candidate.apply(&mfg(&valid_payload())));
        assert!(
            !candidate.apply(&mfg(&valid_payload())),
            "unchanged payload"
        );

        // Unrelated properties are ignored entirely.
        assert!(!candidate.apply(&DeviceProperty::TxPower(4)));
        assert!(!candidate.apply(&DeviceProperty::Alias("beacon".to_owned())));
    }

    #[test]
    fn forget_clears_device_state() {
        let address = Address::new([0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF]);
        let mut state = ScanState::new();

        state.candidates.insert(
            address,
            Candidate {
                mfg_payload: Some(valid_payload()),
                rssi: Some(-40),
            },
        );
        state.subscribed.insert(address);

        state.forget(address);

        assert!(state.candidates.is_empty());
        assert!(state.subscribed.is_empty());
    }
}
