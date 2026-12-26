---
sidebar_position: 1
title: What is Parso?
---

# What is Parso?

Most backend and systems software spends a surprising amount of time parsing structured data: configuration files, wire protocols, HTTP headers, access logs, query languages, and user-uploaded records. Yet teams still fall back to hand-written parsers—because existing parser tools usually make you sacrifice at least one of three properties:

1. **Easy to write & safe** — low ceremony, with ambiguity and grammar bugs caught before deployment.
2. **Fast** — close enough to hand-written code that you don't rewrite it under load.
3. **Alive at runtime** — able to compile, check, inspect, and execute user-provided grammars while the program is running.

**Parso** is a pre-alpha Rust parsing framework built to deliver all three on top of a single checked engine.

## Three goals

### 1. Catch mistakes when the parser is built

In Parso, every lexer and grammar—whether written in a Rust macro or loaded from a `.parso` string at runtime—is **checked as it is built**:

- Tokens that match the same text, collide with whitespace, or can merge across a separator are refused with a concrete example.
- Grammars that are ambiguous or not LR(1) are refused with an input that has two parses or the exact conflicting productions.
- `#[derive(Scan)]` log patterns refuse adjacent ambiguous fields and overlapping enum variants at compile time.
- `#[parso(untagged)]` enums check whether variants can be told apart by what they read.

This shifts debugging cost from production incidents (and fragile one-off parsers—whether human- or LLM-written) into the framework itself.

### 2. Fast without hand-writing a parser

Parso compiles declarative grammars into fast execution plans instead of generic backtracking interpreters:

- **Direct-coded LR(1)** and **structured walks (`WalkIr`)** avoid intermediate ASTs or reduction tapes when you don't need them.
- **Zero-copy slices** borrow directly from the input buffer.
- **SWAR byte scanning** and **counted binary lexers** keep text and binary formats competitive with mainstream crates (and ahead of several—see [Benchmarks & Verification](./reference/errors-and-verification.md#benchmarks)).
- **Optional Cranelift JIT** (`features = ["jit"]`) compiles runtime grammars to native machine code (`aarch64` and `x86_64` on Linux and macOS; cleanly falls back to the verified interpreter elsewhere).

### 3. Alive at runtime

The exact same grammar text that `parso::parser!` compiles at build time can be read from a string or file at runtime with `parso::dsl::text::parser` and `Handle::build`. You get the same ambiguity checks, the same error messages, lossless round-trip trees, grammar extension (`Handle::extend`), and optional JIT acceleration—without spawning `rustc`.

## Safety beyond memory safety

Rust already prevents undefined behavior, but real-world parser bugs are usually **structural**:

- **Stack-overflow DoS:** Unbounded recursive parsing lets a 200 KB deeply nested payload abort a process. Parso uses heap-backed stacks and enforces nesting limits everywhere (default `512` in `parser!` and `Limits::depth` in format readers).
- **Silent ambiguity:** When two variants or rules overlap, order-dependent parsers silently pick the wrong one. Parso proves unambiguity up front—especially valuable in large codebases where different modules or agents evolve independently.
- **No `unsafe` by default:** Every crate in the workspace carries `#![forbid(unsafe_code)]` except the optional `parso-jit-cranelift` backend.
- **Formal verification:** Core byte scanners, DFA/UTF-8 certificates, canonical and merged LR(1) accepting-trace soundness, `ir_walk` stack-depth safety, `WalkIr` table validation, and `Lang::shared` disjointness are checked with **Verus** and **Kani**.

## One engine, four layers

```mermaid
flowchart TD
    A["Built-in Formats<br/>(JSON, XML, TOML, MsgPack, CBOR, BSON, DER, Protobuf, HTTP, Nix)"] --> E
    B["Logs & CSV Records<br/>#[derive(Scan, Print)]"] --> E
    C["Compile-Time Grammars<br/>parso::parser! / lexer! / grammar!"] --> E
    D["Runtime Grammars + JIT<br/>Handle::build + parso::jit::Cranelift"] --> E
    E["Checked Parso Engine<br/>Reversible Lexers · Counted Framing · LR(1) · WalkIr · Formal Proofs"]
    E --> F["One Error Type (parso::Error) & One Limits Model"]
```

## Built-in data formats

Depend on `parso` with the format feature you need (for example `features = ["json"]`), or on the format crate directly:

| Feature / Crate | Format | Highlights |
|---|---|---|
| `json` / `parso-json` | JSON, JSONC, NDJSON | `ReadJson`/`WriteJson`, `read_slice`, `lines`, JSON Pointer `at` |
| `xml` / `parso-xml` | XML | Events, DOM, typed derives, streaming, strict well-formedness checks |
| `toml` / `parso-toml` | TOML | Typed derives, byte-preserving `Editor`, env `Overlay` with provenance |
| `msgpack` / `parso-msgpack` | MessagePack | Extensions, timestamps, streaming `Buffered`, counted lexer |
| `cbor` / `parso-cbor` | CBOR | Deterministic encoding (RFC 8949 §4.2.1), indefinite containers |
| `bson` / `parso-bson` | BSON | `doc!`, projection, optional `bson-extjson` Extended JSON |
| `der` / `parso-der` | ASN.1 DER | X.509 certificates and PEM |
| `protobuf` / `parso-protobuf` | Protocol Buffers | Wire format + `include_proto!` schema derives |
| `http` / `parso-http` | HTTP/1 | Strict RFC 9112 + `Compatible`/`Lenient` profiles, `HeadLimits`, `Chunked` |
| `nix` / `parso-nix` | Nix | Full nixpkgs 24.05 support, typed AST, byte-exact lossless CST |

## Where to go next

- Curious how Parso compares to existing Rust tools? Read [Why Not lalrpop, nom, combine, chumsky, or serde?](./why-parso.md).
- Ready to add Parso to `Cargo.toml`? See [Installation & Feature Flags](./installation.md).
- Want practical server examples? Jump to the [Backend Engineer's Guide](./backend/overview.md).
- Want to write a grammar now? Follow [Build Your First Parser](./guides/first-parser.md).
