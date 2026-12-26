# Benchmarks

How parso's speed is measured, what it is now, and how its results are held
to other crates. The dated lab diary that this file was until November 2026
(2026-10-29 to 2026-11-17, every experiment kept or not) is in git history:
`git log -p -- BENCHMARKS.md`, last full version at `c2ffd72`.

## How to measure

### Instructions, not wall clock

The machine the figures come from (Apple M4 Max) usually has other work on
it. Wall-clock MB/s then moves by up to three times between runs, and the
scheduler sometimes puts a run on an efficiency core, where the ratio between
two readers is not what it is on a performance core. So a comparison is made
in **instructions retired per input byte**, which other load does not move,
with **cycles per byte** beside it, counted only from passes that ran wholly
on a performance core.

`typed` and `handle` print these under `LAB_INS=1`; `toml`, `der`,
`protobuf`, `http`, `nix`, `records` and `accel` always do, and `tree` prints
MB/s alone. A row gives the least instructions a byte over the passes, the least cycles a byte over the
passes that stayed on a performance core, and how many passes those were
(`9/9`). A row marked `E` had no such pass; its cycles are an efficiency
core's and are not compared. No `sudo` is needed: the counts come from
`proc_pid_rusage`. Instructions repeat to four digits; performance-core cycles
vary by about 3%, so a cycle change inside that is noise.

```text
LAB_INS=1 ./target/release/typed tools/plan-lab/corpora 9
```

### Comparing two revisions: `ab.py`

`tools/plan-lab/ab.py BASE HEAD` builds one lab binary from two revisions
(`.` is the working tree) and compares them row by row. One build is one
function order, and the order alone moves a row by several percent, so each
side is built `--layouts K` times (the default order and K−1 shuffled ones,
linked with `-order_file`). All 2K binaries run in shuffled alternation for
`--rounds R`, each `--passes P` times. A side's figure for a row is the
median over its layouts of each layout's median over rounds.

```text
LAB_INS=1 python3 tools/plan-lab/ab.py HEAD~1 . --bin typed --docs 'twitter|canada' --stages scan,typed
```

The columns are the two figures, `median` (HEAD against BASE, in percent),
`best` (best layout against best layout) and `spread`, how far BASE's own
layouts stand apart. Under `LAB_INS=1` the figure is instructions a byte, so
**a positive percentage means more instructions: slower**. Without it the
figure is MB/s and the sign reverses. A difference counts only where it is
larger than the spread.

Rules a change is held to:

- **Control rows.** Every comparison includes rows the change was not shaped
  on: the held-out documents (`*_held_out_rows` in `src/bin/typed.rs`, which
  read the documents of the corpus no struct was written for), and the rows
  of a format the change did not touch, which show what a rebuild alone moves.
- A performance change is kept only if no row, held-out ones included, is
  slower by more than the spread. A gain shaped on the lab's documents that
  loses on others is not kept: the engine serves any grammar, not the corpus.
- Screen on a few mixed documents first (`--docs`, `--stages`); a full run
  over every document takes about an hour. Do not edit the tree while `ab.py`
  builds `.`.

`floor.py` measures the noise floor (function order, input alignment,
environment size) with nothing changed; `screen.py` builds one format's
lexer under each forced `#[plan(states = N)]` and compares them with the
same method.

### The documents

`tools/plan-lab/fetch-corpora.sh` downloads the documents in `corpora.txt`
and checks their SHA-256: fourteen JSON documents (simdjson's and
nativejson-benchmark's) and eight XML documents (roxmltree's and
quick-xml's). Nothing is vendored. The MessagePack, CBOR, BSON and TOML
documents are the JSON corpus transcoded in memory, plus this workspace's
`Cargo.lock` for TOML. DER reads the system's root certificates
(`/etc/ssl/cert.pem`, ten times over). Protobuf and HTTP documents are
generated from a fixed seed. Nix reads nixpkgs 24.05 (34,232 files),
unpacked by hand under `corpora/nix`.

### The binaries

| binary | what it compares |
|---|---|
| `typed` | JSON, XML, MessagePack, CBOR, BSON: scan, walk, typed read, DOM, write, beside serde_json, quick-xml, rmp-serde, ciborium, bson |
| `tree` | JSON's `ast;` tree (one pass and folded from a tape) beside parso-json's DOM and `serde_json::Value` (MB/s) |
| `toml` | TOML scan, tree, typed, DOM and write beside the `toml` crate |
| `der` | certificates as a tree and as `x509::Certificate`, beside `der` and `x509-cert` |
| `protobuf` | three generated messages read and written, beside `prost` |
| `http` | HTTP/1 heads under the three profiles, beside `httparse` |
| `nix` | nixpkgs: verdicts, tokens, tape, typed tree, lossless tree, beside `rnix` |
| `records` | `derive(Scan)` lines beside `regex`, `nom`, `combine`, `split_once`, `csv` |
| `handle` | a run-time `Handle`: what building it costs, stage by stage, and its speed beside the emitted parser |
| `accel` | a handle's lexer and walk: interpreted, compiled by Cranelift, and emitted |

`counters` (PMU events per token, `sudo`), `profile` (what each document is
made of), `numstr` and `floatparts` (number and string conversion costs), and
`digest` (a hash of every reader's output, to show two builds read alike) are
diagnostics. The criterion benches in `benches/` and `parsers/json/parser/benches/`
are built by `cargo bench --no-run` to keep them compiling; the figures
below come from the lab.

## Current figures

> Note: the table below was captured on 2026-11-19 at `c2ffd72`, before the
> `grammar-walks` structured `WalkIr` / cursor-fused semantic walk changes
> (which replaced XML's hand-written `Events` walk and migrated all format
> parsers onto the generated structured walk).

Taken on 2026-11-19 at `c2ffd72` with the commands above, 9 passes (5 for
`handle` and `accel`, 3 for `nix`), on a machine with other work on it.
Instructions a byte; lower is better. Cycles are given where a comparison
of speed needs them.

### JSON (`typed`)

`typed` reads a struct that takes part of the document, as an application
would; `walk` passes over every value; `scan` is the tokens alone.

| document | scan | walk | typed | serde_json typed | write `Value` | serde_json write |
|---|---:|---:|---:|---:|---:|---:|
| twitter.json | 6.85 | 8.50 | 10.87 | 9.90 | 9.57 | 10.99 |
| citm_catalog.json | 8.46 | 10.10 | 12.71 | 13.70 | 14.04 | 15.93 |
| canada.json | 10.66 | 14.26 | 39.62 | 33.38 | 5.89 | 15.16 |
| numbers.json | 9.76 | 11.63 | 27.13 | 22.87 | 6.30 | 20.43 |
| mesh.json | 13.60 | 16.87 | 31.49 | 28.68 | 10.75 | 23.81 |
| github_events.json | 5.93 | 7.32 | 9.26 | 9.13 | 8.93 | 10.81 |
| random.json | 10.11 | 13.46 | 27.27 | 24.98 | 15.42 | 15.05 |

The typed read is within 10% of serde_json's on documents of text (ahead on
citm_catalog) and up to 19% behind on documents of floats (canada, numbers).
`numstr` and `floatparts` split out what the number conversion costs. On held-out documents the DOM
(`parso_json::Value`) reads in about half of `serde_json::Value`'s
instructions (apache_builds 17.4 against 35.3, gsoc-2018 7.5 against 11.1).
Writing a `serde_json::Value` through parso's serde serializer
(`Json::to_string`) is the slow path: 107.7 against 15.2 on canada, where
each float is formatted through an allocated `String`.

`tree` (MB/s, wall clock, so only the ratios are meaningful): the one-pass
`ast;` tree reads at 1.2 to 2.5 times the speed of `serde_json::Value` on
seven documents, and the generic boxed tree at 0.2 to 0.7 times.

### XML (`typed`)

`events` is the event walk; `typed` a derived struct by `parso_xml::read`;
`grammar` the whole document validated by the LR grammar; quick-xml's rows
are its event reader and its serde deserializer into the same struct.

| document | scan | events | typed | grammar | quick-xml events | quick-xml serde |
|---|---:|---:|---:|---:|---:|---:|
| rpm_primary.xml | 15.06 | 35.07 | 35.65 | 177.56 | 10.87 | 27.90 |
| rpm_other.xml | 9.97 | 24.99 | 34.29 | 95.27 | 5.87 | 46.86 |
| sample_rss.xml | 7.06 | 13.27 | 17.59 | 70.13 | 5.71 | 23.98 |
| large.plist | 16.14 | 31.34 | 48.17 | 190.54 | 15.95 | 65.32 |
| gigantic.svg | 1.94 | 3.52 | 4.15 | 7.06 | 0.72 | 21.51 |

quick-xml's event reader takes two to five times fewer instructions than
parso's events, which check end-tag names, repeated attributes, references
and the nesting limit as they go (`parsers/xml/parser/src/checks.rs`). A typed
read is ahead of quick-xml's serde on all five but `rpm_primary.xml`.

### Binary formats (`typed`)

| document | scan | walk | typed | reference typed | write | reference write |
|---|---:|---:|---:|---:|---:|---:|
| twitter.msgpack | 5.89 | 6.61 | 9.68 | 11.16 (rmp-serde) | 3.46 | 5.31 |
| citm_catalog.msgpack | 18.57 | 21.66 | 26.22 | 21.23 | 10.55 | 20.18 |
| canada.msgpack | 14.81 | 17.27 | 35.06 | 29.17 | 5.74 | 12.19 |
| twitter.cbor | 5.89 | 6.70 | 9.76 | 27.51 (ciborium) | 3.65 | 4.28 |
| citm_catalog.cbor | 18.58 | 21.72 | 27.57 | 48.08 | 11.78 | 13.36 |
| twitter.bson | 6.97 | 7.58 | 11.84 | 18.55 (bson) | 6.17 | 6.09 |
| citm_catalog.bson | 25.89 | 30.70 | 38.18 | 40.11 | 16.20 | 21.80 |
| canada.bson | 26.18 | 30.05 | 43.89 | 49.28 | 12.83 | 33.97 |

| | typed | reference typed | write | reference write |
|---|---:|---:|---:|---:|
| TOML, Cargo.lock | 85.21 | 86.48 (toml) | 23.70 | 31.27 |
| TOML, twitter.toml | 70.30 | 87.27 | 18.05 | 37.97 |
| TOML, canada.toml | 127.39 | 138.30 | 67.99 | 55.16 |
| DER, 123 root certificates | 24.73 | 35.29 (x509-cert) | 14.43 | 29.89 |
| protobuf, events | 55.62 | 52.60 (prost) | 8.48 | 15.52 |
| protobuf, series | 9.96 | 9.11 | 6.55 | 9.92 |
| protobuf, tree | 68.75 | 53.33 | 13.80 | 41.11 |

### HTTP heads (`http`)

| document | tokens | head (strict) | lenient | httparse |
|---|---:|---:|---:|---:|
| browser, 879 B a head | 5.28 | 12.01 | 17.33 | 3.85 |
| api, 142 B | 8.32 | 20.78 | 27.87 | 9.29 |
| responses, 311 B | 7.58 | 19.28 | 26.80 | 6.78 |

`httparse` passes sixteen bytes at a time with NEON where parso's lexer
passes a header value a byte at a time; a head is two to three times its
instructions.

### Nix (`nix`)

All 34,232 files of nixpkgs 24.05 are accepted by both parso-nix and rnix,
and every lossless tree prints back byte for byte.

| | instructions a byte |
|---|---:|
| tokens | 15.14 |
| LR walk to a tape | 11.98 |
| typed tree, with spans | 73.61 |
| typed tree, no spans (`parse_as::<()>`) | 68.69 |
| lossless tree | 93.70 |
| rnix | 267.74 |

### Records (`records`)

Instructions a byte for a `derive(Scan)` record against the same fields read
other ways: an access log, 13.17 (by `split_once` by hand 16.80, nom 15.74,
combine 18.04, regex captures 134.87); a CSV of orders, 28.73 (the `csv`
crate's byte records 34.74).

### Parsers built at run time (`handle`, `accel`)

Building a `Handle` from a description, millions of instructions: JSON 43,
TOML 819, Nix 874. For JSON and TOML nearly all of it is the lexer's
construction checks and automata; for Nix the LR certificate and tables are
690 of the 874.

A handle's parse, instructions a byte: interpreted, compiled with Cranelift
(`parso::jit`), and the code `parser!` emits for the same description.

| document | lex | Cranelift lex | emitted lex | parse | Cranelift parse | emitted parse |
|---|---:|---:|---:|---:|---:|---:|
| twitter.json | 13.94 | 5.33 | 6.85 | 29.77 | 17.36 | 11.98 |
| canada.json | 22.99 | 7.40 | 10.66 | 58.92 | 35.48 | 21.52 |
| citm_catalog.json | 13.36 | 4.47 | 8.46 | 28.52 | 15.85 | 13.44 |
| nixpkgs | 25.84 | 13.13 | 15.09 | 67.93 | 46.46 | 22.94 |

The emitted parse is the tokens and the LR walk to a tape, with no tree; the
handle's parse, interpreted or compiled, also folds a tree of named nodes,
which is 8.9 instructions a byte of twitter.json and 25.7 of nixpkgs.

## Agreement and differential tests

Speed figures mean little if the readers disagree, so every reader is held to
an independent implementation under `cargo test`:

- **Format crates.** Each format's tests compare its reads and writes with a
  reference crate on generated documents and on damaged ones: parso-json with
  serde_json, parso-xml with quick-xml, parso-msgpack with rmp-serde and rmpv,
  parso-cbor with ciborium, parso-bson with bson, parso-toml with toml,
  toml_edit and the toml-test suite, parso-der with der and x509-cert,
  parso-protobuf with prost, parso-http with httparse, parso-nix with rnix.
  `parso-facade-check` runs one type through every map format and its serde
  crate (`tests/matrix.rs`, `tests/record.rs`).
- **The engine.** The root crate's tests hold each emitted lexer to its IR
  (`tests/macros.rs`), the LR tables to a reference LR parser on random
  grammars (`tests/direct_lr.rs`), and every reader a grammar emits (`skip`,
  `steps`, the tree) to the tables (`tests/steps.rs`, `tests/ast.rs`).
- **Real documents.** The lab's `jsonagree` and `xmlagree` read the corpus
  through every reader and against serde_json and quick-xml; `der`,
  `protobuf`, `http`, `toml` and `nix` check that both sides read each
  document alike before they time anything.
