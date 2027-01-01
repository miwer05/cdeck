#!/bin/sh
# Installs cdeck for the current user, without root.
#   ./install.sh              install or update
#   ./install.sh --uninstall  remove it again
set -eu
cd "$(dirname "$0")"
bin="$HOME/.local/bin"
data="${XDG_DATA_HOME:-$HOME/.local/share}"
comp="${XDG_CONFIG_HOME:-$HOME/.config}/fish/completions"

if [ "${1:-}" = "--uninstall" ]; then
    desk=$(xdg-user-dir DESKTOP 2>/dev/null || true)
    rm -f "$bin/cdeck" "$comp/cdeck.fish" "$data/applications/cdeck.desktop" "$data/icons/hicolor/scalable/apps/cdeck.svg"
    rm -f "${XDG_CONFIG_HOME:-$HOME/.config}/cdeck/language" "${XDG_CONFIG_HOME:-$HOME/.config}/cdeck/extensions.json"
    # Downloaded copies of extensions; projects created from templates stay.
    rm -rf "$data/cdeck/extensions"
    rmdir "$data/cdeck" 2>/dev/null || true
    rmdir "${XDG_CONFIG_HOME:-$HOME/.config}/cdeck" 2>/dev/null || true
    [ -z "$desk" ] || rm -f "$desk/cdeck.desktop"
    echo "cdeck has been removed. Your Claude sessions are untouched."
    exit 0
fi

if [ -f Cargo.toml ]; then
    command -v cargo >/dev/null || { echo "Rust is missing. Install it from https://rustup.rs (1.95 or newer)" >&2; exit 1; }
    cargo build --release --locked
    exe=target/release/cdeck
else
    exe=cdeck # prebuilt package
fi

mkdir -p "$bin"
# Copy next to it, then rename: also works while cdeck is running.
cp "$exe" "$bin/cdeck.new"
chmod 755 "$bin/cdeck.new"
mv -f "$bin/cdeck.new" "$bin/cdeck"
"$bin/cdeck" desktop

if command -v fish >/dev/null; then
    mkdir -p "$comp"
    "$bin/cdeck" fish > "$comp/cdeck.fish"
else
    echo "Note: fish is missing. Only the optional Terminal button needs it."
fi
command -v claude >/dev/null || echo "Note: Claude Code (claude) was not found."
case ":$PATH:" in
    *":$bin:"*) ;;
    *) echo "Note: $bin is not in PATH. The launcher in the menu works anyway." ;;
esac
echo "Done. Start it with: cdeck"
