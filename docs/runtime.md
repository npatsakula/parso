# Parsers at run time

What the macros take as tokens, a program can hold as a value: read from
text, printed, explained, run, and extended. `parso::dsl` is that, the
crate `parso-dsl`, above the engine and below the macros, which read
their input into the same values.

## One description

```rust
use parso::dsl::{handle::Handle, text};

let calc = text::parser(r#"calc {
    ws  = [' ' '\n'];
    Num = ['0'..='9']+;
    Id  = ['a'..='z']+;
    start expr;
    rule expr {
        left sum  { expr "+" expr = "add" }
        left prod { expr "*" expr = "mul" }
        Num = "num", Id = "id", "(" expr ")" = "paren",
    }
}"#)?;
```

The text is what `parser!` takes between its braces, to the token: the
loader is held to the macro's reader on every description in the
repository and on damaged ones. `text::lexer`, `text::bytes` and
`text::grammar` read what `lexer!` and `grammar!` take. A position in an
error is a byte of the text.

Every expansion carries its own text, `pub const DSL: &str`, so a parser
a crate was compiled with is had at run time by
`text::parser(parso_nix::grammar::nix::DSL)`.

| | |
|---|---|
| `print::parser` | the text a description would be written as; it reads back equal |
| `ebnf::parser` | the grammar for a person, tiers as layered rules; one way |
| `report::parser` | what it costs: how each token is scanned, the tables' sizes, why a lexer got no shapes, where a grammar stops being LR(1) |

## A handle

```rust
let handle = Handle::build(&calc)?;
let tree = handle.parse("a + 12 * (b + c)")?;
let root = tree.root();
assert_eq!((tree.rule(root), tree.label(root)), ("expr", "add"));
```

`Handle::build` refuses what `parser!` refuses, in its words: tokens that
overlap, a rule nothing reaches, an ambiguity with its witness. A handle
of a `lexer!` and a `grammar!` written apart is `Handle::from_parts`.

It reads as the emitted parser of the same description reads: the same
tokens at the same bytes, the same reductions, the same error at the
same byte in the same words, the same `nesting` limit. That is held on
JSON, TOML, Nix and MessagePack, on documents and on damaged ones.

A `Tree` has no types to give, so a node is known by names: `rule` and
`label` of a production, `children`, `span`; a token by `kind` and
`token_span`. A tier's production is its rule's. What `x?`, `x*`, `x+`,
a group and `sep` hold are children of the production they are written
in. Text a rule says, `"+"`, is no child. `events` is the tree as enter,
token, leave. `lex` is the tokens alone, and `tape` the reductions.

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
`keywords`, labels, `ignore`, rules. A rule the parser has gets the
productions; a tier of it is said by its name, `left prod { … }`, and
gets those. A mode the parser has gets the tokens. `ws`, `start` and
`nesting` are the parser's and are not said. The result is the handle of
the text with the statements added, and the handle extended is as it
was.

It is refused as a parser is, and `Refused::in_extension` says whether
the fault is at a byte of the extension's text: an ambiguity the new
production makes is, with its witness. Removing something is an edit of
the description, `Parser`'s fields being public, and no text.

Where no token is added the lexer is kept and only the grammar is built.

## What it costs

BENCHMARKS.md, "A parser built while a program runs". Nix's handle is
built in 0.2 s, three quarters of it the checks of the lexer's tokens
against each other; extended by a rule in 34 ms, by a rule that says new
text in 0.2 s.

A handle lexes by the lexer's IR, `parso_core::ir::LexIr`: each mode's
merged automaton, and for some states the way past them, a string's body
by a search for what ends it, a name's or a number's by a loop, a state
that accepts and leads nowhere ending its token at once. A way is a fact
of its state's row and is held to it, `LexIr::verify`; `PARSO_DUMP=ir`
prints a lexer's as it is built. By cycles it lexes at a half to seven
tenths of the emitted scanner on JSON and nine tenths on TOML and Nix;
(BENCHMARKS.md, "A handle lexes by the lexer's IR").

A lexer of text a macro expands has the same IR as a constant, `IR`
beside `DSL`: the tables written out, held to `verify` as the macro
expanded and not looked at again, with nothing built when a program
starts.

It walks the grammar's tables by `parso_core::ir_walk::ParseIr`: a cell
says a whole step, and a rule of one symbol that a state is left by
whatever comes next is written with the shift or the goto before it,
nothing read. Where the input is refused the walk says only at which
token, and the tables say what could have stood there. A parse is at
two and a half to three and a half times the emitted scanner and walk
on JSON (BENCHMARKS.md, "A handle walks the tables by cells that say a
whole step").

## Not here

- Typed results: a handle gives names, the macros types.
- A grammar that is not LR(1), which the forest engine of
  `parso_core::cfg` takes.
- The Rust the macros emit printed from the IRs, and a JIT: the next
  rungs of the plan.
- An IR of a lexer over bytes that counts, or of one whose whitespace
  is no set of ASCII: those are run by the engines of `parso_core`,
  which scan a token by the same automaton and keep their own loops
  around it.
