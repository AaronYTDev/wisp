#!/bin/sh
# Builds wisp and installs it for the current user. No root needed.
# Run it from a copy of the source, or on its own: then it downloads the source first.
set -e

# Everything is in a function so that an interrupted download runs nothing.
main() {
if ! command -v cargo >/dev/null; then
    echo "wisp is built with Rust 1.91 or newer. Install it from https://rustup.rs, then try again." >&2
    exit 1
fi
if ! command -v cc >/dev/null; then
    echo "A C compiler is needed to build wisp, such as the package gcc or build-essential." >&2
    exit 1
fi
case "$0" in
    *install.sh) cd "$(dirname "$0")" ;;
    *)
        src=$(mktemp -d)
        trap 'rm -rf "$src"' EXIT
        trap 'exit 1' HUP INT TERM
        echo "Downloading wisp..."
        curl -fsSL -o "$src/wisp.tar.gz" https://github.com/AaronYTDev/wisp/archive/refs/heads/main.tar.gz
        tar -xzf "$src/wisp.tar.gz" -C "$src" --strip-components=1
        cd "$src"
        # Build here even if the environment names a shared folder.
        export CARGO_TARGET_DIR="$src/target"
        ;;
esac
cargo build --release --locked "$@"
bin="$HOME/.local/bin"
apps="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
mkdir -p "$bin" "$apps"
install -m755 "${CARGO_TARGET_DIR:-target}/release/wisp" "$bin/wisp"
cat > "$apps/wisp.desktop" <<D
[Desktop Entry]
Type=Application
Name=wisp
Comment=Lightweight, fast, customizable terminal
Exec="$bin/wisp"
Icon=utilities-terminal
Terminal=false
Categories=System;TerminalEmulator;
StartupWMClass=wisp
D
echo "Installed $bin/wisp"
case ":$PATH:" in *":$bin:"*) ;; *) echo "Note: $bin is not in your PATH yet; log out and in, or add it." ;; esac
}

main "$@"
