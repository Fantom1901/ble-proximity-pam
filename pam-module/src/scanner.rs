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

/// Scans for a nearby, authentic beacon and reports its measured RSSI.
///
/// Builds a fresh single-threaded Tokio runtime for the duration of the call so
/// that no background threads survive inside the host process (`sudo`,
/// `hyprlock`, ...), then runs [`scan_async`] to completion.
///
/// Returns `Ok(Some(rssi))` with the measured signal strength in dBm as soon as
/// a beacon whose advertisement authenticates against the shared secret *and*
/// reaches `config.min_rssi` is seen, or `Ok(None)` when the timeout expires
/// with nothing valid in range. Errors are only reported for conditions that
/// prevent scanning altogether.
pub fn scan_once(config: &Config) -> Result<Option<i16>, ScanError> {
    let runtime = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(ScanError::Runtime)?;

    runtime.block_on(scan_async(config))
}

/// Scans for a nearby, authentic beacon.
///
/// Thin boolean wrapper over [`scan_once`], kept for the PAM entrypoint: any
/// valid beacon maps to `true`, a timeout to `false`. The PAM path only needs
/// the yes/no answer, so the measured RSSI is discarded here.
pub fn check_proximity(config: &Config) -> Result<bool, ScanError> {
    scan_once(config).map(|rssi| rssi.is_some())
}

/// Async implementation behind [`scan_once`].
async fn scan_async(config: &Config) -> Result<Option<i16>, ScanError> {
    let now_slot = crypto::current_time_slot().ok_or(ScanError::ClockUnavailable)?;

    let session = Session::new().await.map_err(ScanError::Session)?;
    let adapter = session
        .adapter(&config.adapter)
        .map_err(|source| ScanError::adapter(&config.adapter, source))?;

    // BlueZ caches device properties (including RSSI and ManufacturerData) from
    // previous runs. Clear the cache first so a stale, still-cached advertisement
    // can never be mistaken for a live one.
    //
    // Only *unconnected, unpaired* devices may be removed. Our beacon advertises
    // in `ADV_NONCONN_IND` and never pairs or connects, so any connected or
    // paired device in BlueZ is guaranteed to be the user's own peripherals
    // (headphones, mice, keyboards, ...). Removing those would forcibly tear down
    // their live connections just because we were clearing our scan cache.
    for address in adapter
        .device_addresses()
        .await
        .map_err(|source| ScanError::adapter(&config.adapter, source))?
    {
        let device = match adapter.device(address) {
            Ok(device) => device,
            // The device vanished between the snapshot and now; nothing to clear.
            Err(_) => continue,
        };

        // Fail safe: if we cannot prove the device is inactive, leave it alone
        // rather than risk disconnecting the user's peripherals.
        if matches!(device.is_connected().await, Ok(true))
            || matches!(device.is_paired().await, Ok(true))
        {
            continue;
        }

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
        Err(_elapsed) => Ok(None),
        Ok(result) => result,
    }
}

/// Drives the adapter event stream until a candidate passes verification,
/// returning its measured RSSI.
async fn scan_events(
    adapter: &Adapter,
    events: impl futures::Stream<Item = AdapterEvent>,
    config: &Config,
    now_slot: u64,
) -> Result<Option<i16>, ScanError> {
    let mut state = ScanState::new();
    let mut adapter_events = Box::pin(events);

    loop {
        tokio::select! {
            Some(event) = adapter_events.next() => {
                match event {
                    AdapterEvent::DeviceAdded(address) => {
                        if let Some(rssi) =
                            observe_device(adapter, address, &mut state, config, now_slot).await?
                        {
                            return Ok(Some(rssi));
                        }
                    }
                    AdapterEvent::DeviceRemoved(address) => state.forget(address),
                    // Adapter-level property changes are irrelevant here.
                    AdapterEvent::PropertyChanged(_) => {}
                }
            }
            Some((address, property)) = state.device_events.next() => {
                if let Some(rssi) = state.apply(address, &property, config, now_slot) {
                    return Ok(Some(rssi));
                }
            }
            // Both streams ended: discovery is over and nothing matched.
            else => return Ok(None),
        }
    }
}

/// Snapshots a device's current properties and, the first time we see it,
/// subscribes to its property updates.
///
/// Returns the measured RSSI if the device already satisfies the proximity
/// check.
async fn observe_device(
    adapter: &Adapter,
    address: Address,
    state: &mut ScanState,
    config: &Config,
    now_slot: u64,
) -> Result<Option<i16>, ScanError> {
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
        && let Some(rssi) = candidate.valid_rssi(config, now_slot)
    {
        return Ok(Some(rssi));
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

    Ok(None)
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

    /// Returns the measured RSSI (dBm) only when the device is close enough
    /// *and* its advertisement authenticates against the shared secret.
    ///
    /// Returning the reading itself (rather than a bare `bool`) lets the CLI
    /// subcommands report the exact signal strength of the accepted beacon.
    fn valid_rssi(&self, config: &Config, now_slot: u64) -> Option<i16> {
        // Cheap checks first: signal strength, then presence of the payload.
        let rssi = self.rssi?;
        if rssi < config.min_rssi {
            return None;
        }

        let payload = self.mfg_payload.as_deref()?;

        crypto::verify_payload(&config.secret, payload, now_slot).then_some(rssi)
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
    ///
    /// Returns the measured RSSI when the device is now valid.
    fn apply(
        &mut self,
        address: Address,
        property: &DeviceProperty,
        config: &Config,
        now_slot: u64,
    ) -> Option<i16> {
        let candidate = self.candidates.get_mut(&address)?;
        candidate.apply(property);
        candidate.valid_rssi(config, now_slot)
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
        assert_eq!(
            candidate.valid_rssi(&config, NOW_SLOT),
            None,
            "RSSI still missing"
        );

        assert!(candidate.apply(&DeviceProperty::Rssi(-50)));
        assert_eq!(candidate.valid_rssi(&config, NOW_SLOT), Some(-50));
    }

    #[test]
    fn accepts_when_rssi_arrives_first() {
        let config = config(-65);
        let mut candidate = Candidate::default();

        assert!(candidate.apply(&DeviceProperty::Rssi(-50)));
        assert_eq!(
            candidate.valid_rssi(&config, NOW_SLOT),
            None,
            "payload still missing"
        );

        assert!(candidate.apply(&mfg(&valid_payload())));
        assert_eq!(candidate.valid_rssi(&config, NOW_SLOT), Some(-50));
    }

    #[test]
    fn rejects_weak_signal_even_with_valid_payload() {
        let config = config(-65);
        let mut candidate = Candidate::default();

        candidate.apply(&mfg(&valid_payload()));
        candidate.apply(&DeviceProperty::Rssi(-66));
        assert_eq!(candidate.valid_rssi(&config, NOW_SLOT), None);

        // The threshold itself is inclusive.
        candidate.apply(&DeviceProperty::Rssi(-65));
        assert_eq!(candidate.valid_rssi(&config, NOW_SLOT), Some(-65));

        // A later, weaker reading invalidates a previously good candidate.
        candidate.apply(&DeviceProperty::Rssi(-90));
        assert_eq!(candidate.valid_rssi(&config, NOW_SLOT), None);
    }

    #[test]
    fn rejects_invalid_payload() {
        let config = config(-65);

        let mut corrupted = valid_payload();
        corrupted[8] ^= 0x01;
        let mut candidate = Candidate::default();
        candidate.apply(&mfg(&corrupted));
        candidate.apply(&DeviceProperty::Rssi(-40));
        assert_eq!(candidate.valid_rssi(&config, NOW_SLOT), None);

        // Correct length, wrong slot.
        let mut candidate = Candidate::default();
        candidate.apply(&mfg(&build_payload(&SECRET, NOW_SLOT - 2)));
        candidate.apply(&DeviceProperty::Rssi(-40));
        assert_eq!(candidate.valid_rssi(&config, NOW_SLOT), None);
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
        assert_eq!(candidate.valid_rssi(&config, NOW_SLOT), None);
    }

    #[test]
    fn drops_payload_when_company_id_disappears() {
        let config = config(-65);
        let mut candidate = Candidate::default();

        candidate.apply(&mfg(&valid_payload()));
        candidate.apply(&DeviceProperty::Rssi(-40));
        assert_eq!(candidate.valid_rssi(&config, NOW_SLOT), Some(-40));

        // The device now advertises a different company id.
        assert!(
            candidate.apply(&DeviceProperty::ManufacturerData(HashMap::from([(
                0x1234u16,
                vec![0u8; crypto::PAYLOAD_LEN],
            )])))
        );
        assert_eq!(candidate.valid_rssi(&config, NOW_SLOT), None);
    }

    #[test]
    fn valid_rssi_returns_the_exact_measurement() {
        let config = config(-65);
        let mut candidate = Candidate::default();
        candidate.apply(&mfg(&valid_payload()));

        // The exact dBm reading must survive validation, not just a yes/no.
        candidate.apply(&DeviceProperty::Rssi(-42));
        assert_eq!(candidate.valid_rssi(&config, NOW_SLOT), Some(-42));

        // It must track the most recent reading, not the first one.
        candidate.apply(&DeviceProperty::Rssi(-60));
        assert_eq!(candidate.valid_rssi(&config, NOW_SLOT), Some(-60));

        // A valid boundary reading is reported verbatim.
        candidate.apply(&DeviceProperty::Rssi(-65));
        assert_eq!(candidate.valid_rssi(&config, NOW_SLOT), Some(-65));
    }

    #[test]
    fn scan_state_apply_reports_the_measured_rssi() {
        let config = config(-65);
        let address = Address::new([0xAA, 0xBB, 0xCC, 0xDD, 0xEE, 0xFF]);
        let mut state = ScanState::new();

        // Payload first, then RSSI through the per-device update path.
        state.candidates.entry(address).or_default().mfg_payload = Some(valid_payload());

        assert_eq!(
            state.apply(address, &DeviceProperty::Rssi(-40), &config, NOW_SLOT),
            Some(-40)
        );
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
