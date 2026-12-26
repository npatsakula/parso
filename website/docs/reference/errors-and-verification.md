---
sidebar_position: 2
title: Errors, Diagnostics & Verification
---

# Errors, Diagnostics & Verification

## One error type: `parso::Error`

Every reader in Parso—built-in formats, `#[derive(Scan)]`, `parser!`, and runtime `Handle`—returns the same pointer-wide `parso::Error`. Zero allocation happens on the happy path, and failure evidence is stored as structured data rather than formatted strings.

| `ErrorKind` | Holds | Example message |
|---|---|---|
| `Syntax` | `expected`, `found`, `contexts` | ``expected ',' or ']', found `}` while parsing `array` `` |
| `Eof` | `expected`, `open` | ``expected ']', found end of input inside element `a` `` |
| `Type` | `expected`, `found` | `expected a string, found a number` |
| `Range` | `value`, `target` | `70000 does not fit u16` |
| `Missing` | `field` | ``missing field `host` `` |
| `Unknown` | `what`, `name`, `nearest` | ``unknown field `hots`, perhaps `host` `` |
| `Duplicate` | `what`, `name`, `first` | ``key `a` given twice`` |
| `Limit` | `what`, `limit` | `nesting past the limit of 128` |
| `Io` | `kind`, `message` | Underlying `std::io::Error` kind & message |
| `Custom` | `message` | Error returned by user code (`validate`, `with`, etc.) |

Useful methods on `parso::Error`:
- `e.kind()` — match on `ErrorKind`.
- `e.span()` / `e.offset()` — exact byte span / offset.
- `e.path_text()` — dotted/indexed field path (e.g. `servers[1].port`).
- `e.line_col(bytes)` — 1-based line/column plus UTF-8 and UTF-16 column info.
- `e.render(bytes)` — draws a source snippet with labels and rule context.

`parso::Error` also implements `parso::Diagnostic` with stable codes, labels, and notes. Enable `features = ["ariadne"]` or `features = ["miette"]` for `parso::diagnostic::to_ariadne` and `to_miette`.

## Formal verification

Parso maintains same-source **Verus** proofs and **Kani** harnesses under `tools/formal/check.sh`. Neither prover is required for ordinary builds (`vstd` proof items erase during normal compilation).

What is currently proved (see full ledger in [`docs/verification.md`](https://github.com/npatsakula/parso/blob/master/docs/verification.md)):

- **SWAR byte scanning** (`scan::has_zero`, `member_marks`, `range_run_end`, `span_run_end`).
- **Automaton & UTF-8 certificates** (`ir::verify_automaton_tables`, `token_exec`, `walk_exec`, `scan_step_merged_exec` chunk-partition invariance, `bytes::verify_merged_cert`, `bytes::verify_utf8_byte_dfa_boundaries`, `re::verify_dfa_tables` + language equivalence lemmas).
- **LR(1) soundness** (`lr::verify_*` certificates + end-to-end accepting-trace soundness for **both** canonical tables and the merged tables returned by `Lr::compile`).
- **Safe IR execution & framing** (`ir_walk::verify_tables`, `run_u32` stack-depth safety and panic freedom, `walk_ir::verify_walk_ir`, `counted::varint`, `stream::buffered_*_step`).
- **Const language checks** (`Lang::has_bytes` and `Lang::shared` disjointness).

Trusted outside the proof boundary: `rustc`/LLVM, Kani/CBMC, Verus/Z3, allocation success, and the optional `parso-jit-cranelift` native backend.

To reproduce locally:

```sh
tools/formal/setup.sh
tools/formal/check.sh
```

## Differential testing & refusal pins

- **Format agreement:** Every format crate is tested against a mainstream reference implementation (`serde_json`, `quick-xml`, `rmp-serde`/`rmpv`, `ciborium`, `bson`, `toml`/`toml_edit`/`toml-test`, `der`/`x509-cert`, `prost`, `httparse`, `rnix`).
- **Expansion digests:** Snapshot hashes guard macro and derive codegen in `parso-macros`, `parso-keyed-derive`, and `parso-json-derive`.
- **Refusal pins:** `python3 tools/plan-lab/pins.py spans && python3 tools/plan-lab/pins.py builds` pin exact compile-fail diagnostics and spans under `tools/refusals/`.

## Benchmarks

Parso measures **instructions retired per input byte** (via `proc_pid_rusage`, insensitive to background load) alongside performance-core cycles using `tools/plan-lab`. Selected highlights from [`BENCHMARKS.md`](https://github.com/npatsakula/parso/blob/master/BENCHMARKS.md) *(Apple M4 Max, lower is better)*:

| Format / Task | Parso | Reference |
|---|---:|---:|
| JSON `twitter.json` typed | 10.87 | `serde_json` 9.90 |
| JSON `citm_catalog.json` typed | **12.71** | `serde_json` 13.70 |
| MsgPack `twitter` typed | **9.68** | `rmp-serde` 11.16 |
| CBOR `twitter` typed | **9.76** | `ciborium` 27.51 |
| BSON `twitter` typed | **11.84** | `bson` 18.55 |
| TOML `twitter.toml` typed | **70.30** | `toml` 87.27 |
| DER 123 root certs | **24.73** | `x509-cert` 35.29 |
| Nix (34,232 nixpkgs files, lossless) | **93.70** | `rnix` 267.74 |
| Access log (`derive(Scan)`) | **13.17** | `nom` 15.74 · `combine` 18.04 · `regex` 134.87 |
| CSV orders (`derive(Scan)`) | **28.73** | `csv` 34.74 |

*(Note: `BENCHMARKS.md` notes these baseline tables were captured at `c2ffd72`, prior to the `WalkIr` / cursor-fused semantic walk migration; check `BENCHMARKS.md` for measurement methodology and `ab.py` A/B instructions.)*
