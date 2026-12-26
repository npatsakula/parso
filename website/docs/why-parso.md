---
sidebar_position: 2
title: Why Not lalrpop, nom, combine, chumsky, or serde?
---

# Why Not lalrpop, nom, combine, chumsky, or serde?

Rust already has great parsing and serialization libraries. Parso didn't ignore them—it borrowed their strongest ideas and filled the gaps that still push teams toward hand-written parsers.

## Quick comparison

| Capability | LALRPOP | nom | combine | chumsky | Serde | **Parso** |
|---|---|---|---|---|---|---|
| Compile-time ambiguity / conflict proof | LR(1) conflicts | No | No | No | No (untagged tries in order) | **LR(1) + counterexample witness** |
| Integrated reversible lexer & modes | Regex lexer (basic) | Manual | Manual | Manual | N/A | **Checked reversible DFA + modes** |
| Binary length-prefixed framing | No | Yes | Yes | Byte parsers | Per-crate | **Counted byte lexers (`bytes`/`items`/`extent`)** |
| Built-in error recovery & lossless CST | Recovery (opt-in) | Manual | Manual | Strong recovery | No | **`parse_recovering` + byte-exact `lossless`** |
| Runtime grammar compilation & JIT | No | No | No | No | No | **`Handle::build` + optional Cranelift JIT** |
| Stack-overflow / depth safety by default | Stack-based LR | Recursion risk | Recursion risk | Stacker/manual | Depends on crate | **Heap stacks + default `nesting 512`** |
| Format-isolated typed derives | No | No | No | No | Shared attributes leak | **Isolated namespaces (`#[xml(...)]`, `#[json(...)]`)** |
| Structured, pointer-wide error type | `ParseError` | `IResult` / verbose | `EasyParser` | `Rich` + ariadne | Per-crate string errors | **One `parso::Error` + `ariadne`/`miette`** |

## What we took from each tool—and where we went further

### LALRPOP

**What we love & took:**
- Declarative grammar syntax with rules and precedence.
- Compile-time LR(1) conflict checking instead of runtime surprises.
- Ergonomic list combinators so grammars stay readable.

**Why we couldn't stop there:**
- LALRPOP doesn't bundle a checked, reversible, moded lexer or counted binary framing (`bytes`, `items`, `extent`).
- When a grammar fails to build, Parso actively constructs **counterexample inputs** for ambiguity and lexer reversibility violations.
- Parso generates a whole family of outputs from one description: typed AST, byte-exact lossless CST, `parse_recovering`, single-pass `semantics;` walks, typestate pull readers (`steps;`), `LANG` regular-language automata, **and** a runtime `Handle` with optional Cranelift JIT.

### nom

**What we love & took:**
- Zero-copy slice parsing as the default mindset.
- Explicit framing for network streams (`read_prefix` + `Buffered`).
- First-class binary formats with length prefixes and bit/byte masks.

**Why we couldn't stop there:**
- Combinator order is semantics: swapping two `alt(...)` branches or forgetting a `cut(...)` silently changes what parses or causes confusing backtracking errors.
- There is no global proof that a parser is unambiguous or reversible.
- Writing a full language parser with great context-aware error messages requires substantial manual plumbing. Parso replaces ad-hoc combinators with checked LR(1) and counted binary lexers while keeping zero-copy performance.

### combine

**What we love & took:**
- Clean, composable stream-oriented parser interfaces.
- Reusable building blocks for structured text and protocols.

**Why we couldn't stop there:**
- Like other combinator libraries, `combine` cannot prove grammar unambiguity or prevent overlapping branches at compile time.
- Deeply nested input can threaten the Rust call stack unless carefully structured.
- On the workspace's access-log benchmark (`BENCHMARKS.md`), `#[derive(Scan)]` parses at **13.17 instructions/byte** vs **18.04** for `combine` (and **15.74** for `nom`, **134.87** for `regex` captures).

### chumsky

**What we love & took:**
- Developer-first ergonomics and pleasant error recovery.
- First-class diagnostic rendering compatible with `ariadne` and `miette`.

**Why we couldn't stop there:**
- Combinator-based backtracking can still hide exponential edge cases or ambiguous alternatives.
- Parso guarantees deterministic linear-time LR(1) + DFA lexing, ships a byte-exact lossless CST out of the box, supports runtime grammar loading with DoS work bounds, and emits fast non-allocating `semantics;` / `steps;` readers.

### Serde

For backend engineers, the real alternative for config and API payloads is **Serde**.

**What we love & took:**
- Derive a pair of traits on your Rust struct and read/write any supported format without boilerplate.
- Familiar rename, alias, default, flatten, and enum tagging ergonomics.

**Why we couldn't stop there:**
1. **Format leakage in a single data model:** Serde assumes every format shares one field model. In XML, attributes and text nodes don't exist in that model, so format-specific hacks leak into other formats:
   ```rust
   #[derive(Serialize, Deserialize)]
   struct Text {
       #[serde(rename = "@x")]
       x: f64,
       #[serde(rename = "@y")]
       y: f64,
       #[serde(rename = "$text")]
       text: String,
   }
   // XML:  <Text x="10" y="20">hi</Text>
   // JSON: {"@x":10.0,"@y":20.0,"$text":"hi"}   <-- XML quirks leaked into JSON!
   ```
   In Parso, format-specific keys live in isolated namespaces (`#[xml(...)]`, `#[json(...)]`, `#[toml(...)]`, `#[cbor(...)]`) alongside shared `#[parso(...)]`.

2. **Inconsistent stack-overflow protection:** `serde_json` caps nesting at 128 levels, so a 100,000-level JSON array returns an error. Passing the exact same `serde_json::Value` through `bson` has no cap—and aborts the process with a stack overflow. Parso enforces `Limits::depth` across every format.

3. **Unchecked `#[serde(untagged)]` enums:** Serde tries variants in order and silently drops unknown fields by default:
   ```rust
   #[derive(Serialize, Deserialize, Debug)]
   #[serde(untagged)]
   enum Event {
       Move { x: u32, y: u32 },
       Drag { x: u32, y: u32, button: u8 },
   }
   // `Drag { x: 1, y: 2, button: 3 }` serializes to `{"x":1,"y":2,"button":3}`
   // and deserializes back as `Event::Move { x: 1, y: 2 }` — `button` is lost silently!
   ```
   Parso checks whether untagged variants can be distinguished (refusing undecided enums unless you opt in with `allow_undecided`) and gives you `#[parso(deny_unknown)]` and one unified `parso::Error`.

## When you should *not* pick Parso

To be fair:
- **Pre-alpha:** APIs can still change without backward compatibility promises.
- **Non-LR(1) grammars:** Runtime `Handle` requires LR(1). (Compile-time `grammar!` without `ast;` supports broader unambiguous grammars, and `parso_core::cfg::Grammar` exists for unchecked forest parsing.)
- **JIT platform scope:** `parso::jit::Cranelift` compiles native code on `aarch64` and `x86_64` Linux and macOS; other platforms transparently use the verified safe interpreter (`Handle::declined()`).
- **Mature ecosystem integrations:** If a crate you depend on strictly requires `serde::Serialize` / `serde::Deserialize`, enable Parso's `serde` feature bridge or stick with Serde at that boundary.
