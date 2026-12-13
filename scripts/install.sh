#!/usr/bin/env sh
# Rigor binary installer for macOS and Linux (verifies SHA-256 checksums).
# Usage:
#   curl -fsSL https://github.com/moritz-wundke/rigor/releases/latest/download/install.sh | sh
#   RIGOR_VERSION=v1.0.0 RIGOR_INSTALL_DIR=/usr/local/bin sh install.sh

set -eu

REPO="${RIGOR_REPO:-moritz-wundke/rigor}"
INSTALL_DIR="${RIGOR_INSTALL_DIR:-$HOME/.local/bin}"
VERSION="${RIGOR_VERSION:-}"

need_cmd() {
    if ! command -v "$1" >/dev/null 2>&1; then
        echo "error: required command '$1' not found" >&2
        exit 1
    fi
}

need_cmd curl
need_cmd tar
need_cmd uname

OS="$(uname -s)"
ARCH="$(uname -m)"

case "$OS" in
    Darwin)
        OS_TRIPLE="apple-darwin"
        ;;
    Linux)
        OS_TRIPLE="unknown-linux-gnu"
        ;;
    *)
        echo "error: unsupported operating system '$OS' (use install.ps1 on Windows or cargo install rigor-cli)" >&2
        exit 1
        ;;
esac

case "$ARCH" in
    x86_64 | amd64)
        ARCH_TRIPLE="x86_64"
        ;;
    arm64 | aarch64)
        ARCH_TRIPLE="aarch64"
        ;;
    *)
        echo "error: unsupported CPU architecture '$ARCH' (fallback: cargo install rigor-cli --locked)" >&2
        exit 1
        ;;
esac

TARGET="${ARCH_TRIPLE}-${OS_TRIPLE}"

if [ -z "$VERSION" ]; then
    VERSION="$(curl -fsSL "https://api.github.com/repos/${REPO}/releases/latest" \
        | grep -o '"tag_name": *"[^"]*"' \
        | head -n 1 \
        | cut -d'"' -f4)"
fi

if [ -z "$VERSION" ]; then
    echo "error: could not determine latest Rigor release tag (set RIGOR_VERSION=v1.0.0)" >&2
    exit 1
fi

ARCHIVE="rigor-${VERSION}-${TARGET}.tar.gz"
BASE_URL="https://github.com/${REPO}/releases/download/${VERSION}"

TMP_DIR="$(mktemp -d)"
cleanup() {
    rm -rf "$TMP_DIR"
}
trap cleanup EXIT INT TERM

echo "[RIGOR] Downloading ${ARCHIVE}..."
curl -fsSL "${BASE_URL}/${ARCHIVE}" -o "${TMP_DIR}/${ARCHIVE}"
curl -fsSL "${BASE_URL}/${ARCHIVE}.sha256" -o "${TMP_DIR}/${ARCHIVE}.sha256"

EXPECTED_SHA="$(awk '{print $1}' "${TMP_DIR}/${ARCHIVE}.sha256")"
if command -v sha256sum >/dev/null 2>&1; then
    ACTUAL_SHA="$(sha256sum "${TMP_DIR}/${ARCHIVE}" | awk '{print $1}')"
elif command -v shasum >/dev/null 2>&1; then
    ACTUAL_SHA="$(shasum -a 256 "${TMP_DIR}/${ARCHIVE}" | awk '{print $1}')"
else
    echo "error: neither 'sha256sum' nor 'shasum' found to verify archive integrity" >&2
    exit 1
fi

if [ "$EXPECTED_SHA" != "$ACTUAL_SHA" ]; then
    echo "error: SHA-256 mismatch for ${ARCHIVE}" >&2
    echo "  expected: ${EXPECTED_SHA}" >&2
    echo "  actual:   ${ACTUAL_SHA}" >&2
    exit 1
fi

tar -xzf "${TMP_DIR}/${ARCHIVE}" -C "${TMP_DIR}"
mkdir -p "${INSTALL_DIR}"
chmod 0755 "${TMP_DIR}/rigor"
mv "${TMP_DIR}/rigor" "${INSTALL_DIR}/rigor"

echo "[RIGOR] Installed rigor ${VERSION} to ${INSTALL_DIR}/rigor"
case ":${PATH}:" in
    *":${INSTALL_DIR}:"*)
        ;;
    *)
        echo "[RIGOR] Add ${INSTALL_DIR} to your PATH:"
        echo "  export PATH=\"${INSTALL_DIR}:\$PATH\""
        ;;
esac
