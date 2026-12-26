#!/usr/bin/env python3
"""The noise floor: how far timing moves when no source changes.

Relinks the same code with shuffled function order, then varies input alignment
and environment size on one binary, with each setting repeated in alternation.
Spread across settings means nothing unless it exceeds the wobble of repeats of
one setting, so both are printed.

usage: floor.py [--layouts K] [--rounds R] [--passes P]
"""
import argparse, collections, json, os, random, re, shutil, statistics, subprocess, sys

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
OUT = os.path.join(ROOT, "target", "plan-lab")
CORPORA = os.path.join(ROOT, "tools", "plan-lab", "corpora")
OFFSETS = [0, 1, 8, 16, 32, 48, 63, 2048]
ENV_SIZES = [0, 1000, 4097, 65000]


def build(order=None):
    cmd = ["cargo", "rustc", "-q", "-p", "parso-plan-lab", "--release", "--bin", "floor", "--"]
    if order:
        cmd += ["-C", f"link-arg=-Wl,-order_file,{order}"]
    subprocess.run(cmd, cwd=ROOT, check=True, stderr=subprocess.DEVNULL)
    return os.path.join(ROOT, "target", "release", "floor")


def text_symbols(binary):
    out = subprocess.run(["nm", "-U", binary], capture_output=True, text=True, check=True).stdout
    return [f[2] for f in (l.split() for l in out.splitlines()) if len(f) == 3 and f[1] in "tT"]


def address_of(binary, needle):
    out = subprocess.run(["nm", "-U", binary], capture_output=True, text=True, check=True).stdout
    return next((l.split()[0] for l in out.splitlines() if needle in l), None)


def run(binary, offset, passes, pad=0):
    env = dict(os.environ)
    if pad:
        env["LAB_PAD"] = "x" * pad
    out = subprocess.run([binary, CORPORA, str(offset), str(passes)], env=env, capture_output=True, text=True, check=True).stdout
    rows = {}
    for l in out.splitlines():
        g, n, s, t = l.split("\t")
        if t != "rejected":
            rows[(g, n, s)] = float(t)
    return rows


def spread(values):
    return 100 * (max(values) / min(values) - 1)


def report(title, per_setting):
    """per_setting: setting -> key -> [one median per round]"""
    keys = sorted({k for rows in per_setting.values() for k in rows})
    print(f"\n## {title}: {len(per_setting)} settings\n")
    print(f"{'document':<42} {'surface':<11} {'best µs':>9} {'worst µs':>9} {'spread':>7} {'repeat':>7}")
    summary = collections.defaultdict(list)
    for k in keys:
        meds = {s: statistics.median(r[k]) for s, r in per_setting.items() if k in r}
        vals = list(meds.values())
        rep = statistics.median(spread(r[k]) for r in per_setting.values() if k in r and len(r[k]) > 1) if any(len(r.get(k, [])) > 1 for r in per_setting.values()) else 0.0
        print(f"{k[0] + ' ' + k[1]:<42} {k[2]:<11} {min(vals):9.1f} {max(vals):9.1f} {spread(vals):6.1f}% {rep:6.1f}%")
        summary[(k[0], k[2])].append((spread(vals), rep))
    print()
    for (g, s), v in sorted(summary.items()):
        sp = sorted(x[0] for x in v)
        print(f"{g} {s}: spread median {statistics.median(sp):.1f}%, worst {sp[-1]:.1f}%; repeat median {statistics.median(x[1] for x in v):.1f}%")


def main():
    a = argparse.ArgumentParser()
    a.add_argument("--layouts", type=int, default=8)
    a.add_argument("--rounds", type=int, default=3)
    a.add_argument("--passes", type=int, default=51)
    o = a.parse_args()
    os.makedirs(OUT, exist_ok=True)

    base = os.path.join(OUT, "floor-0")
    shutil.copy(build(), base)
    syms = text_symbols(base)
    bins = [base]
    for k in range(1, o.layouts):
        random.seed(k)
        order = syms[:]
        random.shuffle(order)
        path = os.path.join(OUT, f"order-{k}.txt")
        with open(path, "w") as f:
            f.write("\n".join(order) + "\n")
        dst = os.path.join(OUT, f"floor-{k}")
        shutil.copy(build(path), dst)
        bins.append(dst)
    build()  # leave target/release/floor as the plain build
    needle = "structural_into"
    addrs = [address_of(b, needle) for b in bins]
    print(f"{len(syms)} text symbols; {needle} at {len(set(addrs))} distinct addresses of {len(bins)} layouts")
    if len(set(addrs)) < 2:
        sys.exit("relinking did not move the code: the layout row would be meaningless")

    results = {}
    def collect(name, settings):
        per = {s: collections.defaultdict(list) for s, _ in settings}
        for r in range(o.rounds):
            order = settings[:]
            random.seed(1000 + r)
            random.shuffle(order)
            for s, fn in order:
                for k, t in fn().items():
                    per[s][k].append(t)
        report(name, per)
        results[name] = {str(s): {"|".join(k): v for k, v in rows.items()} for s, rows in per.items()}

    collect("function order", [(b, (lambda b=b: run(b, 0, o.passes))) for b in map(os.path.basename, bins) for b in [os.path.join(OUT, b)]])
    collect("input alignment, one binary", [(f"offset {x}", (lambda x=x: run(base, x, o.passes))) for x in OFFSETS])
    collect("environment size, one binary", [(f"env {x}", (lambda x=x: run(base, 0, o.passes, x))) for x in ENV_SIZES])
    with open(os.path.join(OUT, "floor.json"), "w") as f:
        json.dump(results, f)


if __name__ == "__main__":
    main()
