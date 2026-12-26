#!/bin/sh
# Downloads the real documents in corpora.txt into ./corpora and checks their
# hashes. They are data: nothing here executes them.
set -eu
cd "$(dirname "$0")"
grep -v '^#' corpora.txt | while read -r grammar file sha url; do
    mkdir -p "corpora/$grammar"
    out="corpora/$grammar/$file"
    [ -f "$out" ] || curl -fsSL --max-time 120 -o "$out" "$url"
    got=$(shasum -a 256 "$out" | cut -d' ' -f1)
    if [ "$got" != "$sha" ]; then
        echo "hash mismatch: $out" >&2
        rm -f "$out"
        exit 1
    fi
done
echo "corpora ready"
