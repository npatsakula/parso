#!/usr/bin/env python3
"""Rung 3's screen: one forced decision at a time against the default.

Each variant is built with `#[plan(...)]` patched into one format's lexer, then
relinked with K shuffled function orders, and all binaries are timed in shuffled
alternation. An effect is the ratio of medians over layouts, set against that
document's own spread across the default's layouts. The format left unpatched is
a negative control: its code did not change, so its rows show what a rebuild does
by itself. The counter binaries are built for `sudo` to run afterwards.

usage: screen.py [--layouts K] [--rounds R] [--passes P]   build and time
       screen.py --report                                  join timings and counters
env:   SCREEN_ONLY=a,b  only these variants, plus the default
       SCREEN_DIR=name  write under target/plan-lab/name
"""
import argparse, collections, json, os, random, shutil, statistics, subprocess, sys

ROOT = os.path.dirname(os.path.dirname(os.path.abspath(__file__)))
OUT = os.path.join(ROOT, "target", "plan-lab", os.environ.get("SCREEN_DIR", "screen"))
CORPORA = os.path.join(ROOT, "parso-plan-lab", "corpora")
LEXERS = {
    "json": ("parso-json/src/lib.rs", "    JsonToken {\n"),
    "xml": ("parso-xml/src/lib.rs", "    pub XmlLex {\n"),
}
BODY = [("body-dispatch", "dispatch"), ("body-head1", "head1"), ("body-head4", "head4")]
VARIANTS = [("default", None, "")]
VARIANTS += [(f"digits-{w}", "json", f"staged_run = {w}") for w in ["bytes", "head4"]]
VARIANTS += [(f"digits-site{i}-{w}", "json", f"staged_run({i}) = {w}") for i, w in [(0, "head4"), (1, "bytes"), (2, "bytes")]]
VARIANTS += [(f"{g}-arms-split", g, "single_byte_arms = split") for g in LEXERS]
# XML has no plain delimited body, so `#[plan]` refuses a body skip there.
VARIANTS += [(f"json-{n}", "json", f"body_skip = {v}") for n, v in BODY]
VARIANTS.append(("xml-run-table", "xml", "run_test = table"))
VARIANTS.append(("xml-dfa-needles", "xml", "dfa_skip = needles"))
VARIANTS.append(("xml-table-needles", "xml", "run_test = table, dfa_skip = needles"))
if os.environ.get("SCREEN_ONLY"):
    wanted = os.environ["SCREEN_ONLY"].split(",")
    VARIANTS = [v for v in VARIANTS if v[0] == "default" or v[0] in wanted]


def cargo(*args):
    subprocess.run(["cargo", *args], cwd=ROOT, check=True, stdout=subprocess.DEVNULL, stderr=subprocess.PIPE)


def patched(grammar, attr):
    """Context: the format's lexer source carries `attr`, restored on exit."""
    class P:
        def __enter__(self):
            if not grammar:
                return
            rel, line = LEXERS[grammar]
            self.path = os.path.join(ROOT, rel)
            self.orig = open(self.path).read()
            assert self.orig.count(line) == 1, rel
            open(self.path, "w").write(self.orig.replace(line, f"    #[plan({attr})]\n{line}"))

        def __exit__(self, *_):
            if grammar:
                open(self.path, "w").write(self.orig)
    return P()


def build_variant(name, grammar, attr, layouts):
    bins = []
    with patched(grammar, attr):
        cargo("build", "-q", "--release", "-p", "parso-plan-lab", "--bin", "floor", "--bin", "counters")
        rel = os.path.join(ROOT, "target", "release")
        shutil.copy(os.path.join(rel, "counters"), os.path.join(OUT, f"counters-{name}"))
        base = os.path.join(OUT, f"{name}.0")
        shutil.copy(os.path.join(rel, "floor"), base)
        bins.append(base)
        nm = subprocess.run(["nm", "-U", base], capture_output=True, text=True, check=True).stdout
        syms = [f[2] for f in (l.split() for l in nm.splitlines()) if len(f) == 3 and f[1] in "tT"]
        for k in range(1, layouts):
            random.seed(k)
            order = syms[:]
            random.shuffle(order)
            path = os.path.join(OUT, f"order-{name}-{k}.txt")
            open(path, "w").write("\n".join(order) + "\n")
            cargo("rustc", "-q", "-p", "parso-plan-lab", "--release", "--bin", "floor", "--", "-C", f"link-arg=-Wl,-order_file,{path}")
            dst = os.path.join(OUT, f"{name}.{k}")
            shutil.copy(os.path.join(rel, "floor"), dst)
            bins.append(dst)
    return bins


def run(binary, passes):
    out = subprocess.run([binary, CORPORA, "0", str(passes)], capture_output=True, text=True, check=True).stdout
    rows = {}
    for l in out.splitlines():
        g, n, s, t = l.split("\t")
        if t != "rejected":
            rows["|".join((g, n, s))] = float(t)
    return rows


def measure(o):
    os.makedirs(OUT, exist_ok=True)
    bins = {}
    try:
        for name, g, attr in VARIANTS:
            bins[name] = build_variant(name, g, attr, o.layouts)
            print("built", name, flush=True)
    finally:
        cargo("build", "-q", "--release", "-p", "parso-plan-lab")
    hashes = {n: subprocess.run(["shasum", b[0]], capture_output=True, text=True).stdout.split()[0] for n, b in bins.items()}
    same = [n for n in hashes if n != "default" and hashes[n] == hashes["default"]]
    if same:
        print("IDENTICAL TO DEFAULT, the force did nothing:", same, flush=True)
    per = {n: [collections.defaultdict(list) for _ in b] for n, b in bins.items()}
    jobs = [(n, i, b) for n, bs in bins.items() for i, b in enumerate(bs)]
    for r in range(o.rounds):
        random.seed(5000 + r)
        random.shuffle(jobs)
        for n, i, b in jobs:
            for k, t in run(b, o.passes).items():
                per[n][i][k].append(t)
        print("round", r, flush=True)
    json.dump({"per": per, "same": same}, open(os.path.join(OUT, "timings.json"), "w"))
    with open(os.path.join(OUT, "run-counters.sh"), "w") as f:
        f.write("#!/bin/zsh\n# Run with sudo. Writes counters-<variant>.txt beside the binaries.\n")
        for name, _, _ in VARIANTS:
            f.write(f"{OUT}/counters-{name} {CORPORA} > {OUT}/counters-{name}.txt\n")
        f.write("echo done\n")
    report()


def layout_medians(per, name, key):
    return [statistics.median(l[key]) for l in per[name] if key in l]


def counters_of(name):
    path = os.path.join(OUT, f"counters-{name}.txt")
    if not os.path.exists(path):
        return {}
    rows = {}
    for l in open(path):
        f = l.split()
        if len(f) == 9 and f[0] in LEXERS:
            rows["|".join(f[:3])] = dict(zip(["cy", "in", "ipc", "br", "cm", "im"], map(float, f[3:])))
    return rows


def report():
    per = json.load(open(os.path.join(OUT, "timings.json")))["per"]
    base_c = counters_of("default")
    for name, g, attr in VARIANTS[1:]:
        cs = counters_of(name)
        print(f"\n## {name}  [{attr}]\n")
        print(f"{'document':<40} {'surface':<10} {'effect':>7} {'floor':>6} {'inst':>7} {'miss/tok':>9} verdict")
        passed, control = [], []
        for key in sorted(per["default"][0]):
            gr, doc, surf = key.split("|")
            d, v = layout_medians(per, "default", key), layout_medians(per, name, key)
            effect = 100 * (statistics.median(v) / statistics.median(d) - 1)
            floor = 100 * (max(d) / min(d) - 1)
            if gr != g:
                control.append(abs(effect))
                continue
            di, vi = base_c.get(key), cs.get(key)
            inst = 100 * (vi["in"] / di["in"] - 1) if di and vi else None
            miss = (vi["cm"] + vi["im"]) - (di["cm"] + di["im"]) if di and vi else None
            over = abs(effect) > floor
            agree = None
            if inst is not None:
                agree = (effect < 0) == (inst < 0) and abs(inst) >= 0.5 or (effect < 0) == (miss < 0) and abs(miss) >= 0.005
            verdict = "SIGNAL" if over and agree else "timing only" if over and agree is None else "disagrees" if over else ""
            if verdict == "SIGNAL":
                passed.append(effect)
            print(f"{doc:<40} {surf:<10} {effect:+6.1f}% {floor:5.1f}% {'' if inst is None else f'{inst:+6.1f}%':>7} {'' if miss is None else f'{miss:+9.3f}'} {verdict}")
        if control:
            print(f"control ({len(control)} rows of the unpatched format): |effect| median {statistics.median(control):.1f}%, worst {max(control):.1f}%")
        print(f"signal rows: {len(passed)}" + (f", from {min(passed):+.1f}% to {max(passed):+.1f}%" if passed else ""))


if __name__ == "__main__":
    a = argparse.ArgumentParser()
    a.add_argument("--layouts", type=int, default=8)
    a.add_argument("--rounds", type=int, default=5)
    a.add_argument("--passes", type=int, default=31)
    a.add_argument("--report", action="store_true")
    o = a.parse_args()
    report() if o.report else measure(o)
