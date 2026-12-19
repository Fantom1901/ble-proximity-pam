#!/usr/bin/env bash
#
# Removes everything install.sh put on the system.
#
#   ./uninstall.sh
#
# Steps:
#   1. drops the `pam_ble_prox.so` line from /etc/pam.d/sudo and
#      /etc/pam.d/hyprlock (backing each file up first),
#   2. removes /usr/lib/security/pam_ble_prox.so, /usr/local/bin/bleprox and the
#      obsolete /usr/local/bin/ble_prox_check,
#   3. removes the man page (bleprox.1) and the zsh/bash/fish completions if
#      they are installed,
#   4. asks whether /etc/pam_ble_prox.toml (and therefore the master secret)
#      should be deleted too.
#
# The build tree in pam-module/target/ is left alone.

set -euo pipefail

# ---------------------------------------------------------------------- paths --

INSTALLED_MODULE="/usr/lib/security/pam_ble_prox.so"
INSTALLED_CLI="/usr/local/bin/bleprox"
LEGACY_CHECK_BIN="/usr/local/bin/ble_prox_check"
CONFIG_PATH="/etc/pam_ble_prox.toml"

# Man page and completions as installed by install.sh.
INSTALLED_DOCS=(
    "/usr/local/share/man/man1/bleprox.1"
    "/usr/share/zsh/site-functions/_bleprox"
    "/usr/share/bash-completion/completions/bleprox"
    "/usr/share/fish/vendor_completions.d/bleprox.fish"
)

PAM_FILES=(
    "/etc/pam.d/sudo"
    "/etc/pam.d/hyprlock"
)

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

confirm() {
    local prompt="$1" answer=""
    printf '%s [y/N] ' "$prompt"
    read -r answer || true
    [[ "$answer" =~ ^[Yy]$ ]]
}

require_cmd() {
    command -v "$1" >/dev/null 2>&1 || die "required command not found: $1"
}

# ------------------------------------------------------------------ pam wiring --

remove_pam_entry() {
    local file="$1" backup tmp

    if [[ ! -f "$file" ]]; then
        info "${file} is not present — skipping."
        return 0
    fi

    if ! sudo grep -q 'pam_ble_prox\.so' -- "$file"; then
        info "${file} has no pam_ble_prox.so entry — skipping."
        return 0
    fi

    backup="${file}.bak.$(date +%Y%m%d%H%M%S)"
    sudo cp -p -- "$file" "$backup"

    tmp="$(mktemp)"
    # The redirect belongs to the group, so it runs as the current user and the
    # temporary file stays user-owned; only sed itself runs under sudo.
    {
        sudo sed '/pam_ble_prox\.so/d' -- "$file"
    } >"$tmp"
    # `cp` onto the existing file keeps its inode, owner and mode.
    sudo cp -- "$tmp" "$file"
    rm -f -- "$tmp"

    ok "Removed the module from ${file} (backup: ${backup})."
}

# ----------------------------------------------------------------------- main --

main() {
    require_cmd sudo

    info "Removing PAM entries ..."
    local file
    for file in "${PAM_FILES[@]}"; do
        remove_pam_entry "$file"
    done

    info "Removing installed binaries ..."
    local target
    for target in "$INSTALLED_MODULE" "$INSTALLED_CLI" "$LEGACY_CHECK_BIN"; do
        if [[ -e "$target" ]]; then
            sudo rm -f -- "$target"
            ok "Removed ${target}"
        else
            info "${target} is not installed — skipping."
        fi
    done

    info "Removing the man page and shell completions ..."
    for target in "${INSTALLED_DOCS[@]}"; do
        if [[ -e "$target" ]]; then
            sudo rm -f -- "$target"
            ok "Removed ${target}"
        else
            info "${target} is not installed — skipping."
        fi
    done

    info "Handling the configuration file ..."
    if [[ -e "$CONFIG_PATH" ]]; then
        if confirm "Delete ${CONFIG_PATH}? This also deletes the master secret."; then
            sudo rm -f -- "$CONFIG_PATH"
            ok "Removed ${CONFIG_PATH}"
        else
            info "Kept ${CONFIG_PATH}."
        fi
    else
        info "${CONFIG_PATH} is not present — skipping."
    fi

    printf '\n%sUninstallation complete.%s\n\n' "$C_OK" "$C_RESET"
    warn "Keep this terminal open until you have confirmed that sudo still works."
    warn "sudo now falls back to your account password, so make sure you know it."
}

main "$@"
