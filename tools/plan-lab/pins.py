#!/usr/bin/env python3
"""The pin of the macros that no test in a crate can hold.

  pins.py spans [--bless]   what the macros say of the programs they refuse
                            (tools/refusals/examples/refuse_*.rs) and where:
                            message, line and columns, as rustc reports them.

It is held to tools/plan-lab/pins/spans.txt. `--bless` writes the file; a run
without it exits 1 where the two differ and says how.
"""
import json
import os
import subprocess
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
PINS = os.path.join(ROOT, "tools", "plan-lab", "pins")
TARGET = os.path.join(ROOT, "target", "pins")


def cargo(args):
    env = dict(os.environ, CARGO_TARGET_DIR=os.path.join(TARGET, "spans"))
    return subprocess.run(["cargo", *args], cwd=ROOT, env=env, capture_output=True, text=True)


def spans():
    run = cargo(["check", "-q", "--manifest-path", "tools/refusals/Cargo.toml", "--examples",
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


def main():
    if len(sys.argv) < 2 or sys.argv[1] != "spans":
        sys.exit(__doc__)
    which = sys.argv[1]
    seen = spans()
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
