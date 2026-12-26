---
sidebar_position: 4
title: Runtime Grammars & JIT Pipelines
---

# Runtime Grammars & JIT Pipelines

Sometimes the input format isn't known when your binary is compiled.

Think of a **data ingestion service or ETL loader** (the original motivation behind Parso, inspired by *Quantum Direct Loader*—a bulk BI loader where customers wanted to feed custom text or binary formats without writing intermediate converters or deploying a new server binary). Historically, runtime-configurable loaders were either **safe and generic but painfully slow**, or **fast but required generating and compiling native code**.

Parso solves this directly: the same `.parso` description language that `parso::parser!` compiles at build time can be loaded, checked, inspected, and JIT-compiled at runtime.

## Walkthrough: `examples/to_jsonl.rs` (Mini-QDL)

The repository ships a complete runnable pipeline in [`examples/to_jsonl.rs`](https://github.com/npatsakula/parso/blob/master/examples/to_jsonl.rs) that converts any line-oriented log file to JSONL using:

1. A **runtime grammar** (`examples/to_jsonl/access.parso`).
2. A **JSON field projection** (`examples/to_jsonl/projection.json`).
3. **Cranelift JIT compilation** (with automatic fallback to the safe interpreter).

### 1. The runtime grammar (`access.parso`)

```text
access {
    ws     = [' ' '\t'];
    Ip     = ['0'..='9']+ '.' ['0'..='9']+ '.' ['0'..='9']+ '.' ['0'..='9']+;
    Path   = '/' ['a'..='z' 'A'..='Z' '0'..='9' '/' '_' '-' '.']*;
    Float  = ['0'..='9']+ '.' ['0'..='9']+;
    Int    = ['0'..='9']+;
    Bool   = "true" | "false";
    Method = ['A'..='Z']+;

    label Ip     = "an IPv4 address";
    label Method = "an HTTP method";
    label Path   = "a request path";
    label Int    = "an integer";
    label Float  = "a number";
    label Bool   = "a boolean";

    start record;
    rule record {
        Ip Method Path Int Int Float Bool
    }
}
```

### 2. The projection config (`projection.json`)

```json
{
  "fields": [
    { "name": "client", "token": "Ip" },
    { "name": "method", "token": "Method" },
    { "name": "path", "token": "Path" },
    { "name": "status", "token": "Int", "occurrence": 0, "type": "integer" },
    { "name": "bytes", "token": "Int", "occurrence": 1, "type": "integer" },
    { "name": "latency_ms", "token": "Float", "type": "number" },
    { "name": "cached", "token": "Bool", "type": "boolean" }
  ]
}
```

Notice the projection file itself is parsed with `parso::json::ReadJson` and `#[parso(deny_unknown)]`!

### 3. Build, check, and JIT-compile the `Handle`

```rust
use parso::dsl::handle::Handle;
use parso::dsl::text;
use parso::jit::Cranelift;
use std::sync::Arc;

fn build_handle(grammar_src: &str, grammar_name: &str) -> Result<Handle, String> {
    let config = parso::diagnostic::Config::default();
    let parser = text::parser(grammar_src)
        .map_err(|e| format!("invalid grammar:\n{}", e.render(grammar_src, grammar_name, &config)))?;
    let handle = Handle::build(&parser)
        .map_err(|e| format!("invalid grammar:\n{}", e.render(grammar_src, grammar_name, &config)))?;
    Ok(handle.with_backend(Arc::new(Cranelift::new())))
}
```

Key properties when the grammar comes from an untrusted user:
- `Handle::build` runs the **exact same** reversibility, ambiguity, and LR(1) checks as `parso::parser!`.
- **DoS-bounded compilation:** Expression nesting, postfix counts, lexer derivative nodes (`2²⁰`), and grammar table/proof work (`6.4M` units) are all capped so a hostile grammar is refused quickly instead of hanging the server.
- **Graceful JIT fallback:** `Cranelift` compiles native code on `aarch64` and `x86_64` Linux and macOS. On other platforms (or if declined), `handle.declined()` returns `Some(reason)` and the handle transparently runs on the formally verified safe `Interp` backend.

### 4. Bind token kinds once & stream lines

```rust
// Map projection token names to integer kind IDs once before the loop
let kinds = handle.kinds();
let kind_id = kinds.iter().position(|k| k == &field.token)
    .ok_or_else(|| format!("grammar does not define token `{}`", field.token))? as u32;

// Reuse line and JSON buffers across the entire stream
while reader.read_line(&mut line)? != 0 {
    let tree = handle.parse(&line)?;
    let scan = tree.tokens();
    // Slice matched tokens zero-copy via scan.kinds and scan.spans,
    // validate integer/number/boolean types strictly, emit JSONL line.
}
```

### 5. Run it yourself

```bash
cargo run --release --features jit,json --example to_jsonl -- \
    examples/to_jsonl/access.parso \
    examples/to_jsonl/projection.json \
    examples/to_jsonl/access.log

# Or pipe from stdin (omit the third argument or pass `-`):
cargo run --release --features jit,json --example to_jsonl -- \
    examples/to_jsonl/access.parso \
    examples/to_jsonl/projection.json < examples/to_jsonl/access.log
```

Exit codes: `0` when all lines succeed, `1` when any line failed to parse/convert (valid lines are still streamed to stdout; diagnostics go to stderr), and `2` for CLI/grammar/projection errors.

## Other runtime `Handle` capabilities

- **Introspection:** `tree.root()`, `tree.rule(id)`, `tree.label(id)`, `tree.children(id)`, `tree.span(id)`, `tree.events()`, `tree.sexpr()`.
- **Lossless CST & token printing:** `handle.lossless(input.as_bytes())?.print() == input.as_bytes()`, and `handle.print(&[(kind, bytes), ...])` checks reversibility.
- **Runtime extension:** `handle.extend("more { ... }")?` returns a new handle with added tokens, modes, or rule productions without mutating the original. If no tokens are added, the lexer is reused.
- **Runtime composition:** `text::parser_with(src, &|name| ...)` resolves `use` directives dynamically.
- **Baked handles from compiled parsers:** Every `parser!` in a crate that sees `parso::dsl` exports `my_parser::handle() -> &'static Handle` and `my_parser::DSL: &str`, built lazily from baked tables with zero re-checking.

## Inspecting grammars with the `parso` CLI

`tools/cli` (`parso-cli`) lets you validate, test, and inspect `.parso` files from the terminal or CI:

```bash
parso check calc.parso                  # exits 1 with rendered refusal on errors
parso report calc.parso                 # DFA sizes, scanner status, LR table stats
parso ebnf calc.parso                   # readable EBNF view with tiers layered
echo '1+2' | parso parse calc.parso - --spans
```

## Runtime performance expectations

From `BENCHMARKS.md` (instructions per byte on Apple M4 Max, lower is better):

| Document | Interpreted parse | **Cranelift parse** | Emitted `parser!` parse |
|---|---:|---:|---:|
| `twitter.json` | 29.77 | **17.36** | 11.98 |
| `canada.json` | 58.92 | **35.48** | 21.52 |
| `citm_catalog.json` | 28.52 | **15.85** | 13.44 |
| `nixpkgs` | 67.93 | **46.46** | 22.94 |

*(Note: runtime `parse` also folds a tree of named nodes; the emitted baseline stops at the LR tape.)*
