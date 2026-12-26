---
sidebar_position: 1
title: parser! Complete Keyword Guide
---

# `parser!` Complete Keyword Guide

`parso::parser!` takes a lexer and a grammar in a single block and emits a checked, self-contained Rust module. The exact same description language is accepted by `parso::dsl::text::parser` at runtime.

```rust
parso::parser! {
    pub name {
        // lexer statements, directives, and grammar rules
    }
}
```

## Quick-reference index

| Category | Keywords |
|---|---|
| Invocation & header | [`pub`](#invocation--header), [`bytes`](#invocation--header), [`file`](#invocation--header) |
| Lexer declarations | [`ws`](#ws), [`let`](#let), [`keywords`](#keywords), [`comment`](#comment), [`ignore`](#ignore), [`mode`](#mode-push-pop-goto), [`push`](#mode-push-pop-goto), [`pop`](#mode-push-pop-goto), [`goto`](#mode-push-pop-goto), [`any`](#any) |
| Binary counted lexers | [`bytes(n)`](#binary-counted-lexers-bytes), [`items(n)`](#binary-counted-lexers-bytes), [`extent(n)`](#binary-counted-lexers-bytes), [`end`](#binary-counted-lexers-bytes), [`top`](#binary-counted-lexers-bytes), [`tag`](#count-expressions), [`last`](#count-expressions), [`varint`](#count-expressions), [`u8`–`u64` / `u16le`–`u64le`](#count-expressions) |
| Rules & precedence | [`start`](#start), [`rule`](#rule), [`label`](#label), [`left`](#left-right-none), [`right`](#left-right-none), [`none`](#left-right-none), [`sep` / `sep1` / `sep_trailing` / `sep1_trailing`](#rule-symbols--combinators) |
| Composition | [`use` / `as` / `in`](#use--as--in) |
| Output & safety directives | [`ast` / `spans`](#ast--ast-spans--no_ast), [`no_ast`](#ast--ast-spans--no_ast), [`semantics`](#semantics--output--silent), [`output`](#semantics--output--silent), [`silent`](#semantics--output--silent), [`choose`](#choose--skip--steps--reader), [`skip`](#choose--skip--steps--reader), [`steps`](#choose--skip--steps--reader), [`reader`](#choose--skip--steps--reader), [`tables`](#tables), [`nesting` / `unlimited`](#nesting--unlimited), [`lang`](#lang) |
| Standalone `grammar!` only | [`tokens`](#standalone-lexer-and-grammar-keywords), [`terminal`](#standalone-lexer-and-grammar-keywords) |

---

## Invocation & header

- **`pub` / `pub(...)`** — sets visibility of the generated module.
- **`bytes`** — before the parser name (`parser! { pub bytes Frames { ... } }`), switches the lexer to raw bytes with no whitespace skipping and enables counted framing keywords.
- **`file = "path.parso"`** — loads the description from a file relative to `CARGO_MANIFEST_DIR`:
  ```rust
  parso::parser!(pub file = "src/lang.parso");
  ```
  Cargo rebuilds when the file changes and reports diagnostics at `file:line:column`.

---

## Lexer keywords

### `ws`
Whitespace skipped between tokens. **Required** at the top level of every text lexer; optional inside a `mode` (omitting `ws` makes the mode *raw*, where tokens touch with nothing skipped).
```text
ws = [' ' '\t' '\n'];
```

### `let`
Defines a named regex fragment reused in later tokens. Not emitted as a token itself.
```text
let digit = ['0'..='9'];
Int = digit+;
```

### `keywords`
Removes every single-text token (e.g. `Let = "let";`) from all other tokens' languages automatically, so keywords never collide with identifiers.
```text
keywords;
Let   = "let";
Ident = ['a'..='z']+; // matches "letter" but not "let"
```
*(In `parser!`, literal strings written directly inside rules like `"if" expr` are automatically carved out without needing `keywords;`.)*

### `comment`
Declares a line comment or non-nested block comment. In `parser!`, both are automatically ignored between tokens; in standalone `lexer!`, they are ordinary tokens.
```text
comment "#";          // line comment to '\n'
comment "/*" "*/";    // block comment
```

### `ignore`
Marks a token as trivia: the lexer produces it for the byte-exact `lossless` CST, while grammar rules do not see it. Can be written as a directive or inline on a token declaration:
```text
ignore Note;
ignore Block "a comment" = "/*" [^'*']* "*/";
```

### `mode`, `push`, `pop`, `goto`
Declares context-sensitive lexer modes with their own token sets and optional `ws`. Rules inside `parser!` can refer to mode-local tokens as `mode:Token`.
```text
Tick = "`" => push text;
mode text {
    End    = "`" => pop;
    Interp = "${" => push main;
    Arrow  = "=>" => goto other;
    Chars  = [^'`' '$']+;
}
```
- `=> push m`: pushes mode `m` onto the heap-backed mode stack.
- `=> pop`: returns to the caller mode (refuses popping at top level or ending inside a non-`main` mode).
- `=> goto m`: replaces the current top mode in one stack slot.

### `any`
Matches any single byte inside a `bytes` lexer. Reserved in text lexers.
```text
AnyByte = 0x01 any;
```

### Token pattern expressions (loosest to tightest)

| Syntax | Meaning |
|---|---|
| `a \| b` | Alternation (either) |
| `a - b` | Set difference (`a` and not `b`) |
| `a b` | Concatenation |
| `a*`, `a+`, `a?` | Zero or more, one or more, optional |
| `a{n}`, `a{m..=n}`, `a{m..n}` | Exact or bounded repetition (max `1024`) |
| `"let"`, `"select"i` | Exact literal text; `i` suffix matches ASCII case-insensitively |
| `'x'` | Single character |
| `['a'..='z' '_']`, `[^'"' '\\']` | Character class or complement class |
| `( … )` | Grouping |
| `digit` | Earlier `let` binding |

---

## Binary counted lexers (`bytes`)

Used inside `parser! { bytes Name { ... } }` or `lexer! { bytes Name { ... } }` for length-prefixed and framing-delimited formats (MessagePack, CBOR, BSON, DER, Protobuf):

- **`bytes(count)`** — header followed by `count` raw payload bytes (returned as part of the token).
- **`items(count)`** — container holding `count` child tokens/containers, followed by a synthetic `end` token. Use `items(..)` for an uncounted break-delimited container (like CBOR indefinite arrays).
- **`extent(count)`** — length-delimited container spanning `count` bytes, followed by a synthetic `end` token.
- **`end End;`** — declares the zero-byte synthetic closing token (or `end End = 0xFF;` when closing an `items(..)` container with a break byte).
- **`top Doc = extent(u32le - 4);`** — declares a top-level framing container wrapping each document in the stream.

### Count expressions

| Keyword | Meaning |
|---|---|
| `tag` | First byte of the header, masked with `&` (e.g. `tag & 0x0F`) |
| `last` | Count taken from bytes already matched in the header |
| `varint` | Unsigned LEB128 varint at the end of the header |
| `u8`, `u16`, `u24`, `u32`, `u40`, `u48`, `u56`, `u64` | Big-endian unsigned integer field |
| `u16le`, `u24le`, `u32le`, `u40le`, `u48le`, `u56le`, `u64le` | Little-endian unsigned integer field |

Counts support constant scaling and offsets such as `2 * (tag & 0x0F)` or `u32le - 4`.

---

## Grammar & rule keywords

### `start`
Declares the entry rule of the grammar.
```text
start expr;
```

### `rule`
Declares a context-free rule. Accepts optional inline modifiers (`silent`, `choose`, `skip`) and an optional human-readable `"label"`:
```text
rule expr {
    Num          = "num",
    "(" expr ")" = "paren",
}

silent choose rule attrs "'>' or an attribute" {
    /* ... */
}
```
A production is `symbols = "label",`. A rule with a single production may omit `= "label"`. Labels `$next` and `$action` are reserved.

### `label`
Gives a token or rule a human-readable phrase used in syntax error messages:
```text
label Num = "a number";
label '+' = "a plus sign";
```

### `left`, `right`, `none`
Associativity & precedence tiers inside a `rule`, listed from **loosest to tightest**. Optional tier names (`left sum { ... }`) can be referenced as symbols from other rules.
```text
rule expr {
    right { expr "->" expr = "implies" }
    none  { expr "==" expr = "eq" }
    left sum { expr "+" expr = "add", expr "-" expr = "sub" }
    right { "-" expr = "neg" }
    Num = "num",
}
```

### Rule symbols & combinators

| Syntax | Meaning |
|---|---|
| `Num` | Named token |
| `"+"`, `'+'` | Exact text token (inline in `parser!`) |
| `expr` | Nonterminal rule |
| `mode:Token` | Token defined in a specific lexer mode |
| `x?`, `[ x y ]` | Optional |
| `x*`, `x+` | Zero or more, one or more |
| `sep(x, ",")` | Zero or more `x` separated by `","` |
| `sep1(x, ",")` | One or more `x` separated by `","` |
| `sep_trailing(x, ",")` | Like `sep`, allowing a trailing separator |
| `sep1_trailing(x, ",")` | Like `sep1`, allowing a trailing separator |
| `( a \| b )` | Inline choice group |
| `( a = "plus" \| b = "minus" )` | Choice group with named variants |
| `name:x` | Named field in the generated AST |
| `@name` | Mid-production semantic action (requires `semantics;`; not allowed inside `sep` separator) |

---

## Composition

### `use` / `as` / `in`
Includes another `parser!` (same crate or cross-crate) under an alias prefix (`d_rule`, `DToken`, `d_let`), merging and checking the union as one parser:
```text
use inner::date as d;            // joins top-level tokens
use inner::sum  as s in interp;  // joins tokens into mode `interp`
```
Unreachable rules are omitted. Diamond includes of the same parser are refused because their tokens would collide under different names.

---

## Code generation & safety directives

### `ast` / `ast spans` / `no_ast`
- Typed AST generation is **on by default** in `parser!` (with spans).
- `ast;` / `ast spans;` explicitly requests it (in `grammar!`, `ast;` opts in).
- `no_ast;` omits the typed AST module when you only want `semantics;`, `Reader`, `steps;`, or the tape. Cannot be combined with `ast;`.

### `semantics` / `output` / `silent`
- `semantics;` emits `pub mod semantics` with the `Semantics<'i>` trait for single-pass parsing (see [Without an AST](../guides/without-ast.md)).
- `output m1, m2;` lists the production/action methods where an incremental `semantics::Parser` session emits `Progress::Output`.
- `silent r1, r2;` excludes structural helper rules from the `Semantics` trait (no associated type, methods, or nesting bump). Can also prefix `silent rule foo { ... }`.

### `choose` / `skip` / `steps` / `reader`
- `choose r1, r2;` emits LL(1) single-token dispatch (`choose_<r>`, `Reader::next_<r>`, `Reader::peek_<r>`). Can also prefix `choose rule r { ... }`.
- `skip r1, r2;` emits heap-stacked LL(1) recognizers (`skip_<r>`). Can also prefix `skip rule r { ... }`.
- `steps;` emits zero-sized typestate positions (`pub mod steps`) proving token order at compile time. Requires all rules to be LL(1).
- `reader;` emits `Reader<'i>` (always on in `parser!`; opt-in in `grammar!`).

### `tables`
Emits LR(1) tables as compact data tables instead of direct-coded `match` arms. Useful for reducing code size on very large grammars.

### `nesting` / `unlimited`
Configures the maximum nesting depth allowed while parsing:
```text
nesting 512;        // default in text `parser!`
nesting 128;        // stricter cap
nesting unlimited;  // opt out
```
`bytes` parsers use runtime `Limits::depth` (default `512`). Exceeding the cap returns `ErrorKind::Limit { what: "nesting", .. }`.

### `lang`
Emits `pub const LANG: parso::format::lang::Lang`, a const byte automaton describing the language the parser accepts (exact when non-recursive and single-mode; safe superset with `LANG.exact == false` otherwise). Supports const-time `has` and `shared` intersection checks. Text lexers/parsers only.

---

## Standalone `lexer!` and `grammar!` keywords

When separating lexing and parsing across two macros:
- **`tokens mod_path;`** — inside `grammar!`, names the paired `lexer!` module.
- **`terminal '+' = Plus;`** — inside `grammar!`, maps a character terminal in rules to a token variant from the lexer.

Both are refused inside `parser!`, which lets rules write punctuation directly.

---

## What `parser! { name { ... } }` generates

| Item | When emitted | Purpose |
|---|---|---|
| `parse(input)` | Unless `no_ast;` | Parse into typed root struct/enum with spans |
| `parse_as::<()>(input)` | Unless `no_ast;` | Parse into typed AST without storing spans |
| `parse_recovering(input)` | Unless `no_ast;` | Minimal-repair error recovery + repaired AST + CST |
| `lossless(input)` | Unless `no_ast;` | Byte-exact lossless CST (`cst.print() == input`) |
| `token` | Always | Generated lexer module (`lex` / `structural`, `K_*`, `S_*`, `IR`) |
| `grammar` | Always | LR(1) tables, `Prod`, `parse_kinds`, `choose_*`, `skip_*` |
| `Reader<'i>` | Always (unmoded) | Hand-written pull cursor with `next_*`, `peek_*`, `skip_*` |
| `semantics` | With `semantics;` | `Semantics<'i>` trait, `parse`, `parse_tokens_by_tape`, `fold`, `Parser` |
| `steps` | With `steps;` | Zero-sized typestate positions enforcing production order |
| `LANG` | With `lang;` | Const `parso::format::lang::Lang` byte automaton |
| `DSL` / `handle()` | Always (with `parso::dsl` visible) | Description text and lazily constructed `&'static Handle` |
| `description!` | Always (text `parser!`) | Macro used by other `parser!` blocks via `use` |
