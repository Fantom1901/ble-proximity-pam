//! `libpam_ble_prox` — Linux-PAM `auth` module for passwordless authentication
//! via BLE beacon proximity.
//!
//! The module is built as a `cdylib` loaded by the PAM stack. It passively scans
//! for a rotating cryptographic advertisement broadcast by the companion Android
//! app and, on a successful HMAC verification, returns `PAM_SUCCESS`; otherwise
//! it returns `PAM_IGNORE` so the user falls back to the standard password.
//!
//! See the repository `AGENTS.md` files for the strict BLE wire-protocol
//! contract and the security/verification rules.
//!
//! # Logging contract
//!
//! Nothing here may ever write to `stdout` or `stderr`: both are owned by the
//! PAM conversation, and writing to them corrupts prompts. All diagnostics go
//! through [`libc::syslog`] with the `LOG_AUTHPRIV` facility, including panic
//! messages (see [`PanicHookGuard`]).
//!
//! # Installation
//!
//! The module only implements `pam_sm_authenticate` and `pam_sm_setcred`, so it
//! belongs in the `auth` stack only:
//!
//! ```text
//! auth sufficient pam_ble_prox.so
//! auth sufficient pam_unix.so nullok try_first_pass
//! ```

pub mod cli;
pub mod config;
pub mod crypto;
pub mod paths;
pub mod qr_png;
pub mod scanner;

use std::ffi::{CStr, CString};
use std::panic::{AssertUnwindSafe, PanicHookInfo, catch_unwind};
use std::sync::Once;

use pamsm::{Pam, PamError, PamFlags, PamServiceModule};

use crate::config::{Config, DEFAULT_CONFIG_PATH};
use crate::scanner::ScanError;

/// `syslog` identifier, matching the installed module name.
const SYSLOG_IDENT: &CStr = c"pam_ble_prox";

/// Static, single-conversion format string for [`libc::syslog`].
///
/// Log messages are always passed as the `%s` *argument* rather than being used
/// as the format string, so a `%` inside a device name or error message can
/// never be interpreted as a conversion specifier.
const SYSLOG_FORMAT: &CStr = c"%s";

/// The PAM service module.
pub struct PamBleProx;

impl PamServiceModule for PamBleProx {
    /// `pam_sm_authenticate`: grants access when a nearby, authentic beacon is
    /// detected. Falls back to the password prompt on any doubt.
    fn authenticate(_pamh: Pam, _flags: PamFlags, _args: Vec<String>) -> PamError {
        // A panic escaping into C would take down `sudo` or `hyprlock`, so the
        // whole body runs inside `catch_unwind`. The guard additionally keeps
        // the default hook from printing the panic to stderr.
        let _hook = PanicHookGuard::install();

        match catch_unwind(AssertUnwindSafe(authenticate_inner)) {
            Ok(result) => result,
            Err(_) => {
                log_error("pam_sm_authenticate panicked; falling back to password");
                PamError::IGNORE
            }
        }
    }

    /// `pam_sm_setcred`: this module never manipulates credentials, so the
    /// request is always ignored.
    fn setcred(_pamh: Pam, _flags: PamFlags, _args: Vec<String>) -> PamError {
        PamError::IGNORE
    }
}

pamsm::pam_module!(PamBleProx);

/// The actual authentication logic.
///
/// Split out of the trait method so it can be wrapped in a single
/// `catch_unwind`.
fn authenticate_inner() -> PamError {
    let config = match Config::load() {
        Ok(config) => config,
        Err(err) => {
            log_warning(&format!(
                "cannot load {DEFAULT_CONFIG_PATH} ({err}); falling back to password"
            ));
            return PamError::IGNORE;
        }
    };

    let outcome = scanner::check_proximity(&config);

    match &outcome {
        Ok(true) => log_info("proximity beacon verified; granting access"),
        // No beacon in range is the normal case, not something to log.
        Ok(false) => {}
        Err(err) => log_warning(&format!(
            "proximity scan on adapter `{}` failed ({err}); falling back to password",
            config.adapter
        )),
    }

    pam_result(&outcome)
}

/// Maps a scan outcome onto a PAM result.
///
/// This is the security-critical mapping (see the fail-safe rule in
/// `AGENTS.md`): anything other than a *verified* beacon yields `PAM_IGNORE` so
/// the user falls back to the password prompt. It never yields `PAM_AUTH_ERR`,
/// which would abort the whole authentication stack.
fn pam_result(outcome: &Result<bool, ScanError>) -> PamError {
    match outcome {
        Ok(true) => PamError::SUCCESS,
        Ok(false) | Err(_) => PamError::IGNORE,
    }
}

/// The process-global panic hook as stored by [`std::panic`].
type PanicHook = Box<dyn Fn(&PanicHookInfo<'_>) + Sync + Send + 'static>;

/// Installs a syslog-only panic hook for the lifetime of the guard.
///
/// `catch_unwind` alone is not enough: Rust's default panic hook still prints
/// `thread '...' panicked at ...` to stderr, which would corrupt the PAM
/// conversation. The previous hook is restored on drop.
///
/// Note that the panic hook is process-global, so during the (very short)
/// authentication window a panic from another thread is routed to syslog too.
/// That is a strictly better outcome than interleaving it with a password
/// prompt.
struct PanicHookGuard {
    previous: Option<PanicHook>,
}

impl PanicHookGuard {
    fn install() -> Self {
        let previous = std::panic::take_hook();
        std::panic::set_hook(Box::new(|info| {
            log_error(&format!("panic caught in pam_ble_prox: {info}"));
        }));
        Self {
            previous: Some(previous),
        }
    }
}

impl Drop for PanicHookGuard {
    fn drop(&mut self) {
        if let Some(previous) = self.previous.take() {
            std::panic::set_hook(previous);
        }
    }
}

/// Opens the connection to `syslog` exactly once, tagging every line with our
/// PID and falling back to the console if the daemon is unreachable.
fn ensure_openlog() {
    static INIT: Once = Once::new();

    INIT.call_once(|| {
        // SAFETY: `openlog` takes a `'static` NUL-terminated identifier and two
        // integer flags; no memory is transferred to or from the callee.
        unsafe {
            libc::openlog(
                SYSLOG_IDENT.as_ptr(),
                libc::LOG_PID | libc::LOG_CONS,
                libc::LOG_AUTHPRIV,
            );
        }
    });
}

/// Writes a single message to `syslog` at the given priority.
///
/// The message is always passed as data (`%s`), never as the format string.
fn log(priority: libc::c_int, message: &str) {
    ensure_openlog();

    // Interior NUL bytes would make `CString::new` fail and lose the message,
    // so escape them first.
    let sanitised = message.replace('\0', "\\0");
    let Ok(message) = CString::new(sanitised) else {
        return;
    };

    // SAFETY: `SYSLOG_FORMAT` is a static, NUL-terminated literal containing
    // exactly one `%s` conversion, and `message` is a valid NUL-terminated C
    // string that outlives the call.
    unsafe {
        libc::syslog(priority, SYSLOG_FORMAT.as_ptr(), message.as_ptr());
    }
}

/// Logs at `LOG_AUTHPRIV | LOG_ERR`.
fn log_error(message: &str) {
    log(libc::LOG_AUTHPRIV | libc::LOG_ERR, message);
}

/// Logs at `LOG_AUTHPRIV | LOG_WARNING`.
fn log_warning(message: &str) {
    log(libc::LOG_AUTHPRIV | libc::LOG_WARNING, message);
}

/// Logs at `LOG_AUTHPRIV | LOG_INFO`.
fn log_info(message: &str) {
    log(libc::LOG_AUTHPRIV | libc::LOG_INFO, message);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    /// Builds a `Pam` handle that is never dereferenced, so the handle-free
    /// entrypoints can be exercised from a unit test.
    ///
    /// # Safety
    ///
    /// `Pam` is `#[repr(transparent)]` over `PamHandle`, i.e. a raw pointer, so
    /// this is a bit-preserving conversion. The functions under test never read
    /// the handle.
    fn dummy_pam() -> Pam {
        let handle: *const std::ffi::c_void = std::ptr::null();
        unsafe { std::mem::transmute(handle) }
    }

    #[test]
    fn setcred_is_a_no_op() {
        assert_eq!(
            PamBleProx::setcred(dummy_pam(), PamFlags::empty(), Vec::new()),
            PamError::IGNORE
        );
    }

    #[test]
    fn verified_beacon_grants_access() {
        assert_eq!(pam_result(&Ok(true)), PamError::SUCCESS);
    }

    #[test]
    fn everything_else_falls_back_to_the_password() {
        // No beacon in range.
        assert_eq!(pam_result(&Ok(false)), PamError::IGNORE);

        // A failed scan must never abort the PAM stack.
        assert_eq!(
            pam_result(&Err(ScanError::ClockUnavailable)),
            PamError::IGNORE
        );

        // Regression guard for the fail-safe rule: never deny outright.
        assert_ne!(pam_result(&Ok(false)), PamError::AUTH_ERR);
        assert_ne!(
            pam_result(&Err(ScanError::ClockUnavailable)),
            PamError::AUTH_ERR
        );
    }

    #[test]
    fn syslog_uses_a_static_single_conversion_format() {
        assert_eq!(SYSLOG_FORMAT.to_bytes(), b"%s");
        assert_eq!(SYSLOG_IDENT.to_bytes(), b"pam_ble_prox");
    }

    /// Exercises the real `syslog` path. Percent signs must be inert and
    /// interior NUL bytes must be escaped rather than losing the message.
    /// (This writes a few lines to the `authpriv` log.)
    #[test]
    fn log_survives_hostile_messages() {
        log_warning("100%s done %n%n%% %");
        log_warning("embedded\0nul");
        log_info("");
        log_error("boom");
    }

    #[test]
    fn panic_hook_guard_replaces_and_restores_the_hook() {
        static PREVIOUS_HOOK_CALLS: AtomicUsize = AtomicUsize::new(0);

        std::panic::set_hook(Box::new(|_| {
            PREVIOUS_HOOK_CALLS.fetch_add(1, Ordering::SeqCst);
        }));

        {
            let _guard = PanicHookGuard::install();
            // Panicking here must hit the syslog hook, not the counting one.
            let _ = catch_unwind(|| panic!("expected test panic"));
        }

        assert_eq!(
            PREVIOUS_HOOK_CALLS.load(Ordering::SeqCst),
            0,
            "the guard must replace the previous hook"
        );

        // The previous hook must be back in place after the guard is dropped.
        let _ = catch_unwind(|| panic!("expected test panic"));
        assert_eq!(
            PREVIOUS_HOOK_CALLS.load(Ordering::SeqCst),
            1,
            "the guard must restore the previous hook"
        );

        // Leave a quiet hook behind for the remaining tests.
        std::panic::set_hook(Box::new(|_| {}));
    }
}
