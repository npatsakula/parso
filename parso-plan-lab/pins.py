#!/usr/bin/env python3
"""Two pins of the macros that no test in a crate can hold.

  pins.py spans [--bless]   what the macros say of the programs they refuse
                            (parso-refusals/examples/refuse_*.rs) and where:
                            message, line and columns, as rustc reports them.
  pins.py dumps [--bless]   what PARSO_DUMP=1 prints as each format's crate is
                            built: its plans and its expansion, a digest a crate.

Each is held to a file in parso-plan-lab/pins/. `--bless` writes the file; a
run without it exits 1 where the two differ and says how. The full text of
what was seen is left in target/pins/ to be read or diffed.
"""
import hashlib
import json
import os
import subprocess
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
PINS = os.path.join(ROOT, "parso-plan-lab", "pins")
TARGET = os.path.join(ROOT, "target", "pins")
FORMATS = ["json", "xml", "toml", "msgpack", "cbor", "bson", "der", "protobuf", "http", "nix"]


def cargo(args, env=None, target="spans"):
    # A target directory each: the two build under different flags.
    env = dict(os.environ, CARGO_TARGET_DIR=os.path.join(TARGET, target), **(env or {}))
    return subprocess.run(["cargo", *args], cwd=ROOT, env=env, capture_output=True, text=True)


def spans():
    run = cargo(["check", "-q", "--manifest-path", "parso-refusals/Cargo.toml", "--examples",
                 "--keep-going", "--message-format=json"])
    seen = set()
    for line in run.stdout.splitlines():
        try:
            item = json.loads(line)
        except ValueError:
            continue
        message = item.get("message") or {}
        if item.get("reason") != "compiler-message" or message.get("level") != "error":
            continue
        for span in message.get("spans", []):
            if span.get("is_primary"):
                # A span inside a macro of the standard library's, as a
                # constant's `panic!`, is said where that macro was called.
                while "/library/" in span["file_name"] and span.get("expansion"):
                    span = span["expansion"]["span"]
                name = os.path.basename(span["file_name"])
                text = " ".join(message["message"].split())
                seen.add(f'{name}:{span["line_start"]}:{span["column_start"]}-{span["line_end"]}:{span["column_end"]} {text}')
    return "".join(line + "\n" for line in sorted(seen))


def dumps():
    out = []
    os.makedirs(os.path.join(TARGET, "dumps"), exist_ok=True)
    for name in FORMATS:
        crate = f"parso-{name}"
        cargo(["clean", "-q", "-p", crate], target="build")
        # Warnings off, so that what is left of stderr is the macros' own.
        run = cargo(["check", "-q", "-p", crate], env={"PARSO_DUMP": "1", "RUSTFLAGS": "-C target-cpu=native -A warnings"},
                    target="build")
        if run.returncode != 0:
            sys.exit(f"{crate} does not build:\n{run.stderr[-2000:]}")
        text = run.stderr
        with open(os.path.join(TARGET, "dumps", f"{name}.txt"), "w") as f:
            f.write(text)
        digest = hashlib.sha256(text.encode()).hexdigest()[:16]
        out.append(f"{crate} {len(text.splitlines())} lines {len(text)} bytes {digest}\n")
    return "".join(out)


def main():
    if len(sys.argv) < 2 or sys.argv[1] not in ("spans", "dumps"):
        sys.exit(__doc__)
    which = sys.argv[1]
    seen = spans() if which == "spans" else dumps()
    path = os.path.join(PINS, f"{which}.txt")
    if "--bless" in sys.argv:
        os.makedirs(PINS, exist_ok=True)
        with open(path, "w") as f:
            f.write(seen)
        print(f"{which}: {len(seen.splitlines())} lines written")
        return
    kept = open(path).read() if os.path.exists(path) else ""
    if seen == kept:
        print(f"{which}: {len(seen.splitlines())} lines, as pinned")
        return
    was, now = set(kept.splitlines()), set(seen.splitlines())
    for line in sorted(was - now):
        print(f"- {line}")
    for line in sorted(now - was):
        print(f"+ {line}")
    sys.exit(1)


if __name__ == "__main__":
    main()
