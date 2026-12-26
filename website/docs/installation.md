---
sidebar_position: 3
title: Installation & Feature Flags
---

# Installation & Feature Flags

Parso is structured as a facade crate (`parso`) plus standalone format crates (`parso-json`, `parso-xml`, `parso-toml`, etc.). You only compile the layers you ask for.

:::info Macros are decoupled from format features
Enabling a format feature like `features = ["json"]` re-exports `parso::json` **including its derives** (`ReadJson`, `WriteJson`) without pulling in `parso-macros` or `parso-record-derive`. Add `"macros"` explicitly when you use `lexer!`, `grammar!`, `parser!`, or `#[derive(Scan, Print)]`.
:::

## Common `Cargo.toml` setups

### Custom grammars & log records (`lexer!`, `grammar!`, `parser!`, `Scan`)

```toml
[dependencies]
parso = { version = "0.1", features = ["macros"] }
```

### Typed data formats only

```toml
[dependencies]
parso = { version = "0.1", features = ["json", "toml", "msgpack"] }
```

### Runtime grammars with Cranelift JIT

```toml
[dependencies]
parso = { version = "0.1", features = ["jit", "json"] }
```

### Full diagnostic rendering & async socket streaming

```toml
[dependencies]
parso = { version = "0.1", features = ["msgpack", "tokio", "ariadne"] }
```

## All feature flags

| Feature | Enables | Notes |
|---|---|---|
| *(default)* | `parso-core`, `parso-format`, `parso-record`, `parso-dsl` | Zero `unsafe`, no proc-macro compile cost |
| `macros` | `parso::lexer!`, `parso::grammar!`, `parso::parser!`, `#[derive(Scan, Print)]` | Brings in `parso-macros` and `parso-record-derive` |
| `json` | `parso::json` (`parso-json`) | Includes `ReadJson` / `WriteJson` |
| `xml` | `parso::xml` (`parso-xml`) | Includes `ReadXml` / `WriteXml` |
| `toml` | `parso::toml` (`parso-toml`) | Includes `ReadToml` / `WriteToml`, `Editor`, `Overlay` |
| `msgpack` | `parso::msgpack` (`parso-msgpack`) | Includes `ReadMsgpack` / `WriteMsgpack` |
| `cbor` | `parso::cbor` (`parso-cbor`) | Includes `ReadCbor` / `WriteCbor` |
| `bson` | `parso::bson` (`parso-bson`) | Includes `ReadBson` / `WriteBson`, `doc!` |
| `bson-extjson` | `bson` + `parso-bson/extjson` | MongoDB Extended JSON support on `bson::Value` |
| `der` | `parso::der` (`parso-der`) | ASN.1 DER, X.509, PEM + `ReadDer` / `WriteDer` |
| `protobuf` | `parso::protobuf` (`parso-protobuf`) | Wire format + `ReadProto` / `WriteProto` + `include_proto!` |
| `http` | `parso::http` (`parso-http`) | HTTP/1 heads, `HeadLimits`, `Chunked` |
| `nix` | `parso::nix` (`parso-nix`) | Nix parser, typed AST, lossless CST |
| `jit` | `parso::jit` (`parso-jit-cranelift`) | The only crate with `unsafe`; Cranelift JIT on `aarch64`/`x86_64` Linux and macOS |
| `tokio` | `parso::stream::Buffered::next_async` | Async framing over `tokio::io::AsyncRead` |
| `ariadne` | `parso::diagnostic::to_ariadne` | Adapter for `ariadne` reports |
| `miette` | `parso::diagnostic::to_miette` | Adapter for `miette` reports |
| `serde` | `Serde`, `Content`, and DOM bridge | Available across the five DOM formats (off by default) |

## Speeding up proc-macro expansion

For large grammars, DFA minimization, reversibility checks, LR(1) table generation, and ambiguity proofs run inside unoptimized proc-macro code during normal dev builds. Adding this to your workspace `Cargo.toml` speeds up expansion in both `cargo check` and rust-analyzer without losing debug info in your own crate:

```toml
[profile.dev.build-override]
opt-level = 2
```

## IDE experience in rust-analyzer

Inside `lexer!`, `grammar!`, and `parser!`, Parso emits hidden zero-cost symbol and doc anchors inside a `const _: () = { ... };` block:

- **Hover docs & semantic highlighting** for DSL keywords (`ws`, `rule`, `mode`, `left`, `right`, `none`, `sep`, `ast`, `semantics`, `nesting`, `lang`, binary count keywords, and more).
- **Go-to-definition, Find References, and Rename** for modes, `let` bindings, tokens, and rules within a macro body.
- **Error recovery & stubs** so downstream Rust code keeps completing while you are mid-edit inside a grammar.
