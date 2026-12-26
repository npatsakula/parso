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

## A description in a file

The same text may be a file of its own, which the macros read:

```rust
parso::parser!(pub file = "src/calc.parso");   // pub mod calc { … }
parso::lexer!(file = "src/words.lexer");
parso::grammar!(file = "src/lists.grammar");
```

The path is from the crate's `CARGO_MANIFEST_DIR`, and the file holds
what the braces would, `calc { … }`, comments and all; the visibility is
written before `file` as it is before a name. The expansion is the one
the braces have, and `include_str!`s the file, so cargo builds again
when it changes. A span cannot point into another file: where the
description is refused, the refusal is said at the macro as
`src/calc.parso:8:19: …` with the drawing over the file's text that
`parso check` prints (below), `parso-dsl` refusing it as the macro does.

| | |
|---|---|
| `print::parser` | the text a description would be written as; it reads back equal |
| `ebnf::parser` | the grammar for a person, tiers as layered rules; one way |
| `report::parser` | what it costs: each token's automaton, whether a scanner is emitted, the tables' sizes, where a grammar stops being LR(1) |

## A handle

```rust
let handle = Handle::build(&calc)?;
let tree = handle.parse("a + 12 * (b + c)")?;
let root = tree.root();
assert_eq!((tree.rule(root), tree.label(root)), ("expr", "add"));
```

`Handle::build` refuses what `parser!` refuses, in its words: tokens that
overlap, a rule nothing reaches, a name that is no rule and no token at
the name, an ambiguity with its witness, both its trees, where the LR(1)
tables stop and what to write instead, at the productions involved
(docs/errors.md, "A grammar refused"). The `parso_dsl::Error` has the
label, the other places, the notes and the help as data, and
`error.render(src, name, &Config)` draws it over the description's text.
An extension's `Refused` holds that error, its places rebased to the
extension's text where `Refused::side` is `Side::Extension`. A handle
of a `lexer!` and a `grammar!` written apart is `Handle::from_parts`.

It reads as the emitted parser of the same description reads: the same
tokens at the same bytes, the same reductions, the same error at the
same byte in the same words, the same `nesting` limit; the error is
`parso::Error`, every reader's. That is held on
JSON, TOML, Nix and MessagePack, on documents and on damaged ones.

A `Tree` has no types to give, so a node is known by names: `rule` and
`label` of a production, `children`, `span`; a token by `kind` and
`token_span`. A node is a `NodeId` and a token a `TokenId`, so one is
not taken for the other. A tier's production is its rule's. What `x?`, `x*`, `x+`,
a group and `sep` hold are children of the production they are written
in. Text a rule says, `"+"`, is no child. `events` is the tree as enter,
token, leave. `lex` is the tokens alone, and `tape` the reductions.

### A compiled parser's handle

A `parser!` in a crate that sees `parso::dsl` (the facade, or
`parso-dsl` as a dependency) has `handle()`, the parser as a handle:

```rust
let handle: &'static Handle = calc::handle();
```

It is made of what the macro baked, the description's `DSL`, the
lexer's `IR` and the grammar's LR(1) tables written out as text
(`parso_dsl::baked`), on the first call: nothing is proved or built
again. `Handle::build(&text::parser(calc::DSL)?)` checks the
description, builds the tables and proves the grammar unambiguous once
more: tests/tiers.rs's calculator 2.0 ms against 0.07 ms baked, Nix's
208 ms against 1.6 ms. The tables are the same tables, held so by
tests/file.rs and plan-lab's tests/handle.rs, and a baked handle extends
as a built one does. The text costs an expansion about as much as the
tables: 1.3 KB for the calculator, 66 KB for Nix's 2.45 MB. A crate
that sees no `parso::dsl`, as the format crates of this workspace,
has no `handle()`.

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

`parse` prints the tree as S-expressions, `Tree::sexpr`: a node
`(rule:label …)`, a token `(Kind "text")`, `@from..to` with `--spans`,
a node of tokens alone on one line — stable, for a snapshot. A syntax
error is drawn by `parso::diagnostic` over the input and exits 1; a
use that is wrong exits 2.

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

It is refused as a parser is, and `Refused::side` says whether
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

The scanner a macro emits is that IR printed as Rust,
`parso-macros/src/ir_arms.rs`: a state a block of code, its way and
then a `match` of the next byte by its row. A state one other leads to
is written inside that state's arm, a path of single bytes one compare;
a state several lead to is a labelled place, the places laid out as
nested blocks and loops so that a jump is a `break` or a `continue`,
and a knot of places with more ways in than one is a `match` of the
place, gone round. A way is a search for a string's end, up to six
bytes sought, words for a run of nearly any printable byte or of one
range past a token's start, and a byte a step for a name. The token
that ended is said where the code knows it and kept as the states are
passed elsewhere; an error is the IR's, cold. `#[plan(states = N)]`
before a lexer has N states of a mode as code and the rest walked by
the IR's tables, for tests; the macro's own budget is 256, which every
lexer of the repository is within. A lexer whose whitespace is no set
of bytes, or with a mode past the cap of merged states, has no such
code and is lexed by `IR` (BENCHMARKS.md, "XML's, TOML's and Nix's
scanners printed from their IR"). A counted byte lexer's headers are an IR too,
`CountedLexer::headers_ir`, whose whitespace is none: printed the same
way where a first byte doesn't settle a header, but for a prefix code
with no way in it, which is walked by a table a byte made of the same
automaton (docs/counted.md).

It walks the grammar's tables by `parso_core::ir_walk::ParseIr`: a cell
says a whole step, and a rule of one symbol that a state is left by
whatever comes next is written with the shift or the goto before it,
nothing read. Where the input is refused the walk says only at which
token, and the tables say what could have stood there. A parse is at
two and a half to three and a half times the emitted scanner and walk
on JSON (BENCHMARKS.md, "A handle walks the tables by cells that say a
whole step"). The walk a macro emits, `parse_kinds`, is the same cells
printed as Rust, `parso-macros/src/lr_arms.rs`, a state a `match` of the
token ("The emitted walk is printed from the IR"). What the IR is and
what a back end is handed of it: docs/ir.md.

## Back ends

What lexes for a handle and walks its tables is a back end,
`parso_core::ir_walk::Backend`: it is handed the `ParseIr` and a column
for each kind and gives a `CompiledWalk`, kinds to a tape or the token
refused; and the `LexIr` of a lexer of text and the kinds the grammar
ignores, and gives a `CompiledScan`, a text to its kinds and spans.
There are two.

```rust
let handle = Handle::build(&calc)?;                                   // the interpreter
let faster = handle.with_backend(Arc::new(Cranelift::new()));         // code: the same handle, its scan and walk made again
```

`Interp`, what `Handle::build` uses, lexes by the IR's automata and
walks the cells. It is safe Rust,
costs nothing to make, and is everywhere.

`parso_jit_cranelift::Cranelift`, the facade's `parso::jit` behind the
feature `jit`, compiles the tables with Cranelift as the handle is
built: a state is a block of code that branches on its token, a shift a
jump, a reduction a jump by the state under it. The walk is then at a
fifth of the interpreter's cycles and under the emitted walk's
(BENCHMARKS.md, "A handle's walk compiled by Cranelift"). The lexer is
compiled with it, one function of all its modes, a state a block and a
string's body passed by words: at a half to two thirds of the
interpreter's cycles and under the emitted scanner's instructions on
JSON ("A handle's lexer compiled by Cranelift"). A parse is then at
about a half of the interpreter's cycles on JSON and two thirds on Nix,
the fold being as it was. It costs 15 ms to compile JSON's lexer and
tables and 0.3 s Nix's, half as long again as building Nix's handle,
and over a megabyte of code for Nix. Take it
for a handle that is built once and reads much; leave it for one built
to read a line.

It is the one crate of parso with `unsafe`, and nothing depends on it
that did not ask: `parso-dsl` knows the trait and not the crate. The
code calls nothing and has a compare before every store and load, so
the tables are trusted for what is parsed and not for what memory is
touched; `Cranelift::checked()` runs Cranelift's verifier, keeps words
past each buffer and holds every walk to the interpreter's, a panic
where they differ. It compiles for aarch64 macOS. Elsewhere, and for
tables it will not take, it declines: the handle walks by the
interpreter and `Handle::declined` says why, of the walk and of the
scan. Whitespace that is no set
of bytes, a comment or a space past ASCII, is compiled as an automaton
of its own, and a mode past the cap of merged states as each token's
automaton run in turn, the longest kept. A lexer with a token or
whitespace that may be no bytes, which no lexer of parso's checks
lets through and only an IR made by hand has, or of more than 32,768
states in all, is declined the same way, its handle lexing by the
interpreter and walking by code: the code is a block a state, and past
that it is the compile that costs, not the lexing. A lexer over bytes
that counts is lexed by its engine, `CountedLexer`'s, under either, its
headers by their automaton. A handle extended keeps its back end, and
its scan and walk are compiled again.

A refused input is not lexed again: the scan stops at the token it
found none for, with its stack of modes, and the IR says why from
there, as the interpreter does. The walk says which token it refused;
the compiled walk is run again to the token before it with no end
said to follow, stops there and gives its stack, and the tables say
what could have stood there from that stack, the state the walk folded
on top put back as the tables have it (`ir_walk::refused`). A buffer
that fills stops the walk at the state it is in, nothing of its next
step done, and the walk is gone on with from its stack, as the scan
is from its frame.

## Not here

- Typed results: a handle gives names, the macros types.
- A grammar that is not LR(1), which the forest engine of
  `parso_core::cfg` takes.
- The compiled scan and walk in a process of the hardened runtime,
  which wants code mapped with `MAP_JIT` and Cranelift's JIT maps it
  without.
- Machines other than aarch64 macOS. x86_64 is next, Cranelift
  emitting it as well, but the code has its compares, its words read
  past a string's body and its jumps by table measured and held to the
  interpreter on this machine only, and none is written for a machine
  it is not run on.
- A counted lexer's frames, a count of bytes or items and an extent,
  as IR: its headers have one, the frames are `CountedLexer`'s engine,
  which no back end compiles.
