#!/usr/bin/env bash
#
# Interactive installer for the BLE Proximity PAM module.
#
#   ./install.sh
#
# What it does:
#   1. builds `pam-module` (`cargo build --release --all-targets`),
#   2. installs `libpam_ble_prox.so` -> /usr/lib/security/pam_ble_prox.so,
#   3. installs `bleprox` -> /usr/local/bin/bleprox (and removes the obsolete
#      /usr/local/bin/ble_prox_check if it is still around),
#   4. installs the generated man page (bleprox.1) and, when the matching shell
#      directory exists, the zsh/bash/fish completions,
#   5. creates /etc/pam_ble_prox.toml (0600 root:root) if it does not exist and
#      offers to pair the Android app,
#   6. optionally wires `auth sufficient pam_ble_prox.so` into /etc/pam.d/sudo
#      and /etc/pam.d/hyprlock.
#
# Run it as your *normal* user. Only the privileged steps go through sudo:
# building as root would leave root-owned artifacts in pam-module/target/ and
# make later user-owned rebuilds fail.

set -euo pipefail

# ---------------------------------------------------------------------- paths --

SCRIPT_DIR="$(cd -- "$(dirname -- "${BASH_SOURCE[0]}")" && pwd)"

PAM_MODULE_DIR="${SCRIPT_DIR}/pam-module"
EXAMPLE_CONFIG="${SCRIPT_DIR}/pam_ble_prox.example.toml"

BUILT_MODULE="${PAM_MODULE_DIR}/target/release/libpam_ble_prox.so"
BUILT_CLI="${PAM_MODULE_DIR}/target/release/bleprox"
# Man page and shell completions rendered by pam-module/build.rs.
BUILT_ASSETS="${PAM_MODULE_DIR}/target/release/assets"

INSTALLED_MODULE="/usr/lib/security/pam_ble_prox.so"
INSTALLED_CLI="/usr/local/bin/bleprox"
LEGACY_CHECK_BIN="/usr/local/bin/ble_prox_check"
CONFIG_PATH="/etc/pam_ble_prox.toml"

MAN_DIR="/usr/local/share/man/man1"
INSTALLED_MAN="${MAN_DIR}/bleprox.1"
ZSH_COMP_DIR="/usr/share/zsh/site-functions"
BASH_COMP_DIR="/usr/share/bash-completion/completions"
FISH_COMP_DIR="/usr/share/fish/vendor_completions.d"

PAM_ENTRY="auth sufficient pam_ble_prox.so"

PAM_SUDO="/etc/pam.d/sudo"
PAM_HYPRLOCK="/etc/pam.d/hyprlock"

# -------------------------------------------------------------------- output --

if [[ -t 1 ]]; then
    C_RESET=$'\033[0m'
    C_INFO=$'\033[1;34m'
    C_OK=$'\033[1;32m'
    C_WARN=$'\033[1;33m'
    C_ERR=$'\033[1;31m'
else
    C_RESET=""
    C_INFO=""
    C_OK=""
    C_WARN=""
    C_ERR=""
fi

info() { printf '%s==>%s %s\n' "$C_INFO" "$C_RESET" "$*"; }
ok() { printf '%s  ok%s %s\n' "$C_OK" "$C_RESET" "$*"; }
warn() { printf '%swarning:%s %s\n' "$C_WARN" "$C_RESET" "$*" >&2; }
die() {
    printf '%serror:%s %s\n' "$C_ERR" "$C_RESET" "$*" >&2
    exit 1
}

# Asks a yes/no question. Anything other than an explicit "y"/"Y" means no.
confirm() {
    local prompt="$1" answer=""
    printf '%s [y/N] ' "$prompt"
    read -r answer || true
    [[ "$answer" =~ ^[Yy]$ ]]
}

require_cmd() {
    command -v "$1" >/dev/null 2>&1 || die "required command not found: $1"
}

# ------------------------------------------------------------------- secrets --

# Prints 32 cryptographically secure random bytes as 64 lowercase hex chars.
generate_secret() {
    if command -v xxd >/dev/null 2>&1; then
        head -c 32 /dev/urandom | xxd -p -c 32
    else
        head -c 32 /dev/urandom | od -An -v -tx1 | tr -d ' \n'
    fi
}

# Strips all whitespace and lowercases, so a pasted value is accepted as-is.
normalise_secret() {
    printf '%s' "$1" | tr -d '[:space:]' | tr 'A-F' 'a-f'
}

is_valid_secret() {
    [[ "$1" =~ ^[0-9a-f]{64}$ ]]
}

# Asks the user for the master secret. Sets the global CHOSEN_SECRET and records
# whether it was generated here (SECRET_SOURCE="generated") or supplied by the
# user (SECRET_SOURCE="provided"), so the caller can offer pairing only for a
# freshly generated key.
obtain_secret() {
    local secret="" input=""

    if confirm "Do you already have a 64-character hex key?"; then
        while true; do
            printf 'Paste the key: '
            if ! read -r input; then
                printf '\n' >&2
                die "aborted: no key was provided"
            fi
            secret="$(normalise_secret "$input")"
            if is_valid_secret "$secret"; then
                break
            fi
            warn "expected exactly 64 hex characters, got ${#secret} — try again (Ctrl-C to abort)"
        done
        SECRET_SOURCE="provided"
    else
        secret="$(generate_secret)"
        info "Generated a fresh random key."
        SECRET_SOURCE="generated"
    fi

    CHOSEN_SECRET="$secret"
}

# Writes /etc/pam_ble_prox.toml from the reference template, substituting the
# secret so the documented defaults and comments are preserved.
create_config() {
    local secret="$1" tmp
    tmp="$(mktemp)"
    sed "s|^secret_hex *=.*|secret_hex = \"${secret}\"|" -- "$EXAMPLE_CONFIG" >"$tmp"
    sudo install -m 0600 -o root -g root -- "$tmp" "$CONFIG_PATH"
    rm -f -- "$tmp"
}

# ------------------------------------------------------ docs & completions --

# Installs the man page and the shell completions rendered by build.rs. The
# completion files go only into shells that are actually installed: the target
# directories belong to the respective shell packages.
install_docs() {
    sudo install -d -m 0755 -- "$MAN_DIR"
    sudo install -m 0644 -o root -g root -- "${BUILT_ASSETS}/bleprox.1" "$INSTALLED_MAN"
    ok "$INSTALLED_MAN"

    if [[ -d "$ZSH_COMP_DIR" ]]; then
        sudo install -m 0644 -o root -g root \
            -- "${BUILT_ASSETS}/_bleprox" "${ZSH_COMP_DIR}/_bleprox"
        ok "${ZSH_COMP_DIR}/_bleprox"
    else
        info "${ZSH_COMP_DIR} is not present — skipping zsh completions."
    fi

    if [[ -d "$BASH_COMP_DIR" ]]; then
        sudo install -m 0644 -o root -g root \
            -- "${BUILT_ASSETS}/bleprox.bash" "${BASH_COMP_DIR}/bleprox"
        ok "${BASH_COMP_DIR}/bleprox"
    else
        info "${BASH_COMP_DIR} is not present — skipping bash completions."
    fi

    if [[ -d "$FISH_COMP_DIR" ]]; then
        sudo install -m 0644 -o root -g root \
            -- "${BUILT_ASSETS}/bleprox.fish" "${FISH_COMP_DIR}/bleprox.fish"
        ok "${FISH_COMP_DIR}/bleprox.fish"
    else
        info "${FISH_COMP_DIR} is not present — skipping fish completions."
    fi
}

# ------------------------------------------------------------------ pam wiring --

# Inserts PAM_ENTRY right after the "#%PAM-1.0" header, or at the very top when
# the file has no header. Idempotent: a file that already references the module
# is left untouched.
add_pam_entry() {
    local file="$1" backup tmp
    backup="${file}.bak.$(date +%Y%m%d%H%M%S)"

    sudo cp -p -- "$file" "$backup"

    tmp="$(mktemp)"
    if sudo grep -q '^#%PAM-1\.0' -- "$file"; then
        sudo cat -- "$file" | awk -v line="$PAM_ENTRY" '
            BEGIN { done = 0 }
            { print }
            /^#%PAM-1\.0/ && !done { print line; done = 1 }
        ' >"$tmp"
    else
        {
            printf '%s\n' "$PAM_ENTRY"
            sudo cat -- "$file"
        } >"$tmp"
    fi

    # `cp` onto the existing file keeps its inode, owner and mode.
    sudo cp -- "$tmp" "$file"
    rm -f -- "$tmp"

    ok "Added the module to ${file} (backup: ${backup})."
}

wire_pam() {
    local file="$1"

    if [[ ! -f "$file" ]]; then
        info "${file} is not present — skipping."
        return 0
    fi

    if sudo grep -q 'pam_ble_prox\.so' -- "$file"; then
        info "${file} already references pam_ble_prox.so — leaving it unchanged."
        return 0
    fi

    if ! confirm "Add '${PAM_ENTRY}' to ${file}?"; then
        info "Skipping ${file}."
        return 0
    fi

    add_pam_entry "$file"
}

# ----------------------------------------------------------------------- main --

main() {
    if [[ "${EUID}" -eq 0 ]]; then
        warn "Do not run this installer as root."
        warn "Run it as your regular user — it calls sudo only for the steps that need it."
        warn "Building as root would leave root-owned files in ${PAM_MODULE_DIR}/target/."
        exit 1
    fi

    require_cmd cargo
    require_cmd sudo

    [[ -d "$PAM_MODULE_DIR" ]] || die "pam-module directory not found: ${PAM_MODULE_DIR}"
    [[ -f "$EXAMPLE_CONFIG" ]] || die "reference config not found: ${EXAMPLE_CONFIG}"

    info "Building the PAM module (cargo build --release --all-targets) ..."
    (cd -- "$PAM_MODULE_DIR" && cargo build --release --all-targets)

    [[ -f "$BUILT_MODULE" ]] || die "expected build output is missing: ${BUILT_MODULE}"
    [[ -f "$BUILT_CLI" ]] || die "expected build output is missing: ${BUILT_CLI}"

    # Render the man page and the completions with the binary that was just
    # built. `build.rs` is only a best-effort convenience, so a custom
    # CARGO_TARGET_DIR, a non-default target triple or a stale Cargo cache can
    # never leave the installer without these files.
    info "Generating the man page and shell completions ..."
    "${BUILT_CLI}" gen-assets "${BUILT_ASSETS}"

    [[ -f "${BUILT_ASSETS}/bleprox.1" ]] ||
        die "expected build output is missing: ${BUILT_ASSETS}/bleprox.1"

    info "Installing the shared object and the management CLI ..."
    sudo install -m 0755 -o root -g root -- "$BUILT_MODULE" "$INSTALLED_MODULE"
    ok "$INSTALLED_MODULE"
    sudo install -m 0755 -o root -g root -- "$BUILT_CLI" "$INSTALLED_CLI"
    ok "$INSTALLED_CLI"

    if [[ -e "$LEGACY_CHECK_BIN" ]]; then
        info "Removing the obsolete ${LEGACY_CHECK_BIN} ..."
        sudo rm -f -- "$LEGACY_CHECK_BIN"
        ok "Removed ${LEGACY_CHECK_BIN}"
    fi

    info "Installing the man page and shell completions ..."
    install_docs

    CHOSEN_SECRET=""
    SECRET_SOURCE=""
    if [[ -e "$CONFIG_PATH" ]]; then
        info "${CONFIG_PATH} already exists — leaving it unchanged."
        info "Use the secret already stored there when configuring the Android app."
    else
        obtain_secret
        create_config "$CHOSEN_SECRET"
        ok "Wrote ${CONFIG_PATH} (mode 0600, root:root)."

        if [[ "$SECRET_SOURCE" == "generated" ]]; then
            info "Pairing the Android app (sudo bleprox pair) ..."
            if sudo "$INSTALLED_CLI" pair; then
                ok "Android app paired."
            else
                warn "Pairing was cancelled or timed out."
                printf 'Show the pairing QR code again at any time with:\n\n    sudo bleprox qr\n\n'
            fi
        else
            printf '\n%sMaster secret%s — paste this into the Android app:\n\n    %s\n\n' \
                "$C_OK" "$C_RESET" "$CHOSEN_SECRET"
        fi
    fi

    info "Configuring PAM services ..."
    wire_pam "$PAM_SUDO"
    wire_pam "$PAM_HYPRLOCK"

    # On Arch Linux (and other mandoc systems) the index comes from mandoc.db;
    # regenerate it so `man bleprox` resolves without waiting for a timer.
    if command -v makewhatis >/dev/null 2>&1; then
        info "Updating the man page index ..."
        sudo makewhatis /usr/local/share/man || true
    fi

    printf '\n%sInstallation complete.%s\n\n' "$C_OK" "$C_RESET"
    printf 'Verify the beacon with:\n\n    sudo bleprox check\n\n'
    printf 'Calibrate the RSSI threshold with:\n\n    sudo bleprox rssi\n\n'
}

main "$@"
