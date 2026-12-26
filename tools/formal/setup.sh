#!/bin/sh
# Install the pinned provers and their Rust toolchains under target/formal.
set -eu

R=$(CDPATH= cd -- "$(dirname "$0")/../.." && pwd)
F=${PARSO_FORMAL_HOME:-$R/target/formal}
KANI_VERSION=0.68.0
VERUS_VERSION=0.2026.12.06.d8ac11a
VERUS_RUST=1.100.1

for tool in cargo rustup curl unzip; do
    command -v "$tool" >/dev/null 2>&1 || {
        echo "formal setup: $tool is not on PATH" >&2
        exit 2
    }
done

mkdir -p "$F/cargo-home" "$F/kani-home" "$F/kani-target" "$F/rustup-home"
export KANI_HOME="$F/kani-home"
export PATH="$F/kani-installer/bin:$PATH"

host=$(rustc -vV | awk '/^host:/ { print $2 }')
if [ ! -x "$F/kani-installer/bin/cargo-kani" ]; then
    CARGO_HOME="$F/cargo-home" CARGO_TARGET_DIR="$F/kani-target" cargo install --locked kani-verifier --version "$KANI_VERSION" --root "$F/kani-installer"
fi
export RUSTUP_HOME="$F/rustup-home"
rustup toolchain install "$VERUS_RUST-$host" --profile minimal
rustup default "$VERUS_RUST-$host"
cargo kani setup

case "$(uname -m)-$(uname -s)" in
    arm64-Darwin|aarch64-Darwin) platform=arm64-macos ;;
    x86_64-Darwin) platform=x86-macos ;;
    x86_64-Linux) platform=x86-linux ;;
    aarch64-Linux|arm64-Linux) platform=arm64-linux ;;
    *) echo "formal setup: no Verus release artifact for $(uname -m)-$(uname -s)" >&2; exit 2 ;;
esac

archive="verus-$VERUS_VERSION-$platform.zip"
home="$F/verus-$platform"
if [ ! -x "$home/verus" ]; then
    curl -fL "https://github.com/verus-lang/verus/releases/download/release/$VERUS_VERSION/$archive" -o "$F/$archive"
    unzip -q "$F/$archive" -d "$F"
fi

rustup default "$VERUS_RUST-$host"
"$home/verus" --version
cargo kani --version
