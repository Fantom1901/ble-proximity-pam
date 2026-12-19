//! PNG export for the pairing QR code (`bleprox qr --png`, `bleprox pair --png`).
//!
//! Only the management binary uses this module; the PAM authentication path
//! never renders anything. The QR payload stays the raw 64-character lowercase
//! hex `secret_hex` (see the repository `AGENTS.md`): [`write_qr_png`] encodes
//! exactly those bytes, with no URI scheme, JSON wrapper or trailing newline.
//!
//! The encoder is deliberately minimal. `qrcode` is used only to build the
//! module matrix (its `image`/`svg` features are disabled), the matrix is
//! expanded into an 8-bit grayscale buffer here, and `png` compresses that
//! buffer directly — so no image-processing crate is pulled in.

use std::ffi::{CString, OsString};
use std::fs::{OpenOptions, Permissions};
use std::io;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

use qrcode::QrCode;
use qrcode::types::Color;

/// Pixels per QR module.
pub const MODULE_SCALE: u32 = 12;

/// Width of the white quiet zone around the code, in modules.
pub const QUIET_ZONE_MODULES: u32 = 4;

/// Grayscale value of a light (background) pixel.
pub const LIGHT: u8 = 0xFF;

/// Grayscale value of a dark (module) pixel.
pub const DARK: u8 = 0x00;

/// Permissions of the exported PNG: owner read/write only.
pub const PNG_MODE: u32 = 0o600;

/// Everything that can go wrong while exporting the QR code as a PNG.
#[derive(Debug)]
pub enum QrPngError {
    /// The secret could not be turned into a QR matrix.
    Qr(qrcode::types::QrError),
    /// The destination has no file name, so no temporary file can be derived.
    InvalidPath(PathBuf),
    /// The file, its permissions or the rename operation failed.
    Io(io::Error),
    /// The PNG stream could not be encoded.
    Png(png::EncodingError),
}

impl std::fmt::Display for QrPngError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Self::Qr(source) => write!(f, "failed to build the QR matrix: {source}"),
            Self::InvalidPath(path) => write!(f, "`{}` is not a file path", path.display()),
            Self::Io(source) => write!(f, "{source}"),
            Self::Png(source) => write!(f, "failed to encode the PNG: {source}"),
        }
    }
}

impl std::error::Error for QrPngError {
    fn source(&self) -> Option<&(dyn std::error::Error + 'static)> {
        match self {
            Self::Qr(source) => Some(source),
            Self::InvalidPath(_) => None,
            Self::Io(source) => Some(source),
            Self::Png(source) => Some(source),
        }
    }
}

/// Renders `secret` as a black-and-white PNG and writes it atomically to `path`.
///
/// The image is `MODULE_SCALE` pixels per module plus a `QUIET_ZONE_MODULES`
/// white border on every side. The file is created with mode `0600`; when the
/// process runs as `root` through `sudo` (`SUDO_UID`/`SUDO_GID` set), ownership
/// is handed back to the invoking user so they can open the image in a viewer.
///
/// Writing goes through a temporary file in the destination directory that is
/// renamed into place, so a reader never observes a half-written PNG and an
/// interrupted write leaves no target file behind. A failed ownership hand-back
/// is reported on stderr but does not fail the export: the image itself is
/// already complete at that point.
pub fn write_qr_png(secret: &str, path: &Path) -> Result<(), QrPngError> {
    let code = QrCode::new(secret.as_bytes()).map_err(QrPngError::Qr)?;
    let (width, height, pixels) = render_grayscale(&code);

    let tmp_path = temp_path(path)?;
    let mut cleanup = TempFileGuard::new(&tmp_path);

    let file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(PNG_MODE)
        .open(&tmp_path)
        .map_err(QrPngError::Io)?;

    {
        let mut encoder = png::Encoder::new(file, width, height);
        encoder.set_color(png::ColorType::Grayscale);
        encoder.set_depth(png::BitDepth::Eight);
        let mut writer = encoder.write_header().map_err(QrPngError::Png)?;
        writer.write_image_data(&pixels).map_err(QrPngError::Png)?;
        writer.finish().map_err(QrPngError::Png)?;
    }

    // `create_new` already applies `0600`, but an unusual umask must not be able
    // to widen it, so pin the mode explicitly before the file becomes visible.
    std::fs::set_permissions(&tmp_path, Permissions::from_mode(PNG_MODE))
        .map_err(QrPngError::Io)?;

    if let Err(err) = restore_sudo_owner(&tmp_path) {
        eprintln!(
            "warning: cannot hand `{}` back to the invoking user ({err}); \
             remove it after scanning",
            path.display()
        );
    }

    std::fs::rename(&tmp_path, path).map_err(QrPngError::Io)?;
    cleanup.disarm();
    Ok(())
}

/// Expands the QR matrix into an 8-bit grayscale pixel buffer.
///
/// Returns `(width, height, pixels)` where `pixels` is row-major, `LIGHT` for
/// the quiet zone and module gaps, `DARK` for modules.
fn render_grayscale(code: &QrCode) -> (u32, u32, Vec<u8>) {
    let modules = code.width();
    let quiet = QUIET_ZONE_MODULES as usize;
    let scale = MODULE_SCALE as usize;

    let side = (modules + 2 * quiet) * scale;
    let mut pixels = vec![LIGHT; side * side];
    let colors = code.to_colors();

    for y in 0..modules {
        for x in 0..modules {
            if colors[y * modules + x] != Color::Dark {
                continue;
            }

            let top = (y + quiet) * scale;
            let left = (x + quiet) * scale;
            for row in top..top + scale {
                let start = row * side + left;
                pixels[start..start + scale].fill(DARK);
            }
        }
    }

    let side = u32::try_from(side).expect("the QR image always fits in u32 pixels");
    (side, side, pixels)
}

/// Derives a hidden temporary file name next to `path`.
///
/// The temporary file must live in the destination directory so the final
/// `rename` stays within one filesystem and is therefore atomic.
fn temp_path(path: &Path) -> Result<PathBuf, QrPngError> {
    let file_name = path
        .file_name()
        .ok_or_else(|| QrPngError::InvalidPath(path.to_path_buf()))?;

    let mut name = OsString::from(".");
    name.push(file_name);
    name.push(format!(".{}.tmp", std::process::id()));

    Ok(path.with_file_name(name))
}

/// Hands `path` back to the `sudo` user, when that is what the caller expects.
///
/// Returns `Ok(true)` when ownership was changed, `Ok(false)` when no hand-back
/// applies (not root, or no `SUDO_UID`/`SUDO_GID`), and an error when `chown`
/// itself failed.
fn restore_sudo_owner(path: &Path) -> io::Result<bool> {
    // Without elevation the current user already owns the file. A plain root
    // shell is also left alone: `SUDO_UID` is what marks a `sudo` invocation.
    // SAFETY: `geteuid` takes no arguments and cannot fail.
    if unsafe { libc::geteuid() } != 0 {
        return Ok(false);
    }

    let (Some(uid), Some(gid)) = (env_id("SUDO_UID"), env_id("SUDO_GID")) else {
        return Ok(false);
    };

    let c_path = CString::new(path.as_os_str().as_bytes())
        .map_err(|_| io::Error::new(io::ErrorKind::InvalidInput, "path contains a NUL byte"))?;

    // SAFETY: `c_path` is a valid NUL-terminated string that outlives the call;
    // `chown` only inspects the path and the two ids.
    if unsafe { libc::chown(c_path.as_ptr(), uid, gid) } != 0 {
        return Err(io::Error::last_os_error());
    }

    Ok(true)
}

/// Reads a numeric id from the environment (`SUDO_UID` / `SUDO_GID`).
fn env_id(name: &str) -> Option<u32> {
    std::env::var(name).ok()?.trim().parse().ok()
}

/// Removes the temporary file unless it was renamed into place.
struct TempFileGuard<'a> {
    path: &'a Path,
    armed: bool,
}

impl<'a> TempFileGuard<'a> {
    fn new(path: &'a Path) -> Self {
        Self { path, armed: true }
    }

    /// Keeps the file: it has been renamed to its final name.
    fn disarm(&mut self) {
        self.armed = false;
    }
}

impl Drop for TempFileGuard<'_> {
    fn drop(&mut self) {
        if self.armed {
            let _ = std::fs::remove_file(self.path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// The deterministic secret used by the PNG tests (64 lowercase hex chars).
    const SECRET: &str = "21232f297a57a5a743894a0e4a801fc3439f3b6b5c1d2e0f7a8b9c0d1e2f3a4b";

    /// Per-test scratch directory (`target`-independent, cleaned up on the way
    /// out), so parallel tests never share a file.
    struct ScratchDir(PathBuf);

    impl ScratchDir {
        fn new(tag: &str) -> Self {
            let path =
                std::env::temp_dir().join(format!("bleprox-qr-png-{}-{tag}", std::process::id()));
            std::fs::create_dir_all(&path).expect("scratch directory");
            Self(path)
        }

        fn join(&self, name: &str) -> PathBuf {
            self.0.join(name)
        }
    }

    impl Drop for ScratchDir {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn writes_a_valid_grayscale_png_with_owner_only_permissions() {
        let dir = ScratchDir::new("valid");
        let path = dir.join("qr.png");

        write_qr_png(SECRET, &path).expect("PNG export should succeed");

        let bytes = std::fs::read(&path).expect("read back the PNG");
        assert_eq!(&bytes[..8], b"\x89PNG\r\n\x1a\n", "PNG signature");

        // IHDR: 8-byte signature, 4-byte length, 4-byte type, then width/height.
        let width = u32::from_be_bytes(bytes[16..20].try_into().unwrap());
        let height = u32::from_be_bytes(bytes[20..24].try_into().unwrap());
        assert!(width > 0 && height > 0, "image must not be empty");
        assert_eq!(width, height, "QR codes are square");

        // 12 px per module plus a 4-module quiet zone on both sides.
        let modules = QrCode::new(SECRET.as_bytes()).unwrap().width() as u32;
        assert_eq!(width, (modules + 2 * QUIET_ZONE_MODULES) * MODULE_SCALE);

        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, PNG_MODE, "PNG must be owner-only");

        // Decode it back: 8-bit grayscale, the code is black on white, and the
        // quiet zone really is white.
        let decoder = png::Decoder::new(std::fs::File::open(&path).unwrap());
        let mut reader = decoder.read_info().unwrap();
        assert_eq!(reader.info().color_type, png::ColorType::Grayscale);
        assert_eq!(reader.info().bit_depth, png::BitDepth::Eight);

        let mut pixels = vec![0; reader.output_buffer_size()];
        let frame = reader.next_frame(&mut pixels).unwrap();
        pixels.truncate(frame.buffer_size());

        assert_eq!(pixels.len(), (width * height) as usize);
        assert!(pixels.iter().all(|&p| p == LIGHT || p == DARK));
        assert!(pixels.contains(&DARK), "the code must contain modules");

        let quiet = (QUIET_ZONE_MODULES * MODULE_SCALE) as usize;
        let side = width as usize;
        assert!(
            pixels[..quiet * side].iter().all(|&p| p == LIGHT),
            "top quiet zone must be white"
        );
        assert_eq!(pixels[0], LIGHT);
        assert_eq!(pixels[pixels.len() - 1], LIGHT);
    }

    #[test]
    fn replaces_an_existing_file_and_leaves_no_temporary_file() {
        let dir = ScratchDir::new("replace");
        let path = dir.join("qr.png");
        std::fs::write(&path, b"stale").unwrap();
        std::fs::set_permissions(&path, Permissions::from_mode(0o644)).unwrap();

        write_qr_png(SECRET, &path).expect("PNG export should succeed");

        let mode = std::fs::metadata(&path).unwrap().permissions().mode() & 0o777;
        assert_eq!(mode, PNG_MODE, "the replacement must be owner-only");
        assert_eq!(&std::fs::read(&path).unwrap()[..8], b"\x89PNG\r\n\x1a\n");

        let leftovers: Vec<_> = std::fs::read_dir(&dir.0)
            .unwrap()
            .map(|entry| entry.unwrap().file_name())
            .filter(|name| name.to_string_lossy().ends_with(".tmp"))
            .collect();
        assert!(
            leftovers.is_empty(),
            "temporary file left behind: {leftovers:?}"
        );
    }

    #[test]
    fn rejects_a_path_without_a_file_name() {
        let err = write_qr_png(SECRET, Path::new("/")).expect_err("root has no file name");
        assert!(matches!(err, QrPngError::InvalidPath(_)), "{err}");
    }

    #[test]
    fn fails_cleanly_when_the_destination_is_a_directory() {
        let dir = ScratchDir::new("directory");

        let err = write_qr_png(SECRET, &dir.0).expect_err("a directory is not a file");
        assert!(matches!(err, QrPngError::Io(_)), "{err}");
        assert_eq!(
            std::fs::read_dir(&dir.0).unwrap().count(),
            0,
            "the temporary file must be cleaned up on failure"
        );
    }

    #[test]
    fn renders_the_quiet_zone_and_scale() {
        let code = QrCode::new(SECRET.as_bytes()).unwrap();
        let (width, height, pixels) = render_grayscale(&code);

        assert_eq!(width, height);
        assert_eq!(pixels.len(), (width * height) as usize);

        // The first and last module rows/columns are entirely quiet zone.
        let side = width as usize;
        let quiet = (QUIET_ZONE_MODULES * MODULE_SCALE) as usize;
        for y in 0..side {
            for x in 0..side {
                if y < quiet || x < quiet || y >= side - quiet || x >= side - quiet {
                    assert_eq!(pixels[y * side + x], LIGHT, "quiet zone at ({x}, {y})");
                }
            }
        }
    }
}
