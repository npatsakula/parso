---
sidebar_position: 1
title: Parso in Backend Services
---

# Parso in Backend Services

Most backend services don't write a programming language compiler—they parse **APIs, configs, wire protocols, log streams, filter queries, and customer-supplied ingestion formats**. Parso covers all four of these daily tasks with one error model and one safety boundary.

| Daily backend task | What to reach for | Guide |
|---|---|---|
| JSON / TOML / XML APIs, configs, RPC, HTTP/1 heads, DER certs | Built-in format crates (`parso::json`, `toml`, `xml`, `msgpack`, `cbor`, `bson`, `protobuf`, `der`, `http`) | [Typed Formats & Serialization](./formats-and-serde.md) |
| Nginx/Apache access logs, structured text lines, typed CSV | `parso::record` with `#[derive(Scan, Print)]` | [Log & CSV Parsing](./logs-and-records.md) |
| Filter expressions, SQL-like WHERE clauses, routing/rule DSLs | `parso::parser!` at compile time | [Build Your First Parser](../guides/first-parser.md) |
| User-defined log/data ingestion schemas (no redeploy) | `parso::dsl::handle::Handle` + `parso::jit::Cranelift` | [Runtime Grammars & JIT Pipelines](./runtime-pipelines.md) |

## Why one framework helps in production

1. **Consistent error contract:** Whether a bad byte came from a JSON body, a MsgPack socket frame, an access log line, or a user-defined query string, your handler receives a pointer-wide `parso::Error` with `ErrorKind`, byte `span()`, `path_text()`, `line_col()`, and `render()`.
2. **Consistent DoS limits:** Untrusted payloads hit explicit `Limits` (nesting depth, HTTP `HeadLimits`, `Buffered::with_max_message`) rather than aborting a worker thread with a stack overflow.
3. **Predictable safety for multi-team & AI-assisted codebases:** Ambiguity checks, `deny_unknown`, and compile-time record overlap checks catch mistakes that code review often misses.
4. **Zero-copy hot paths:** Borrow `&'a str` fields from request buffers and log files, reuse write buffers with `write_into`, and split large files across CPU cores with `Records::split`.

## Recommended reading order

1. [Typed Formats & Serialization](./formats-and-serde.md) — replace fragile deserialization with isolated attributes, strict depth caps, and config overlays.
2. [Log & CSV Parsing with `Scan`](./logs-and-records.md) — parse gigabytes of access logs or CSV safely across cores.
3. [Runtime Grammars & JIT Pipelines](./runtime-pipelines.md) — the real `to_jsonl` ("mini-QDL") example that turns user-supplied `.parso` grammars into JSONL streams.
