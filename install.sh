#!/bin/sh
# One-line installer for Lisc:
#   curl -fsSL https://raw.githubusercontent.com/libcyz/Lisc/main/install.sh | sh
#
# Optional env vars:
#   LISC_VERSION=v0.1.0        Pin a specific release tag (default: latest)
#   LISC_INSTALL_DIR=/usr/local/bin  Override install directory (default: ~/.local/bin)
#   LISC_FROM_SOURCE=1         Force building from source with cargo

set -eu

REPO="libcyz/Lisc"
BIN_NAME="lisc"
INSTALL_DIR="${LISC_INSTALL_DIR:-$HOME/.local/bin}"
VERSION="${LISC_VERSION:-latest}"

log() { printf '[lisc] %s\n' "$*"; }
err() { printf '[lisc] error: %s\n' "$*" >&2; exit 1; }

detect_target() {
    os="$(uname -s | tr '[:upper:]' '[:lower:]')"
    arch="$(uname -m)"

    case "$os" in
        linux)  os="linux" ;;
        darwin) os="darwin" ;;
        *)      err "Unsupported OS: $os" ;;
    esac

    case "$arch" in
        x86_64|amd64)   arch="x86_64" ;;
        aarch64|arm64)  arch="aarch64" ;;
        *)              err "Unsupported architecture: $arch" ;;
    esac

    printf '%s-%s' "$os" "$arch"
}

verify_sha256() {
    file="$1"
    sums="$2"
    asset="$(basename "$file")"
    expected="$(awk -v name="$asset" '$2 == name || $2 == "*"name { print $1; exit }' "$sums")"
    if [ -z "$expected" ]; then
        return 0
    fi
    if command -v sha256sum >/dev/null 2>&1; then
        actual="$(sha256sum "$file" | awk '{ print $1 }')"
    elif command -v shasum >/dev/null 2>&1; then
        actual="$(shasum -a 256 "$file" | awk '{ print $1 }')"
    else
        return 0
    fi
    if [ "$actual" != "$expected" ]; then
        err "SHA256 mismatch for $asset (expected $expected, got $actual)"
    fi
    log "SHA256 verified."
}

install_from_source() {
    command -v cargo >/dev/null 2>&1 || err "cargo not found. Install Rust from https://rustup.rs first."
    log "Building $BIN_NAME from source via cargo..."
    cargo install --git "https://github.com/${REPO}.git" --locked --force
    cargo_bin="${CARGO_HOME:-$HOME/.cargo}/bin/${BIN_NAME}"
    if [ -f "$cargo_bin" ]; then
        mkdir -p "$INSTALL_DIR"
        install -m 755 "$cargo_bin" "${INSTALL_DIR}/${BIN_NAME}"
        log "Installed ${BIN_NAME} to ${INSTALL_DIR}/${BIN_NAME}"
    fi
}

check_runtime_deps() {
    if ! command -v mpv >/dev/null 2>&1; then
        log "Warning: 'mpv' is required for audio playback."
        log "  Fedora: sudo dnf install mpv"
        log "  Debian/Ubuntu: sudo apt install mpv"
        log "  Arch: sudo pacman -S mpv"
        log "  macOS: brew install mpv"
    fi
}

main() {
    if [ "${LISC_FROM_SOURCE:-0}" = "1" ]; then
        install_from_source
        check_runtime_deps
        exit 0
    fi

    command -v curl >/dev/null 2>&1 || err "'curl' is required."
    command -v tar >/dev/null 2>&1 || err "'tar' is required."

    target="$(detect_target)"
    asset="${BIN_NAME}-${target}.tar.gz"

    if [ "$VERSION" = "latest" ]; then
        base_url="${LISC_BASE_URL:-https://github.com/${REPO}/releases/latest/download}"
    else
        base_url="${LISC_BASE_URL:-https://github.com/${REPO}/releases/download/${VERSION}}"
    fi

    tmpdir="$(mktemp -d)"
    trap 'rm -rf "$tmpdir"' EXIT INT TERM

    archive="${tmpdir}/${asset}"
    sums="${tmpdir}/SHA256SUMS.txt"

    log "Downloading ${asset} (${VERSION})..."
    if ! curl -fsSL "${base_url}/${asset}" -o "$archive"; then
        log "Prebuilt release '${asset}' not found at ${base_url}."
        if command -v cargo >/dev/null 2>&1; then
            log "Falling back to building from source with cargo..."
            install_from_source
            check_runtime_deps
            exit 0
        fi
        err "Download failed. Publish a GitHub Release (git tag v0.1.0 && git push origin v0.1.0) or install Rust/cargo."
    fi

    if curl -fsSL "${base_url}/SHA256SUMS.txt" -o "$sums" 2>/dev/null; then
        verify_sha256 "$archive" "$sums"
    fi

    tar -xzf "$archive" -C "$tmpdir"
    [ -f "${tmpdir}/${BIN_NAME}" ] || err "Archive did not contain '${BIN_NAME}' binary."

    mkdir -p "$INSTALL_DIR"
    install -m 755 "${tmpdir}/${BIN_NAME}" "${INSTALL_DIR}/${BIN_NAME}"

    log "Installed ${BIN_NAME} to ${INSTALL_DIR}/${BIN_NAME}"
    check_runtime_deps

    case ":${PATH}:" in
        *":${INSTALL_DIR}:"*) ;;
        *)
            log "Add this to your shell profile (~/.bashrc or ~/.zshrc):"
            printf '  export PATH="%s:$PATH"\n' "$INSTALL_DIR"
            ;;
    esac
    log "Run 'lisc' to start listening."
}

main "$@"
