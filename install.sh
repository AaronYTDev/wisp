#!/bin/sh
# Installs wisp and its shell, whish, for the current user. No root needed.
# Downloads the binary of the latest release. With --source (-s) it builds wisp instead: from the
# copy of the source this script is in, or, when run on its own, from the newest source on GitHub.
# Arguments after --source go to cargo, such as: ./install.sh --source --features wayland
set -e

repo=https://github.com/AaronYTDev/wisp

fail() {
    echo "$1" >&2
    exit 1
}

# Downloads the latest release to $tmp and sets $built to its binary.
download_binary() {
    other="To build wisp from source instead, use --source."
    [ "$(uname -s)" = Linux ] || fail "There is no ready-made binary for $(uname -s). $other"
    case "$(uname -m)" in
        x86_64 | amd64) name=wisp-x86_64-linux ;;
        aarch64 | arm64) name=wisp-aarch64-linux ;;
        *) fail "There is no ready-made binary for $(uname -m). $other" ;;
    esac
    echo "Downloading wisp..."
    for file in "$name.tar.gz" "$name.tar.gz.sha256"; do
        curl -fsSL -o "$tmp/$file" "$repo/releases/latest/download/$file" ||
            fail "Could not download $file. $other"
    done
    (cd "$tmp" && sha256sum -c "$name.tar.gz.sha256" >/dev/null) ||
        fail "The download is damaged: its checksum does not match. Nothing was installed."
    tar -xzf "$tmp/$name.tar.gz" -C "$tmp"
    built="$tmp/$name/wisp"
}

# Builds wisp and sets $built to the binary.
build_from_source() {
    command -v cargo >/dev/null ||
        fail "Building wisp needs Rust 1.91 or newer. Install it from https://rustup.rs, then try again."
    command -v cc >/dev/null ||
        fail "A C compiler is needed to build wisp, such as the package gcc or build-essential."
    case "$0" in
        *install.sh) cd "$(dirname "$0")" ;;
        *)
            echo "Downloading the source..."
            curl -fsSL -o "$tmp/wisp.tar.gz" "$repo/archive/refs/heads/main.tar.gz"
            mkdir "$tmp/src"
            tar -xzf "$tmp/wisp.tar.gz" -C "$tmp/src" --strip-components=1
            cd "$tmp/src"
            # Build here even if the environment names a shared folder.
            export CARGO_TARGET_DIR="$tmp/src/target"
            ;;
    esac
    cargo build --release --locked "$@"
    built="${CARGO_TARGET_DIR:-target}/release/wisp"
}

# The work is in a function so that an interrupted download of this script runs nothing.
main() {
source=
case "${1-}" in
    "") ;;
    -s | --source) source=1; shift ;;
    -h | --help)
        echo "Usage: install.sh [--source | -s [CARGO ARGUMENTS]]"
        echo "Installs the latest wisp release, or builds wisp from source with --source."
        exit ;;
    *) fail "Unknown option: $1. Use --source (-s) to build from source; cargo arguments go after it." ;;
esac

bin="$HOME/.local/bin"
apps="${XDG_DATA_HOME:-$HOME/.local/share}/applications"
new="$bin/.wisp.new"
tmp=$(mktemp -d)
trap 'rm -rf "$tmp" "$new"' EXIT
trap 'exit 1' HUP INT TERM
if [ "$source" ]; then build_from_source "$@"; else download_binary; fi

mkdir -p "$bin" "$apps"
install -m755 "$built" "$new"
# Keep the installed version if the new one does not start, for example with a glibc that is too old.
if ! version=$("$new" --version); then
    [ "$source" ] && fail "The new binary does not run here. Nothing was installed."
    fail "The ready-made binary does not run here (it needs glibc 2.35 or newer). Nothing was installed. $other"
fi
mv -f "$new" "$bin/wisp"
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
echo "Installed $version to $bin/wisp"
# whish is the shell that wisp uses unless told otherwise. Without it, wisp uses the login shell.
if ! { curl -fsSL -o "$tmp/whish.sh" https://raw.githubusercontent.com/AaronYTDev/whish/main/install.sh && sh "$tmp/whish.sh" ${source:+--source}; }; then
    echo "Note: whish, the shell made for wisp, could not be installed. wisp uses your login shell instead." >&2
fi
case ":$PATH:" in *":$bin:"*) ;; *) echo "Note: $bin is not in your PATH yet; log out and in, or add it." ;; esac
}

main "$@"
