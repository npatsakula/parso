#!/usr/bin/env python3
"""Two revisions of the tree against each other, with the link layout taken out.

One build of one source is one function order, and a function order moves a row by
several percent with no line of it changed (`floor.py` measures how far). So each
side is built K times, the default order and K-1 shuffled ones, all 2K binaries run
in alternation, and a side's figure for a row is the median over its layouts of each
layout's median over rounds. What a difference has to exceed is `spread`: how far
the base's own layouts stand apart.

usage: ab.py BASE HEAD [--bin typed] [--layouts 4] [--rounds 3] [--passes 15]
             [--docs REGEX] [--stages a,b] [--lab-from REV] [--column 2]

BASE and HEAD are git revisions; `.` is the working tree as it stands. A revision is
checked out as a git worktree under target/plan-lab/ab/ and built there, so nothing
here touches the working tree; the checkout is removed at the end and its build
directory kept, so the next comparison against it only links. `--lab-from REV` builds both sides with that revision's
`parso-plan-lab`, for when the rows wanted were added to the lab after BASE; it only
works while that lab still compiles against BASE's libraries.

The binary is run as `BIN CORPORA PASSES` and must print `document stage MB/s` rows,
which `typed` and `tree` do; `--column -1` takes the figure from a row's last field,
for `protobuf` and `http`, which read their own documents.
"""
import argparse, collections, os, random, re, shutil, statistics, subprocess, sys

ROOT = os.path.dirname(os.path.dirname(os.path.dirname(os.path.abspath(__file__))))
OUT = os.path.join(ROOT, "target", "plan-lab", "ab")
LAB = os.path.join("tools", "plan-lab")
CORPORA = os.path.join(ROOT, LAB, "corpora")


def sh(*args, cwd=ROOT, env=None):
    r = subprocess.run(args, cwd=cwd, env=env, capture_output=True, text=True)
    if r.returncode:
        sys.exit(f"{' '.join(args)}\n{r.stderr[-3000:]}")
    return r.stdout


def source_of(rev, lab_from):
    """The directory to build `rev` in, and the name its binaries go by."""
    if rev == ".":
        if lab_from:
            sys.exit("--lab-from replaces the lab of a checked-out revision, not of the working tree")
        return ROOT, "worktree"
    name = sh("git", "rev-parse", "--short", rev).strip()
    tree = os.path.join(OUT, "src-" + name)
    if os.path.isdir(tree):
        sh("git", "worktree", "remove", "--force", tree)
    sh("git", "worktree", "add", "--detach", tree, rev)
    if lab_from:
        shutil.rmtree(os.path.join(tree, LAB))
        sh("git", f"--work-tree={tree}", "checkout", lab_from, "--", LAB)
        # That checkout went through the main index; put it back as it was.
        sh("git", "reset", "-q", "--", LAB)
    return tree, name


def build(tree, name, binary, layouts):
    env = dict(os.environ)
    if tree != ROOT:
        env["CARGO_TARGET_DIR"] = os.path.join(OUT, "target-" + name)
    rel = os.path.join(env.get("CARGO_TARGET_DIR", os.path.join(ROOT, "target")), "release")
    sh("cargo", "build", "-q", "--release", "-p", "parso-plan-lab", "--bin", binary, cwd=tree, env=env)
    bins = [os.path.join(OUT, f"{binary}-{name}.0")]
    shutil.copy(os.path.join(rel, binary), bins[0])
    nm = sh("nm", "-U", bins[0])
    syms = [f[2] for f in (l.split() for l in nm.splitlines()) if len(f) == 3 and f[1] in "tT"]
    for k in range(1, layouts):
        random.seed(k)
        order = syms[:]
        random.shuffle(order)
        path = os.path.join(OUT, f"order-{binary}-{name}-{k}.txt")
        open(path, "w").write("\n".join(order) + "\n")
        sh("cargo", "rustc", "-q", "-p", "parso-plan-lab", "--release", "--bin", binary, "--",
           "-C", f"link-arg=-Wl,-order_file,{path}", cwd=tree, env=env)
        bins.append(os.path.join(OUT, f"{binary}-{name}.{k}"))
        shutil.copy(os.path.join(rel, binary), bins[-1])
    # Leave the default order behind, for whoever builds next.
    sh("cargo", "build", "-q", "--release", "-p", "parso-plan-lab", "--bin", binary, cwd=tree, env=env)
    return bins


def rows(binary, passes, column):
    out = subprocess.run([binary, CORPORA, str(passes)], capture_output=True, text=True, check=True).stdout
    got = {}
    for line in out.splitlines():
        f = line.split()
        if len(f) >= 3 and f[0] != "document":
            try:
                got[(f[0], f[1])] = float(f[column])
            except ValueError:
                pass
    return got


def main():
    p = argparse.ArgumentParser(description=__doc__, formatter_class=argparse.RawDescriptionHelpFormatter)
    p.add_argument("base")
    p.add_argument("head")
    p.add_argument("--bin", default="typed")
    p.add_argument("--layouts", type=int, default=4)
    p.add_argument("--rounds", type=int, default=3)
    p.add_argument("--passes", type=int, default=15)
    p.add_argument("--docs", default="")
    p.add_argument("--stages", default="")
    p.add_argument("--lab-from")
    # Where MB/s is in a row: the third field of `typed`'s and `tree`'s,
    # the last of `protobuf`'s and `http`'s, which say instructions and
    # cycles before it.
    p.add_argument("--column", type=int, default=2)
    o = p.parse_args()
    os.makedirs(OUT, exist_ok=True)
    sides = []
    for rev in (o.base, o.head):
        tree, name = source_of(rev, o.lab_from)
        try:
            sides.append((name, build(tree, name, o.bin, o.layouts)))
        finally:
            if tree != ROOT:
                subprocess.run(["git", "worktree", "remove", "--force", tree], cwd=ROOT, capture_output=True)
        print("built", name, file=sys.stderr, flush=True)
    seen = collections.defaultdict(lambda: collections.defaultdict(list))
    jobs = [(s, k, b) for s, (_, bins) in enumerate(sides) for k, b in enumerate(bins)]
    for r in range(o.rounds):
        random.seed(9000 + r)
        random.shuffle(jobs)
        for s, k, b in jobs:
            for row, v in rows(b, o.passes, o.column).items():
                seen[row][(s, k)].append(v)
    stages = [s for s in o.stages.split(",") if s]
    (a, _), (b, _) = sides
    print(f"{'document':28}{'stage':14}{a:>9}{b:>9}{'median':>8}{'best':>8}{'spread':>8}")
    for (doc, stage), by in seen.items():
        if (o.docs and not re.search(o.docs, doc)) or (stages and stage not in stages):
            continue
        per = [[statistics.median(by[(s, k)]) for k in range(o.layouts) if (s, k) in by] for s in (0, 1)]
        if not per[0] or not per[1]:
            continue
        ma, mb = statistics.median(per[0]), statistics.median(per[1])
        if os.environ.get("LAB_INS"):
            best = (min(per[1]) / min(per[0]) - 1) * 100
            print(f"{doc:28}{stage:14}{ma:9.2f}{mb:9.2f}{(mb / ma - 1) * 100:+7.1f}%"
                  f"{best:+7.1f}%{(max(per[0]) / min(per[0]) - 1) * 100:7.1f}%")
        else:
            print(f"{doc:28}{stage:14}{ma:9.0f}{mb:9.0f}{(mb / ma - 1) * 100:+7.1f}%"
                  f"{(max(per[1]) / max(per[0]) - 1) * 100:+7.1f}%{(max(per[0]) / min(per[0]) - 1) * 100:7.1f}%")


if __name__ == "__main__":
    main()
