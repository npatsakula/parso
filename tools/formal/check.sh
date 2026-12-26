#!/bin/sh
# Run the formal proofs without adding provers to normal Cargo builds.
set -eu

R=$(CDPATH= cd -- "$(dirname "$0")/../.." && pwd)
F=${PARSO_FORMAL_HOME:-$R/target/formal}
KANI_VERSION=0.68.0
VERUS_VERSION=0.2026.12.06.d8ac11a

export KANI_HOME="$F/kani-home"
export RUSTUP_HOME="$F/rustup-home"
export PATH="$F/kani-installer/bin:$PATH"

case "$(uname -m)-$(uname -s)" in
    arm64-Darwin|aarch64-Darwin) platform=arm64-macos ;;
    x86_64-Darwin) platform=x86-macos ;;
    x86_64-Linux) platform=x86-linux ;;
    aarch64-Linux|arm64-Linux) platform=arm64-linux ;;
    *) echo "formal check: unsupported host $(uname -m)-$(uname -s)" >&2; exit 2 ;;
esac
VERUS="$F/verus-$platform/verus"
export PATH="$F/verus-$platform:$PATH"

command -v cargo-kani >/dev/null 2>&1 || {
    echo "formal check: run tools/formal/setup.sh first" >&2
    exit 2
}
[ -x "$VERUS" ] || {
    echo "formal check: run tools/formal/setup.sh first" >&2
    exit 2
}

kani_version=$(cargo kani --version)
verus_version=$("$VERUS" --version)
case "$kani_version" in *"$KANI_VERSION"*) ;; *) echo "$kani_version"; echo "formal check: Kani $KANI_VERSION is required" >&2; exit 2 ;; esac
case "$verus_version" in *"$VERUS_VERSION"*) ;; *) echo "$verus_version"; echo "formal check: Verus $VERUS_VERSION is required" >&2; exit 2 ;; esac

cd "$R"
CARGO_TARGET_DIR="$F/kani-build" cargo kani --output-format terse -p parso-core --lib
CARGO_TARGET_DIR="$F/verus-build" cargo verus verify -p parso-core
CARGO_TARGET_DIR="$F/verus-build" cargo verus verify -p parso-format
