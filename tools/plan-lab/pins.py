#!/usr/bin/env python3
"""The pin of the macros that no test in a crate can hold.

  pins.py spans [--bless]   what the macros say of the programs they refuse
                            (tools/refusals/examples/refuse_*.rs) and where:
                            message, line and columns, as rustc reports them
                            under `cargo check`.
  pins.py builds [--bless]  the same under `cargo build`, and only what check
                            cannot see: a refusal that is a constant's
                            panic in a generic `read` (E0080), which rustc
                            reports only where the read is monomorphized.

It is held to tools/plan-lab/pins/{spans,builds}.txt. `--bless` writes the
file; a run without it exits 1 where the two differ and says how.

The two never overlap: a refusal is either an expansion's error, which check
sees, or a constant's panic once a derive's generic fn is instantiated, which
only build does. A constant's panic that check does see (a `const _` item of a
derived type, as `children_meet`'s) is spans' and is left out of builds.
"""
import json
import os
import subprocess
import sys

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
PINS = os.path.join(ROOT, "tools", "plan-lab", "pins")
TARGET = os.path.join(ROOT, "target", "pins")


def cargo(args, which):
    env = dict(os.environ, CARGO_TARGET_DIR=os.path.join(TARGET, which))
    return subprocess.run(["cargo", *args], cwd=ROOT, env=env, capture_output=True, text=True)


def lines(run, which):
    """What rustc says of the examples: `file:line:col-line:col message`, a
    span inside a macro of the standard library's said where that macro was
    called. Under build, only the constant panics check cannot see."""
    seen = set()
    for line in run.stdout.splitlines():
        try:
            item = json.loads(line)
        except ValueError:
            continue
        message = item.get("message") or {}
        if item.get("reason") != "compiler-message" or message.get("level") != "error":
            continue
        code = (message.get("code") or {}).get("code")
        if which == "builds" and code != "E0080":
            continue
        for span in message.get("spans", []):
            if span.get("is_primary"):
                while span.get("expansion") and ("/library/" in span["file_name"] or "/examples/" not in span["file_name"]):
                    nxt = span["expansion"]["span"]
                    if nxt["file_name"] == span["file_name"] and nxt["line_start"] == span["line_start"]:
                        break
                    span = nxt
                name = os.path.basename(span["file_name"])
                text = " ".join(message["message"].split())
                seen.add(f'{name}:{span["line_start"]}:{span["column_start"]}-{span["line_end"]}:{span["column_end"]} {text}')
    return "".join(line + "\n" for line in sorted(seen))


def spans():
    run = cargo(["check", "-q", "--manifest-path", "tools/refusals/Cargo.toml", "--examples",
                 "--keep-going", "--message-format=json"], "spans")
    return lines(run, "spans")


def builds():
    run = cargo(["build", "-q", "--manifest-path", "tools/refusals/Cargo.toml", "--examples",
                 "--keep-going", "--message-format=json"], "builds")
    return lines(run, "builds")


def main():
    if len(sys.argv) < 2 or sys.argv[1] not in ("spans", "builds"):
        sys.exit(__doc__)
    which = sys.argv[1]
    seen = {"spans": spans, "builds": builds}[which]()
    if which == "builds":
        # A constant's panic check sees too is spans' already.
        kept_spans = os.path.join(PINS, "spans.txt")
        if os.path.exists(kept_spans):
            seen = "".join(line + "\n" for line in seen.splitlines() if line + "\n" not in open(kept_spans).read())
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
