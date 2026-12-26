# parso

Lexers and LR parsers built from a grammar, at compile time by a macro or
while a program runs, and checked as they are built: a lexer whose tokens
could be read two ways, or a grammar that is ambiguous, is refused with the
text that shows it. On that engine, readers and writers of data formats
whose types are Rust types, by a derive.

```rust
parso::parser! {
    list {
        ws  = [' '];
        Num = ['0'..='9']+;
        start list;
        rule list {
            "[" items:sep(item, ",") "]"
        }
        rule item {
            Num  = "num",
            list = "nested",
        }
    }
}

// `list`, one production and no label, is a struct of its named
// symbols; `item`, two, an enum; every node says where it stood.
let tree = list::parse("[1, [2, 3]]").unwrap();
assert_eq!(tree.items[0].kind, list::ItemKind::Num("1"));
assert_eq!(tree.items[1].span().range(), 4..10);
```

## Crates

Depend on `parso` with a format's feature (`json`, `xml`, `toml`,
`msgpack`, `cbor`, `bson`, `der`, `protobuf`, `http`, `nix`) and name it as
`parso::json` and so on, or on the format's crate alone.

| dir | crate | what |
|---|---|---|
| `.` | `parso` | the facade: `lexer!`, `grammar!`, `parser!` (feature `macros`) and each format by its feature |
| `core/core` | `parso-core` | the engine: lexers, LR tables, the IR and its walks |
| `core/format` | `parso-format` | the format runtime: `Read`, `Write`, `Fields`, limits, kinds, sinks, nesting, `time`, `escape`, `base64` |
| `core/macros` | `parso-macros` | `lexer!`, `grammar!` and `parser!` |
| `core/dsl` | `parso-dsl` | a description as a value, read from text or built while a program runs |
| `core/derive` | `parso-derive` | what a format's derive is built from, for a format of your own |
| `core/record`, `core/record-derive` | `parso-record`, `parso-record-derive` | lines of fields read into types, and the `Scan`/`Print` derives of that tier |
| `core/keyed-derive` | `parso-keyed-derive` | the derives of MessagePack, CBOR, BSON and TOML, shared by the four |
| `core/jit-cranelift` | `parso-jit-cranelift` | the IR compiled with Cranelift while a program runs |
| [`parsers/json`](parsers/json) | `parso-json`, `parso-json-derive` | JSON, by derive or serde |
| [`parsers/xml`](parsers/xml) | `parso-xml`, `parso-xml-derive` | XML events, a DOM, typed reads and writes, streaming |
| [`parsers/toml`](parsers/toml) | `parso-toml` | TOML, and documents edited in place |
| [`parsers/msgpack`](parsers/msgpack) | `parso-msgpack` | MessagePack, extensions, timestamps |
| [`parsers/cbor`](parsers/cbor) | `parso-cbor` | CBOR and its deterministic encoding (RFC 8949 §4.2.1) |
| [`parsers/bson`](parsers/bson) | `parso-bson` | BSON, `doc!`, projection, Extended JSON |
| [`parsers/der`](parsers/der) | `parso-der`, `parso-der-derive` | ASN.1 DER, X.509 and PEM |
| [`parsers/protobuf`](parsers/protobuf) | `parso-protobuf`, `parso-protobuf-derive`, `parso-protobuf-schema` | the protobuf wire format, and the types of a `.proto` by `include_proto!` |
| [`parsers/http`](parsers/http) | `parso-http` | HTTP/1 heads (RFC 9112, or `httparse`'s language by profile), body lengths, chunked bodies |
| [`parsers/nix`](parsers/nix) | `parso-nix` | the Nix language, read into a tree |
| `tools/cli` | `parso-cli` | `parso`, the command over a description in a file |
| `tools/plan-lab` | `parso-plan-lab` | the benchmarks and the agreement runs against other crates |
| `tools/refusals`, `tools/facade-check` | `parso-refusals`, `parso-facade-check` | what the macros say of programs they refuse, pinned; the facade as a user alone sees it |

Each `parsers/<format>/README.md` says what the crate reads and writes,
what it refuses and what it is tested against.

A type is read and written by deriving the format's pair:

```rust
use parso_json::{ReadJson, WriteJson};

#[derive(ReadJson, WriteJson, Debug, PartialEq)]
struct Point { x: i32, y: i32 }

let p: Point = parso_json::read(r#"{"x": 1, "y": 2}"#)?;
assert_eq!(parso_json::write(&p)?, r#"{"x":1,"y":2}"#);
```

Every reader returns one error type, `parso::Error`, a pointer wide. Its
`kind()` is data, each kind holding its evidence: `Syntax { expected,
found, contexts }`, `Eof { expected, open }`, `Type { expected, found }`,
`Range { value, target }`, `Missing { field }`, `Unknown { what, name,
nearest }`, `Duplicate { what, name, first }`, `Limit { what, limit }`,
`Io { kind, message }`, and `Custom`, the one of free text; with it the bytes it is at and the path of fields
to it. The message is computed from that:

```rust
#[derive(ReadJson)]
struct Server { port: u16 }
#[derive(ReadJson)]
struct Config { servers: Vec<Server> }

let text = r#"{"servers": [{"port": 80}, {"port": 70000}]}"#;
let e = parso_json::read::<Config>(text).unwrap_err();
assert!(matches!(e.kind(), parso::ErrorKind::Range { value, target } if value == "70000" && target == "u16"));
assert_eq!(e.to_string(), "at `servers[1].port`: 70000 does not fit u16 (byte 36)");
println!("{}", e.render(text.as_bytes())); // drawn as `diagnostic::render` draws it
```

An error is also a `parso::Diagnostic`, with a stable code, labels and
notes, which `parso::diagnostic::render` draws in the layout of
`ariadne`, and the features `ariadne` and `miette` hand to those crates.
`docs/errors.md` says both layers.

## Input, output and limits

Every format reads under `Limits` and writes into a buffer that can be
the caller's:

```rust
use parso::format::{Format, Limits};

let mut buf = Vec::new();
for event in &events {
    parso::msgpack::write_into(event, &mut buf)?; // appended; reused across a loop
}
parso::cbor::write_to(&point, &mut socket)?; // any io::Write
let len = parso::bson::encoded_len(&doc)?;
let text = parso::json::write_pretty(&config, "  ")?; // serde_json's layout

// Nesting past what you allow is ErrorKind::Limit { what: "nesting", .. }.
let v: Deep = parso::msgpack::read_with(&bytes, Limits { depth: 16, ..parso::msgpack::Msgpack::LIMITS })?;

// JSON from bytes (held to UTF-8), an io::Read, or many values in one buffer.
let c: Config = parso::json::read_slice(&bytes)?;
for line in parso::json::lines::<Event>(&ndjson) { /* one Result a line, bad lines skipped past */ }
let port: Option<u16> = parso::json::at(&text, "/servers/0/port")?; // JSON Pointer, nothing else built
let settings: Settings = parso::json::jsonc::read(&vscode_settings)?; // comments, trailing commas

// TOML edited where it stands: comments, order and spacing of the rest kept to the byte.
let mut cargo = parso::toml::Editor::parse(manifest)?;
cargo.set("package.version", "0.2.0")?;
cargo.remove("dependencies.old")?;
// Environment over a file, each value saying where it came from.
let config = parso::toml::Overlay::new(file)?.from_env("APP_")?; // APP_SERVER__PORT=8080
let port_from = config.source("server.port")?; // Some(Source::Env { var: "APP_SERVER__PORT" })

// Values off a socket: `read_prefix` says how many bytes a value still
// needs (exact where a header says its length), `Buffered` waits for them
// and refuses a message past `max_message`.
let mut stream = parso::msgpack::buffered(socket).with_max_message(1 << 20);
while let Some(event) = stream.next(|b| parso::msgpack::read_prefix::<Event>(b))? { /* ... */ }
```

HTTP heads are RFC 9112's by default and refused once over
`parso::http::HeadLimits` (header count, head and line length);
`Parser::new(Profile::Compatible | Profile::Lenient)` reads what `httparse`
does by default or under its `allow_*` flags. `body_kind()` says how long
the body is (RFC 9112 §6.3) and `Chunked` reads a chunked one a piece at a
time. With the `tokio` feature (off by default, tokio pinned),
`Buffered::next_async` is the same loop over a tokio `AsyncRead`.
`docs/streaming.md` says how.

Custom grammars defined with text `parso::parser!` default to `nesting 512;`
(refusing deeper inputs with a `Limit` error); specify `nesting N;` to change
the cap or `nesting unlimited;` to opt out.

For faster proc-macro expansion (DFA/LR construction) during `cargo check` and
rust-analyzer without losing debug info in your crate, add to your workspace
`Cargo.toml`:

```toml
[profile.dev.build-override]
opt-level = 2
```

See `docs/dsl.md` for IDE hover docs, intra-DSL navigation, and error recovery
details.

`parso-plan-lab` runs the agreement checks against other crates
(`serde_json`, `quick-xml`, `rmp`, `ciborium`, `bson`, `toml`, `prost`,
`httparse`, `rnix`).

## Reading order

1. This README.
2. [`docs/dsl.md`](docs/dsl.md): the language of `lexer!`, `grammar!` and
   `parser!`, with examples (also `parso::guide::language`).
3. [`docs/derive.md`](docs/derive.md): every `#[parso(…)]` attribute of the
   format derives (also `parso::guide::derive`).
4. [`docs/runtime.md`](docs/runtime.md): parsers built while a program
   runs, their back ends and the `parso` command.
5. [`docs/errors.md`](docs/errors.md): the error type and its diagnostics.
6. [`docs/streaming.md`](docs/streaming.md): reading values from a socket
   or a long input in pieces.
7. [`docs/verification.md`](docs/verification.md): the formal proofs (Kani,
   Verus), expansion digests, and refusal pins.
8. [`BENCHMARKS.md`](BENCHMARKS.md): how speed is measured and the current
   figures.

How it works inside: [`docs/readers.md`](docs/readers.md) (what a grammar
emits for a reader written by hand), [`docs/counted.md`](docs/counted.md)
(lexers of binary formats), [`docs/ir.md`](docs/ir.md) (the IR every back
end runs). Each format crate's documentation says what it reads and what
it refuses.
