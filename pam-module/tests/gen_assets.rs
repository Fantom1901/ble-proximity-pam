//! Integration tests for the hidden `bleprox gen-assets` subcommand.
//!
//! This is the deterministic packaging path: `install.sh` and CI run the real
//! binary instead of trusting `build.rs` to have written into a standard Cargo
//! target directory. The test therefore exercises the actual executable.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;

/// The `bleprox` binary built for this test run.
const BLEPROX: &str = env!("CARGO_BIN_EXE_bleprox");

/// Files `gen-assets` must produce, in addition to `bleprox.1`.
const COMPLETIONS: [&str; 3] = ["_bleprox", "bleprox.bash", "bleprox.fish"];

/// Per-test scratch directory, removed on drop.
struct ScratchDir(PathBuf);

impl ScratchDir {
    fn new(tag: &str) -> Self {
        let path =
            std::env::temp_dir().join(format!("bleprox-gen-assets-{}-{tag}", std::process::id()));
        let _ = fs::remove_dir_all(&path);
        Self(path)
    }

    fn path(&self) -> &Path {
        &self.0
    }
}

impl Drop for ScratchDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

/// Runs `bleprox gen-assets <dir>` and fails the test on a non-zero exit.
fn run_gen_assets(dir: &Path) {
    let output = Command::new(BLEPROX)
        .arg("gen-assets")
        .arg(dir)
        .output()
        .expect("the bleprox binary should be runnable");

    assert!(
        output.status.success(),
        "gen-assets failed ({}):\n{}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );
}

#[test]
fn writes_the_man_page_and_all_three_completions() {
    let scratch = ScratchDir::new("all");
    // Deliberately a directory that does not exist yet: `gen-assets` creates it.
    let assets = scratch.path().join("assets");

    run_gen_assets(&assets);

    let man = assets.join("bleprox.1");
    assert!(man.is_file(), "missing {}", man.display());
    let man = fs::read_to_string(&man).expect("man page is UTF-8");
    assert!(man.contains(".TH bleprox 1"), "not a roff man page:\n{man}");
    assert!(
        man.contains(env!("CARGO_PKG_VERSION")),
        "man page is not version {}:\n{man}",
        env!("CARGO_PKG_VERSION")
    );

    for name in COMPLETIONS {
        let path = assets.join(name);
        let contents = fs::read_to_string(&path).unwrap_or_else(|err| {
            panic!("missing or unreadable {}: {err}", path.display());
        });
        assert!(
            contents.contains("bleprox"),
            "{name} does not mention bleprox"
        );
        assert!(!contents.trim().is_empty(), "{name} is empty");
    }

    let zsh = fs::read_to_string(assets.join("_bleprox")).unwrap();
    assert!(zsh.starts_with("#compdef bleprox"), "zsh header:\n{zsh}");

    let bash = fs::read_to_string(assets.join("bleprox.bash")).unwrap();
    assert!(bash.contains("_bleprox()"), "bash function:\n{bash}");

    let fish = fs::read_to_string(assets.join("bleprox.fish")).unwrap();
    assert!(
        fish.contains("complete") && fish.contains("bleprox"),
        "fish completions:\n{fish}"
    );
}

#[test]
fn regenerates_into_an_existing_directory() {
    let scratch = ScratchDir::new("existing");
    let assets = scratch.path().join("assets");
    fs::create_dir_all(&assets).unwrap();

    // A stale file must be overwritten, not appended to.
    fs::write(assets.join("bleprox.1"), "stale").unwrap();

    run_gen_assets(&assets);

    let man = fs::read_to_string(assets.join("bleprox.1")).unwrap();
    assert!(
        man.starts_with(".ie \\n(.g .ds Aq"),
        "stale page kept:\n{man}"
    );
    for name in COMPLETIONS {
        assert!(assets.join(name).is_file(), "missing {name}");
    }
}
