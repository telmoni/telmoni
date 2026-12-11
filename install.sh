#!/bin/sh
# install.sh: `curl -fsSL https://github.com/telmoni/telmoni/releases/latest/download/install.sh | sh`
#
# Installs the `telmoni` CLI for this host.
#
# Environment:
#   TELMONI_VERSION=X.Y.Z       that tag's assets rather than the latest release
#   TELMONI_INSTALL_DIR         override installation directory (default: /usr/local/bin or ~/.local/bin)
#   TELMONI_INSTALL_DRY_RUN=1   print each command that would change this machine, run none
#   TELMONI_REPO=owner/name     the GitHub repository the release comes from (default: telmoni/telmoni)

set -eu

# One function, called on the last line: a download cut short runs nothing.
main() {

REPO="${TELMONI_REPO:-telmoni/telmoni}"
BIN="telmoni"

DRY_RUN="${TELMONI_INSTALL_DRY_RUN:-}"

status() { echo ">>> $*" >&2; }
warning() { echo "WARNING: $*" >&2; }
error() { echo "ERROR: $*" >&2; exit 1; }
available() { command -v "$1" >/dev/null 2>&1; }

run() {
    if [ -n "$DRY_RUN" ]; then
        echo "+ $*" >&2
        return 0
    fi
    "$@"
}

as_admin() {
    if [ -n "$DRY_RUN" ]; then
        run "$@"
        return 0
    fi
    if [ "$(id -u)" -eq 0 ]; then
        "$@"
    elif available sudo; then
        sudo "$@"
    elif available doas; then
        doas "$@"
    else
        error "Administrator privileges required to write to ${INSTALL_DIR}. Re-run as root, install sudo/doas, or set TELMONI_INSTALL_DIR."
    fi
}

require() {
    available "$1" || error "Missing required dependency: '$1'. Please install it and re-run."
}

# Resolve OS and architecture to matching release artifact names.
OS="$(uname -s)"
ARCH="$(uname -m)"

case "$OS" in
    Darwin) OS="macos" ;;
    Linux)  OS="linux" ;;
    *)      error "Unsupported operating system: $OS. Telmoni CLI supports macOS and Linux." ;;
esac

case "$ARCH" in
    x86_64|amd64)   ARCH="x86_64" ;;
    arm64|aarch64)  ARCH="aarch64" ;;
    *)              error "Unsupported CPU architecture: $ARCH. Telmoni CLI supports x86_64 and arm64/aarch64." ;;
esac

TARGET="${OS}-${ARCH}"

# Target compatibility matrix
case "$TARGET" in
    linux-x86_64)  ;;
    macos-aarch64) error "macOS builds are not published yet. Build from source: cargo install --locked telmoni" ;;
    macos-x86_64)  error "Intel macOS (x86_64) is not a prebuilt target. Build from source: cargo install --locked telmoni" ;;
    linux-aarch64) error "Linux ARM64 is not a prebuilt target yet. Build from source: cargo install --locked telmoni" ;;
    *)             error "Unsupported target platform: $TARGET" ;;
esac

# Pre-flight requirements
require curl
require tar
require install
if ! available sha256sum && ! available shasum; then
    error "Missing required dependency: 'sha256sum' or 'shasum'. Please install it and re-run."
fi

# Pick installation directory
if [ -n "${TELMONI_INSTALL_DIR:-}" ]; then
    INSTALL_DIR="$TELMONI_INSTALL_DIR"
elif [ -w "/usr/local/bin" ]; then
    INSTALL_DIR="/usr/local/bin"
elif [ "$(id -u)" -eq 0 ]; then
    INSTALL_DIR="/usr/local/bin"
else
    # Non-root user fallback
    INSTALL_DIR="$HOME/.local/bin"
fi

# Determine version
if [ -n "${TELMONI_VERSION:-}" ]; then
    TAG="v${TELMONI_VERSION#v}"
else
    status "Looking up latest release..."
    # The release page redirects to its tag: no API, no rate limit, no JSON.
    LATEST_URL=$(curl -fsSLI -o /dev/null -w '%{url_effective}' \
        "https://github.com/${REPO}/releases/latest") \
        || error "Could not read the latest release from GitHub. Pin one with TELMONI_VERSION=<version>."
    TAG="${LATEST_URL##*/}"
    case "$TAG" in
        v[0-9]*) ;;
        *) error "Could not read the latest release tag from ${LATEST_URL}." ;;
    esac
fi
RELEASE_URL="https://github.com/${REPO}/releases/download/${TAG}"

ARCHIVE="telmoni-${TARGET}.tar.gz"
DOWNLOAD_URL="${RELEASE_URL}/${ARCHIVE}"
CHECKSUM_URL="${RELEASE_URL}/SHA256SUMS"

status "Installing ${BIN} ${TAG} for ${TARGET} into ${INSTALL_DIR}..."

if [ -n "$DRY_RUN" ]; then
    echo '+ TEMP_DIR=$(mktemp -d)' >&2
    TEMP_DIR='$TEMP_DIR'
else
    TEMP_DIR=$(mktemp -d 2>/dev/null || mktemp -d -t 'telmoni-install')
fi
trap 'run rm -rf "$TEMP_DIR"' EXIT
# A signal stops the install; the EXIT trap then cleans up.
trap 'exit 130' INT TERM

# Compute SHA-256 hash of a file
sha256_of() {
    if available sha256sum; then
        sha256sum "$1" | awk '{ print $1 }'
    elif available shasum; then
        shasum -a 256 "$1" | awk '{ print $1 }'
    else
        error "No sha256 tool found (checked sha256sum, shasum)."
    fi
}

verify_checksum() {
    archive_file="$1"
    archive_name="$2"
    expected=$(awk -v name="$archive_name" '$2 == name { print $1 }' "$TEMP_DIR/SHA256SUMS")
    if [ -z "$expected" ]; then
        error "Could not find checksum for ${archive_name} in SHA256SUMS."
    fi

    actual=$(sha256_of "$archive_file")

    if [ "$expected" != "$actual" ]; then
        printf 'ERROR: Checksum verification failed for %s.\n  Expected: %s\n  Actual:   %s\n' \
            "$archive_name" "$expected" "$actual" >&2
        exit 1
    fi
    status "Checksum verified (${actual})"
}

# Download archive and SHA256SUMS
status "Downloading ${DOWNLOAD_URL}..."
run curl -fsSL -o "$TEMP_DIR/$ARCHIVE" "$DOWNLOAD_URL"

status "Downloading ${CHECKSUM_URL}..."
run curl -fsSL -o "$TEMP_DIR/SHA256SUMS" "$CHECKSUM_URL"

if [ -z "$DRY_RUN" ]; then
    verify_checksum "$TEMP_DIR/$ARCHIVE" "$ARCHIVE"
fi

status "Extracting ${ARCHIVE}..."
# -o: the files are ours, never the owner the archive was built by.
run tar -xzof "$TEMP_DIR/$ARCHIVE" -C "$TEMP_DIR"

# Ensure install directory exists: as this user where it can, as root only where it must
if [ ! -d "$INSTALL_DIR" ]; then
    status "Creating installation directory: ${INSTALL_DIR}"
    if [ -n "$DRY_RUN" ]; then
        run mkdir -p "$INSTALL_DIR"
    elif ! mkdir -p "$INSTALL_DIR" 2>/dev/null; then
        as_admin mkdir -p "$INSTALL_DIR"
    fi
fi

# `install` makes a new file owned by whoever installs, so no other account
# can rewrite a command root or another user runs.
status "Installing binary to ${INSTALL_DIR}/${BIN}..."
if [ -w "$INSTALL_DIR" ]; then
    run install -m 0755 "$TEMP_DIR/$BIN" "$INSTALL_DIR/$BIN"
else
    as_admin install -m 0755 "$TEMP_DIR/$BIN" "$INSTALL_DIR/$BIN"
fi

if [ -n "$DRY_RUN" ]; then
    status "Dry run complete."
else
    status "Successfully installed ${BIN} ${TAG} to ${INSTALL_DIR}/${BIN}!"
fi

# Verify PATH
case ":${PATH}:" in
    *:"${INSTALL_DIR}":*) ;;
    *)
        echo "" >&2
        warning "${INSTALL_DIR} is not in your PATH."
        warning "Add it to your shell configuration:"
        warning "  export PATH=\"${INSTALL_DIR}:\$PATH\""
        echo "" >&2
        ;;
esac

echo "Get started with:" >&2
echo "  telmoni agent scan" >&2
echo "  telmoni agent add <ID>" >&2
echo "  telmoni chat" >&2

}

main "$@"
