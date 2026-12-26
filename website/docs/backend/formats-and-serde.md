---
sidebar_position: 2
title: Typed Formats & Serialization
---

# Typed Formats & Serialization

Every data format in Parso provides a derive pair (`ReadX` / `WriteX`) that reads directly into your Rust types and writes them back—returning one unified `parso::Error`.

## JSON, JSONC, NDJSON, and JSON Pointer

```rust
use parso::json::{ReadJson, WriteJson};

#[derive(ReadJson, WriteJson, Debug, PartialEq)]
struct Server {
    host: String,
    port: u16,
}

#[derive(ReadJson, WriteJson, Debug, PartialEq)]
struct Config {
    servers: Vec<Server>,
}

let text = r#"{"servers": [{"host": "api-1", "port": 8080}]}"#;
let cfg: Config = parso::json::read(text)?;
assert_eq!(parso::json::write(&cfg)?, r#"{"servers":[{"host":"api-1","port":8080}]}"#);
```

Beyond `read` and `write`, `parso::json` includes the helpers backend services need daily:

```rust
// Read from raw bytes (UTF-8 validated)
let c: Config = parso::json::read_slice(&bytes)?;

// Pretty-print with custom indentation
let pretty = parso::json::write_pretty(&cfg, "  ")?;

// Stream NDJSON line by line; bad lines yield Err and scanning continues
for line in parso::json::lines::<Event>(&ndjson) {
    match line {
        Ok(ev) => handle(ev),
        Err(e) => tracing::warn!("{e}"),
    }
}

// Extract one field via JSON Pointer without building a DOM
let port: Option<u16> = parso::json::at(&text, "/servers/0/port")?;

// Parse JSON with comments and trailing commas (editor/app configs)
let settings: Settings = parso::json::jsonc::read(&config_text)?;
```

## Format-isolated attributes (no Serde leakage)

Attributes live in the shared `#[parso(...)]` namespace or in a format's own namespace: `#[json(...)]`, `#[toml(...)]`, `#[msgpack(...)]`, `#[cbor(...)]`, `#[bson(...)]`, `#[xml(...)]`, `#[der(...)]`, `#[proto(...)]`.

A derive reads `#[parso(...)]` first, then its own namespace (which wins), and ignores other formats' namespaces. A misspelled or invalid key is a compile error with the nearest valid key suggested.

This avoids the classic Serde problem where XML conventions like `@x` and `$text` leak into JSON field names:

```rust
use parso::json::{ReadJson, WriteJson};
use parso::xml::{ReadXml, WriteXml};

#[derive(ReadJson, WriteJson, ReadXml, WriteXml)]
struct Text {
    #[xml(attr)]
    x: f64,
    #[xml(attr)]
    y: f64,
    #[xml(text)]
    text: String,
}
// XML keeps `x`/`y` as attributes and `text` as element text.
// JSON writes clean `{"x":10,"y":20,"text":"hi"}` — no `@` or `$` prefixes.
```

Common `#[parso(...)]` attributes include:
- `name = "..."`, `alias = "..."`, `rename_all = "camelCase"` (`read = ...`, `write = ...`)
- `default`, `default = expr`, `skip`, `skip_read`, `skip_write`, `skip_if = path`
- `keep_none`, `required`, `flatten`, `prefix = "..."`, `rest`
- `deny_unknown` (suggests the nearest valid field name in the error!)
- `validate = path` (runs after reading; errors keep the exact byte span and field path)
- `tag = "..."`, `content = "..."`, `untagged`, `allow_undecided`, `other`, `repr`
- `from = T`, `try_from = T`, `into = T`, `as = Adapter`, `transparent`, `array`

:::tip Safe untagged enums
Unlike Serde, Parso checks whether `#[parso(untagged)]` enum variants can be distinguished. An unreachable or ambiguous variant is refused unless you explicitly opt out with `allow_undecided`. Pair with `#[parso(deny_unknown)]` to catch schema drift early.
:::

## Binary formats, buffer reuse, and depth limits

All formats read under explicit `Limits` and write into caller-owned buffers:

```rust
use parso::format::{Format, Limits};

// Reuse a single allocation across a hot publish loop
let mut buf = Vec::new();
for event in &events {
    parso::msgpack::write_into(event, &mut buf)?;
}

// Write straight to any io::Write
parso::cbor::write_to(&point, &mut socket)?;

// Measure encoded size up front
let len = parso::bson::encoded_len(&doc)?;

// Enforce strict nesting caps against hostile payloads
let limits = Limits { depth: 16, ..parso::msgpack::Msgpack::LIMITS };
let v: Deep = parso::msgpack::read_with(&bytes, limits)?;
```

Exceeding `depth` returns `ErrorKind::Limit { what: "nesting", limit: 16 }` instead of overflowing the stack.

## Streaming framed messages off a socket

`read_prefix` reports how many bytes a value still needs (exact when a binary header declares its length). `Buffered` accumulates frames and enforces `max_message`:

```rust
let mut stream = parso::msgpack::buffered(socket).with_max_message(1 << 20);
while let Some(event) = stream.next(|b| parso::msgpack::read_prefix::<Event>(b))? {
    process(event);
}
```

With `features = ["tokio"]`, `stream.next_async(...)` provides the same loop over a `tokio::io::AsyncRead`.

## TOML: byte-preserving edits & env overlays

`parso::toml` handles both config editing and 12-factor environment overrides:

```rust
// Edit a TOML file in place; comments, ordering, and spacing stay byte-exact
let mut cargo = parso::toml::Editor::parse(manifest)?;
cargo.set("package.version", "0.2.0")?;
cargo.remove("dependencies.old")?;

// Layer environment variables over a file and inspect where each value came from
let config = parso::toml::Overlay::new(file)?.from_env("APP_")?; // APP_SERVER__PORT=8080
let port_from = config.source("server.port")?; // Some(Source::Env { var: "APP_SERVER__PORT" })
```

## HTTP/1 heads & chunked bodies

`parso::http` validates HTTP/1 heads strictly against RFC 9112 by default, capping header count, head size, and line length via `HeadLimits`. Use `Parser::new(Profile::Compatible)` or `Profile::Lenient` when interoperating with `httparse`-like traffic. Call `body_kind()` to determine body framing (RFC 9112 §6.3) and `Chunked` to decode chunked transfer bodies incrementally.

## Structured errors for API responses

Every reader returns `parso::Error` (one pointer wide):

```rust
let text = r#"{"servers": [{"host": "a", "port": 80}, {"host": "b", "port": 70000}]}"#;
let e = parso::json::read::<Config>(text).unwrap_err();
assert!(matches!(
    e.kind(),
    parso::ErrorKind::Range { value, target } if value == "70000" && target == "u16"
));
assert_eq!(e.path_text(), "servers[1].port");
assert_eq!(e.to_string(), "at `servers[1].port`: 70000 does not fit u16 (byte 62)");
println!("{}", e.render(text.as_bytes()));
```

See [Errors, Diagnostics & Verification](../reference/errors-and-verification.md) for the full `ErrorKind` table and `ariadne` / `miette` adapters.
