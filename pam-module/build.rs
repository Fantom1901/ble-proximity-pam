//! Build script: generates the `bleprox(1)` man page and the shell completion
//! scripts into `target/<profile>/assets/`, where `install.sh` and the CI
//! workflow pick them up.
//!
//! This is a best-effort convenience for a standard Cargo target directory. The
//! authoritative generator is `bleprox gen-assets`, which `install.sh` and CI
//! run explicitly, so a custom `CARGO_TARGET_DIR`, a target triple or a stale
//! cache can never leave the packaging without these files — and a failure here
//! only emits a warning instead of breaking the build.
//!
//! The command tree is not duplicated: `src/cli.rs` (and its dependency-free
//! `src/paths.rs`) is compiled into this build script through `#[path]`, so the
//! man page and the completions are always derived from the real parser.
//!
//! `cfg(test)` is not set for build scripts, so the `#[cfg(test)]` module at the
//! bottom of `src/cli.rs` is not compiled here.

#[path = "src/cli.rs"]
mod cli;
#[path = "src/paths.rs"]
mod paths;

use std::env;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use clap::CommandFactory;
use clap_complete::Shell;

/// Shells shipped by `install.sh` and attached to the release artifact.
const SHELLS: [Shell; 3] = [Shell::Zsh, Shell::Bash, Shell::Fish];

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    println!("cargo:rerun-if-changed=src/cli.rs");
    println!("cargo:rerun-if-changed=src/paths.rs");

    if let Err(err) = generate_assets() {
        println!("cargo:warning=bleprox assets were not generated: {err}");
    }
}

/// Writes the man page and the completions next to the built binary.
fn generate_assets() -> io::Result<()> {
    let assets = assets_dir()?;
    fs::create_dir_all(&assets)?;

    write_man_page(&assets.join(format!("{}.1", cli::BIN_NAME)))?;
    write_completions(&assets)?;

    Ok(())
}

/// Resolves `target/<profile>/assets`.
///
/// `OUT_DIR` points at `target/<profile>/build/<pkg>-<hash>/out`, so the third
/// ancestor is the profile directory (`target/debug` or `target/release`).
fn assets_dir() -> io::Result<PathBuf> {
    let out_dir =
        env::var_os("OUT_DIR").ok_or_else(|| io::Error::other("OUT_DIR is not set by cargo"))?;

    let profile_dir = Path::new(&out_dir)
        .ancestors()
        .nth(3)
        .ok_or_else(|| io::Error::other("OUT_DIR does not look like target/<profile>/build"))?;

    Ok(profile_dir.join("assets"))
}

/// Renders the man page for the real command tree.
fn write_man_page(path: &Path) -> io::Result<()> {
    let mut buffer = Vec::new();
    clap_mangen::Man::new(cli::Cli::command()).render(&mut buffer)?;
    fs::write(path, buffer)
}

/// Writes `_bleprox`, `bleprox.bash` and `bleprox.fish`.
fn write_completions(dir: &Path) -> io::Result<()> {
    for shell in SHELLS {
        clap_complete::generate_to(shell, &mut cli::Cli::command(), cli::BIN_NAME, dir)?;
    }
    Ok(())
}
