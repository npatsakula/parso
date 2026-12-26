# parso

Most production parsers are still written by hand because existing tools make you pick two out of three: easy to write, fast, and safe. Parso is a Rust parsing framework built around one checked engine—powering compile-time grammar macros, runtime JIT-compiled grammars, structured log scanning, and ten typed data formats.

*Pre-alpha. APIs are still moving.*

## One grammar, zero boilerplate

Write the tokens and rules once. Parso checks that the lexer is reversible and the grammar is unambiguous LR(1), then generates the parser, typed AST, spans, error recovery, and a byte-exact lossless tree.

```rust
parso::parser! {
    calc {
        ws  = [' ' '\n'];
        Num = ['0'..='9']+;
        start expr;
        rule expr {
            left { expr "+" expr = "add", expr "-" expr = "sub" }
            left { expr "*" expr = "mul" }
            Num          = "num",
            "(" expr ")" = "paren",
        }
    }
}

use calc::{Expr, ExprKind};

fn eval(e: &Expr<'_>) -> i64 {
    match &e.kind {
        ExprKind::Add(a, b) => eval(a) + eval(b),
        ExprKind::Sub(a, b) => eval(a) - eval(b),
        ExprKind::Mul(a, b) => eval(a) * eval(b),
        ExprKind::Num(text) => text.parse().unwrap(),
        ExprKind::Paren(inner) => eval(inner),
    }
}

let tree = calc::parse("2 * (3 + 4) - 1").unwrap();
assert_eq!(eval(&tree), 13);
assert_eq!(tree.span().range(), 0..15);
```

Drop `left { … }` and it refuses to compile, printing an input that has two parses. Call `calc::lossless(input)` when you need every space and comment preserved byte for byte, or add `no_ast; semantics;` / `steps;` when you don't want a tree at all.

## Why Parso

- **Caught when the parser is built, not in production.** Reversible DFA lexers, LR(1) ambiguity proofs with counterexample inputs, compile-time overlap checks on `#[derive(Scan)]` log patterns, and disjointness checks on `#[parso(untagged)]` enums.
- **Fast without hand-writing a parser.** Generates structured walks (`WalkIr`) and direct-coded LR(1) over zero-copy slices, with no intermediate AST or tape unless you ask for one. Competitive with mainstream crates across formats—see [`BENCHMARKS.md`](BENCHMARKS.md).
- **Built for untrusted input.** Heap-backed stacks and default nesting caps (`nesting 512` in `parser!`, `Limits::depth` in every format) stop stack-overflow DoS. Every layer returns the same pointer-wide `parso::Error` with structured `ErrorKind`, field paths, spans, and `ariadne`/`miette` rendering.
- **Alive at runtime.** The same `.parso` text builds a runtime `Handle` with bounded compilation work, introspection, dynamic extension, and optional Cranelift JIT (`aarch64` and `x86_64` on Linux and macOS; falls back cleanly to the verified interpreter elsewhere).
- **Small trust boundary.** `#![forbid(unsafe_code)]` everywhere outside optional `parso-jit-cranelift`. Core byte scanners, DFA/UTF-8 certificates, canonical and merged LR(1) soundness, `ir_walk` stack safety, and `WalkIr` validation are proved with Verus and Kani ([`docs/verification.md`](docs/verification.md)), and every format is differentially tested against a reference crate.

## Using Parso

Enable only the layer you need in `Cargo.toml`:

```toml
# Custom grammars (`parser!`, `lexer!`, `grammar!`) and log records (`#[derive(Scan, Print)]`)
parso = { version = "0.1", features = ["macros"] }

# Built-in formats (each includes its own derives; no `macros` needed)
parso = { version = "0.1", features = ["json", "toml", "msgpack"] }
```

### Built-in formats

Each feature re-exports its crate as `parso::<format>` (or depend on the crate directly). See each format's README for what it supports, refuses, and tests against.

| Feature | Format | Highlights |
|---|---|---|
| `json` | [`json`](parsers/json/README.md) | `ReadJson`/`WriteJson`, JSONC, NDJSON `lines`, JSON Pointer `at` |
| `xml` | [`xml`](parsers/xml/README.md) | Events, DOM, streaming, format-isolated `#[xml(...)]` attributes |
| `toml` | [`toml`](parsers/toml/README.md) | Byte-preserving `Editor`, env `Overlay` with source provenance |
| `msgpack` | [`msgpack`](parsers/msgpack/README.md) | Extensions, timestamps, streaming `Buffered` framing |
| `cbor` | [`cbor`](parsers/cbor/README.md) | Deterministic encoding (RFC 8949 §4.2.1), indefinite containers |
| `bson` | [`bson`](parsers/bson/README.md) | `doc!`, projection, optional `bson-extjson` Extended JSON |
| `der` | [`der`](parsers/der/README.md) | ASN.1 DER, X.509 certificates, and PEM |
| `protobuf` | [`protobuf`](parsers/protobuf/README.md) | Wire format and `include_proto!` schema derives |
| `http` | [`http`](parsers/http/README.md) | RFC 9112 heads, `Compatible`/`Lenient` profiles, `HeadLimits`, `Chunked` |
| `nix` | [`nix`](parsers/nix/README.md) | Full nixpkgs 24.05 support, typed AST, byte-exact lossless CST |

Other layers in the same crate:

- **Structured logs & CSV (`parso::record`)** — `#[derive(Scan, Print)]` for zero-copy, compile-time-checked log lines and typed CSV, with multi-core splitting via `Records::split` ([`examples/logs.rs`](examples/logs.rs)).
- **Runtime grammars & CLI (`parso::dsl`, `tools/cli`)** — `Handle::build`, `Handle::extend`, optional `features = ["jit"]` for Cranelift compilation, and the `parso` CLI for checking/inspecting `.parso` files ([`examples/to_jsonl.rs`](examples/to_jsonl.rs)).

For faster proc-macro expansion in dev builds (and rust-analyzer), add to your workspace `Cargo.toml`:

```toml
[profile.dev.build-override]
opt-level = 2
```

## Documentation

The full guide site (built with Docusaurus) lives in [`website/`](website/README.md):

```sh
npm --prefix website start
```

Direct in-repo docs:

- **Guides:** [`docs/dsl.md`](docs/dsl.md) · [`docs/derive.md`](docs/derive.md) · [`docs/runtime.md`](docs/runtime.md) · [`docs/errors.md`](docs/errors.md) · [`docs/streaming.md`](docs/streaming.md)
- **Internals & verification:** [`docs/readers.md`](docs/readers.md) · [`docs/counted.md`](docs/counted.md) · [`docs/ir.md`](docs/ir.md) · [`docs/verification.md`](docs/verification.md) · [`BENCHMARKS.md`](BENCHMARKS.md)
- **Runnable examples:** [`examples/calc.rs`](examples/calc.rs) · [`examples/logs.rs`](examples/logs.rs) · [`examples/to_jsonl.rs`](examples/to_jsonl.rs)
