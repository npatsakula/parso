# Parsers at run time

What the macros take between their braces, a program can also hold as a
value: read from text, printed, checked, run and extended. `parso::dsl`
(the crate `parso-dsl`) is that; the macros read their input into the same
values. The language itself is in `docs/dsl.md`.

## A description

```rust
use parso::dsl::{handle::Handle, text};

let calc = text::parser(r#"calc {
    ws  = [' ' '\n'];
    Num = ['0'..='9']+;
    Id  = ['a'..='z']+;
    Comment = '#' [^'\n']*;
    start expr;
    ignore Comment;
    rule expr {
        left sum  { expr "+" expr = "add" }
        left prod { expr "*" expr = "mul" }
        Num = "num", Id = "id", "(" expr ")" = "paren",
    }
}"#)?;
```

`text::parser` reads what `parser!` takes; `text::lexer`, `text::bytes` and
`text::grammar` read what `lexer!` and `grammar!` take. A position in an
error is a byte of the text. Every expansion carries its own text as
`pub const DSL: &str`, so a parser compiled into a crate is also available
at run time, e.g. `text::parser(parso::nix::grammar::nix::DSL)`.

| function | returns |
|---|---|
| `print::parser` | the text of a description; it reads back equal |
| `ebnf::parser` | the grammar for a reader, tiers as layered rules |
| `report::parser` | each token's automaton, whether a scanner is emitted, the tables' sizes, where a grammar stops being LR(1) |

A description may come from anyone: its lexer is built or refused in
bounded time and memory, under a second and 150 MB for the shapes of
`core/dsl/tests/hostile.rs`. Brackets nest at most 128 deep, a part takes at
most four postfixes, a count `{n}` is at most 1024, and a lexer's
expressions come to at most 2¹⁸ parts with what their names stand for put
in, a class counting a part for each eight characters it names. A token
can still be short and its automaton exponential, `['a' 'b']* 'a' ['a'
'b']` and twenty more: the checks and the automata of one lexer do at most
2²⁰ nodes of derivatives (`parso_core::re::bounded_by`), ten times what
the largest lexer of this workspace's formats does, and past that it is
refused.
The core constructors, `Lexer::new` and the others, hold to 2²².
The grammar side of `Handle::build`, the LR(1) tables and the proof of a
grammar that is not LR(1), does at most 6.4M units of work, ten times what
the Nix grammar's tables take; past it the grammar is refused, "building
the grammar is past the limit of work". `parser!` is not held to it.

## A description in a file

```rust
parso::parser!(pub file = "src/calc.parso");   // pub mod calc { … }
parso::lexer!(file = "src/words.lexer");
parso::grammar!(file = "src/lists.grammar");
```

The path is relative to the crate's `CARGO_MANIFEST_DIR`, and the file
holds what the braces would, `calc { … }`. The expansion is the same as
with braces and includes the file, so cargo rebuilds when it changes. A
refusal is reported at the macro as `src/calc.parso:8:19: …`, drawn over
the file's text as `parso check` draws it.

## A handle

```rust
let handle = Handle::build(&calc)?;
let tree = handle.parse("a + 12 * (b + c)")?;
let root = tree.root();
assert_eq!((tree.rule(root), tree.label(root)), ("expr", "add"));
```

`Handle::build` refuses what `parser!` refuses, with the same messages:
tokens that overlap, a rule nothing reaches, an unknown name, an ambiguity
with an input that has two trees, where the tables stop being LR(1)
(`docs/errors.md`). The `parso_dsl::Error` carries its label, other places,
notes and help as data, and `error.render(src, name, &config)` draws it over
the description. `Handle::from_parts` builds a handle of a lexer and a
grammar written apart.

A handle reads as the code `parser!` emits for the same description: the
same tokens at the same bytes, the same reductions, the same error at the
same byte with the same message, the same `nesting` limit. Its errors are
`parso::Error`. The tests hold this on JSON, TOML, Nix and MessagePack, on
documents and on damaged ones.

A `Tree` has no types to give, so a node is known by names: `rule` and
`label` of its production, `children`, `span`; a token by `kind` and
`token_span`. Nodes are `NodeId`s and tokens `TokenId`s. A production in a
tier belongs to its rule. What `x?`, `x*`, `x+`, a group and `sep` hold are
children of the production they are written in; text a rule writes, `"+"`,
is not a child. `events` gives the tree as enter, token, leave; `lex` the
tokens alone; `tape` the reductions; `sexpr` an S-expression.

Two round trips of the laws (`docs/dsl.md`) are a handle's too. `print`
gives the text of tokens, each its kind and its bytes, that lexes back to
them — a mode's separator, the smallest of its whitespace, between two
tokens lexed in it — or `None` where a text is not of its kind, an `if`
read as an identifier, a kind not the lexer's, or a mode left open: the
rule of `parso_core::ir::LexIr::print`. `lossless` gives the tree with
every token in it, the ones no rule sees and the bytes between them as
trivia, which prints the input back byte for byte: a node a production as
the grammar was lowered, `expr$lvl1` a tier's node of its own, a token the
lexer's kind, read through `Rules`. It is refused as `parse` refuses, with
the same words, and built where a typed tree is past its `nesting`, as an
emitted `lossless` is; and it is the tree the emitted `lossless` gives for
the same description, the lab's tests holding their S-expressions equal on
JSON, TOML and Nix.

```rust
let text = "a + 12 * (b) # the rest";
let tree = handle.lossless(text.as_bytes())?;
assert_eq!(tree.print(), text.as_bytes());
assert_eq!(tree.sexp().lines().next(), Some("(expr:add"));
// `Num` is 4 and `Id` 5 in `handle.kinds()`; the separator is `'\n'`.
assert_eq!(handle.print(&[(4, b"12"), (5, b"a")]).as_deref(), Some(&b"12\na"[..]));
assert_eq!(handle.print(&[(5, b"12")]), None);
```

### A compiled parser's handle

Every `parser!` in a crate that sees `parso::dsl` has `handle()`:

```rust
let handle: &'static Handle = calc::handle();
```

It is made on the first call from what the macro already built and baked
into the binary (the description, the lexer's IR and the LR(1) tables as
text), so nothing is checked or built again. A baked handle extends as a
built one does.

## The `parso` command

`parso-cli` is a command over a description in a file:

```text
$ parso check calc.parso
calc.parso: `calc` is built: 16 tokens, 1 rules
$ parso check ambiguous.parso          # exit 1, the refusal drawn on stderr
Error[parso::refused]: the grammar is ambiguous: `Num '+' Num '+' Num` parses to two or more trees
   ╭─[ambiguous.parso:8:19]
 8 │         e "+" e = "add",
   …
$ parso report calc.parso              # parso_dsl::report
$ parso ebnf calc.parso                # parso_dsl::ebnf
$ echo '1+2' | parso parse calc.parso - --spans
(expr:add @0..3
  (expr:num @0..1 (Num @0..1 "1"))
  (expr:num @2..3 (Num @2..3 "2")))
```

`parse` prints the tree as S-expressions (`Tree::sexpr`), stable enough for
snapshots. A syntax error is drawn over the input and exits 1; a wrong use
of the command exits 2.

## Extending

```rust
let more = handle.extend(r#"more {
    Str = '"' [^'"']* '"';
    rule expr {
        left prod { expr "%" expr = "rem" }
        Str = "str", call = "call",
    }
    rule call { Id "(" sep(expr, ",") ")" = "of" }
}"#)?;
```

An extension is statements of the same language: tokens, `let`s, modes,
`keywords`, labels, `ignore`, rules. A rule the parser has gets the new
productions; a named tier, `left prod { … }`, gets those; a mode gets the
tokens. `ws`, `start`, `nesting`, `no_ast`, `output`, `silent`, `choose`,
and `skip` belong to the parser and cannot be given in an extension. The result is a new handle; the original is unchanged. Where no
token is added the lexer is reused and only the grammar is built.

An extension is refused as a parser is, and `Refused::side` says whether
the fault is in the extension's text, with positions relative to it.
Removing something is an edit of the description (`Parser`'s fields are
public), not an extension.

## Including

```rust
let date = text::parser(r#"date { … }"#)?;
let whole = text::parser_with(r#"conf {
    use date as d;
    ws  = [' '];
    Key = ['a'..='z']+;
    start entry;
    rule entry { key:Key "=" on:d_date }
}"#, &|name| (name == "date").then(|| date.clone()))?;
let handle = Handle::build(&whole)?;
```

A `use` names a parser the reader resolves, and includes it under its
alias: the rule `date` of `d` is `d_date`, its token `Year` is `DYear`,
a `let`, a tier or a mode `d_<name>`. What no rule of this parser
reaches is left out, and what the parser included ignores is ignored
here too; the whole is checked as one parser — the union's lexer and
grammar are built and proved like any parser's, so a token that
overlaps one of this parser's, or a grammar made ambiguous by the
rules, is refused as this parser's own would be. A refusal inside the
parser included is drawn at the `use`, with a note of the line there
in it: `note: in `d`: `Year = digit digit digit digit;``. `d`'s `ws`,
`start` and `nesting` are its own and are not included; its tokens are
parted by this parser's whitespace, which must be what parted them
there — where it is not, enter the language by a mode instead:
`use date as d in mode;` joins its tokens to that mode, the mode's
`ws` its own. `text::parser` refuses a `use`, having no reader to give
one: `Parser::include` is the same without the text.

## Back ends and cost

A handle lexes by the lexer's IR (`parso_core::ir::LexIr`) and walks the
grammar's tables by the parser's IR (`parso_core::ir_walk::ParseIr`), or by
its structured `parso_core::walk_ir::WalkIr` when the back end requests it
via `Backend::wants_walk_ir` (which `Cranelift` compiles through
`Backend::walk_structured`). What runs them is a back end,
`parso_core::ir_walk::Backend`:

| back end | what it is | when to use it |
|---|---|---|
| `Interp` | interprets the IR; safe Rust, nothing to build, every platform | the default; a handle built to read a little |
| `parso::jit::Cranelift` (feature `jit`) | compiles the scan and the walk to machine code while the program runs; `aarch64` and `x86_64` on Linux and macOS, declines elsewhere and falls back to the interpreter | a handle built once that reads a lot |

```rust
let faster = handle.with_backend(Arc::new(Cranelift::new()));
if let Some(why) = faster.declined() { eprintln!("interpreted: {why}"); }
```

BENCHMARKS.md has the current figures: building Nix's handle is about 870
million instructions, most of it the lexer's checks and the LR tables;
a parse by Cranelift takes roughly half to two thirds of the interpreter's
instructions, and the code `parser!` emits is faster still. Compiling with
Cranelift takes about 14 ms for JSON and 250 ms for Nix.
`parso-jit-cranelift` is the one crate with `unsafe`; its compiled code
bounds-checks every load and store, and `Cranelift::checked()` also runs
each walk against the interpreter. `docs/ir.md` describes the IR and what
a back end receives.

## Not here

- Typed results: a handle gives names, the macros give types.
- A grammar that is not LR(1). A handle parses by LR(1) tables only, and
  refuses one, even one proven unambiguous, at the two productions the
  next token does not decide between.
- Compiled code under the hardened runtime, which requires memory mapped
  with `MAP_JIT`.
- Cranelift on targets other than `aarch64` and `x86_64` on Linux and macOS.
- A counted lexer's frames as IR: their headers have one, the frames are
  the counted engine's, which no back end compiles.
