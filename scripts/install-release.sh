#!/usr/bin/env bash
# Zero-compile verified binary installer for Filbert (Fedora RPM or user-local ~/.local tarball).
# Verifies SHA-256 cryptographic checksums from SHA256SUMS.txt before installing any binary.
set -euo pipefail

REPO="${FILBERT_REPO:-mikegofficial/filbert}"
PREFIX="${PREFIX:-$HOME/.local}"
MODE="tarball"
REQUESTED_TAG=""

while [[ $# -gt 0 ]]; do
    case "$1" in
        --rpm)
            MODE="rpm"
            shift
            ;;
        --tag|--version)
            REQUESTED_TAG="${2:-}"
            shift 2
            ;;
        -h|--help)
            cat <<'EOF'
Filbert Zero-Compile Verified Binary Installer

Usage:
  ./scripts/install-release.sh              Install prebuilt binaries into ~/.local (no sudo required)
  ./scripts/install-release.sh --rpm        Download, verify SHA-256, and install Fedora .rpm via dnf
  ./scripts/install-release.sh --tag v0.2.0 Install a specific release tag
EOF
            exit 0
            ;;
        *)
            echo "Unknown option: $1 (pass --help for usage)" >&2
            exit 1
            ;;
    esac
done

ARCH="$(uname -m)"
if [[ "$ARCH" != "x86_64" ]]; then
    echo "Prebuilt binaries are currently published for x86_64 (detected: $ARCH)." >&2
    echo "Build from source instead with: ./install.sh" >&2
    exit 1
fi

TMP_DIR="$(mktemp -d)"
cleanup() {
    rm -rf "$TMP_DIR"
}
trap cleanup EXIT

API_URL="https://api.github.com/repos/${REPO}/releases/latest"
if [[ -n "$REQUESTED_TAG" ]]; then
    API_URL="https://api.github.com/repos/${REPO}/releases/tags/${REQUESTED_TAG}"
fi

echo "==> Fetching release metadata from GitHub (${REPO})..."
if ! RELEASE_JSON="$(curl -fsSL "$API_URL" 2>/dev/null)"; then
    echo "No published prebuilt GitHub Release found yet for ${REPO}." >&2
    echo "To build and install from source locally, run: ./install.sh" >&2
    exit 1
fi

TAG="$(printf '%s' "$RELEASE_JSON" | sed -n 's/.*"tag_name":[[:space:]]*"\([^"]*\)".*/\1/p' | head -n1)"
if [[ -z "$TAG" ]]; then
    echo "Could not determine release tag from GitHub API response." >&2
    exit 1
fi

BASE_DL="https://github.com/${REPO}/releases/download/${TAG}"
echo "==> Downloading SHA256SUMS.txt for ${TAG}..."
curl -fsSL "${BASE_DL}/SHA256SUMS.txt" -o "${TMP_DIR}/SHA256SUMS.txt"

if [[ "$MODE" == "rpm" ]]; then
    RPM_NAME="$(awk '/\.x86_64\.rpm$/ { print $2; exit }' "${TMP_DIR}/SHA256SUMS.txt")"
    if [[ -z "$RPM_NAME" ]]; then
        echo "No x86_64 .rpm asset listed in SHA256SUMS.txt for ${TAG}." >&2
        exit 1
    fi
    echo "==> Downloading ${RPM_NAME}..."
    curl -fsSL "${BASE_DL}/${RPM_NAME}" -o "${TMP_DIR}/${RPM_NAME}"
    echo "==> Verifying SHA-256 checksum..."
    (cd "$TMP_DIR" && grep "  ${RPM_NAME}\$" SHA256SUMS.txt | sha256sum --check --strict)
    echo "==> Installing Fedora RPM via dnf..."
    sudo dnf install -y "${TMP_DIR}/${RPM_NAME}"
    systemctl --user daemon-reload || true
    systemctl --user enable --now filbert.service || true
    echo "==> Filbert ${TAG} installed! Launch 'Filbert' or run: filbert"
    exit 0
fi

TAR_NAME="filbert-${TAG}-x86_64-unknown-linux-gnu.tar.gz"
echo "==> Downloading ${TAR_NAME}..."
curl -fsSL "${BASE_DL}/${TAR_NAME}" -o "${TMP_DIR}/${TAR_NAME}"

echo "==> Verifying SHA-256 checksum..."
(cd "$TMP_DIR" && grep "  ${TAR_NAME}\$" SHA256SUMS.txt | sha256sum --check --strict)

tar -xzf "${TMP_DIR}/${TAR_NAME}" -C "$TMP_DIR"
SRC_DIR="${TMP_DIR}/filbert-${TAG}-x86_64-unknown-linux-gnu"

BIN_DIR="$PREFIX/bin"
APP_DIR="$PREFIX/share/applications"
ICON_DIR="$PREFIX/share/icons/hicolor/scalable/apps"
META_DIR="$PREFIX/share/metainfo"
SYSTEMD_USER_DIR="$HOME/.config/systemd/user"

echo "==> Installing verified Filbert ${TAG} binaries to ${PREFIX}..."
for bin in filbert filbert-daemon filbert-ai-worker filbert-mcp; do
    install -Dm755 "${SRC_DIR}/bin/${bin}" "${BIN_DIR}/${bin}"
done

mkdir -p "$APP_DIR"
sed "s|^Exec=filbert$|Exec=$BIN_DIR/filbert|" "${SRC_DIR}/data/io.github.mikegofficial.Filbert.desktop" > "$APP_DIR/io.github.mikegofficial.Filbert.desktop"
chmod 644 "$APP_DIR/io.github.mikegofficial.Filbert.desktop"
install -Dm644 "${SRC_DIR}/data/icons/hicolor/scalable/apps/io.github.mikegofficial.Filbert.svg" "$ICON_DIR/io.github.mikegofficial.Filbert.svg"
install -Dm644 "${SRC_DIR}/data/icons/hicolor/128x128/apps/io.github.mikegofficial.Filbert.png" "$PREFIX/share/icons/hicolor/128x128/apps/io.github.mikegofficial.Filbert.png"
install -Dm644 "${SRC_DIR}/data/io.github.mikegofficial.Filbert.metainfo.xml" "$META_DIR/io.github.mikegofficial.Filbert.metainfo.xml"

mkdir -p "$SYSTEMD_USER_DIR"
sed "s|%h/.local/bin/filbert-daemon|$BIN_DIR/filbert-daemon|g" "${SRC_DIR}/data/filbert.service" > "$SYSTEMD_USER_DIR/filbert.service"

if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database "$APP_DIR" || true
fi
if command -v systemctl >/dev/null 2>&1; then
    systemctl --user daemon-reload || true
    systemctl --user enable --now filbert.service || true
    systemctl --user restart filbert.service || true
fi

if [[ "${XDG_CURRENT_DESKTOP:-}" == *GNOME* ]] && command -v gnome-extensions >/dev/null 2>&1; then
    if gnome-extensions list 2>/dev/null | grep -q '^appindicatorsupport@rgcjonas\.gmail\.com$'; then
        gnome-extensions enable appindicatorsupport@rgcjonas.gmail.com >/dev/null 2>&1 || true
    else
        echo "==> Note (Fedora GNOME): For top-right menu-bar tray icon support, run:"
        echo "      sudo dnf install -y gnome-shell-extension-appindicator && gnome-extensions enable appindicatorsupport@rgcjonas.gmail.com"
    fi
fi

echo "==> Installed Filbert ${TAG}! Launch 'Filbert' from your app launcher or run: filbert"
