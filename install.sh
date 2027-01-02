#!/usr/bin/env bash
set -euo pipefail

PREFIX="${PREFIX:-$HOME/.local}"
BIN_DIR="$PREFIX/bin"
APP_DIR="$PREFIX/share/applications"
ICON_DIR="$PREFIX/share/icons/hicolor/scalable/apps"
META_DIR="$PREFIX/share/metainfo"
SYSTEMD_USER_DIR="$HOME/.config/systemd/user"

echo "==> Building Filbert workspace (release)..."
cargo build --release --workspace

echo "==> Installing binaries and desktop integration to $PREFIX..."
install -Dm755 target/release/filbert "$BIN_DIR/filbert"
install -Dm755 target/release/filbert-daemon "$BIN_DIR/filbert-daemon"
install -Dm755 target/release/filbert-mcp "$BIN_DIR/filbert-mcp"
install -Dm755 target/release/filbert-ai-worker "$BIN_DIR/filbert-ai-worker"
mkdir -p "$APP_DIR"
sed "s|^Exec=filbert$|Exec=$BIN_DIR/filbert|" data/io.github.mikegofficial.Filbert.desktop > "$APP_DIR/io.github.mikegofficial.Filbert.desktop"
chmod 644 "$APP_DIR/io.github.mikegofficial.Filbert.desktop"
install -Dm644 data/icons/hicolor/scalable/apps/io.github.mikegofficial.Filbert.svg "$ICON_DIR/io.github.mikegofficial.Filbert.svg"
install -Dm644 data/icons/hicolor/128x128/apps/io.github.mikegofficial.Filbert.png "$PREFIX/share/icons/hicolor/128x128/apps/io.github.mikegofficial.Filbert.png"
install -Dm644 data/io.github.mikegofficial.Filbert.metainfo.xml "$META_DIR/io.github.mikegofficial.Filbert.metainfo.xml"

echo "==> Installing systemd --user service..."
mkdir -p "$SYSTEMD_USER_DIR"
sed "s|%h/.local/bin/filbert-daemon|$BIN_DIR/filbert-daemon|g" data/filbert.service > "$SYSTEMD_USER_DIR/filbert.service"

if command -v update-desktop-database >/dev/null 2>&1; then
    update-desktop-database "$APP_DIR" || true
fi
if command -v gtk-update-icon-cache >/dev/null 2>&1; then
    gtk-update-icon-cache -f -t "$PREFIX/share/icons/hicolor" || true
elif command -v gtk4-update-icon-cache >/dev/null 2>&1; then
    gtk4-update-icon-cache -f -t "$PREFIX/share/icons/hicolor" || true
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
        echo "==> Note (Fedora GNOME): To display Filbert's persistent icon in the top-right menu bar,"
        echo "    install GNOME AppIndicator support:"
        echo "      sudo dnf install -y gnome-shell-extension-appindicator && gnome-extensions enable appindicatorsupport@rgcjonas.gmail.com"
    fi
fi

echo "==> Installed! Launch 'Filbert' from your app launcher or run: filbert"
echo "    Background watcher & menu-bar status: systemctl --user status filbert.service"
