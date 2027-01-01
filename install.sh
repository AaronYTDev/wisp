#!/bin/sh
# Builds wisp and installs it for the current user. No root needed.
set -e
cd "$(dirname "$0")"
cargo build --release "$@"
bin="$HOME/.local/bin"
apps="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
mkdir -p "$bin" "$apps"
install -m755 target/release/wisp "$bin/wisp"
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
