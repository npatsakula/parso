# Errors

Every reader in parso returns one error type, and every error can be
drawn for a person. These are two layers:

1. **`parso::Error`**, the error of a read. It is a pointer wide (a
   `Result<(), Error>` is one word), costs nothing until something is
   refused, and holds what went wrong as data.
2. **`parso::diagnostic`**, an error as a person reads it: a severity,
   a stable code, a message, labels on spans of the source, notes and
   a help, and a renderer that draws them. `Error` is one; so are the
   errors of building a lexer or a grammar, and a tool's own checks can
   be too.

## The error: data, not text

`Error::kind()` is an `ErrorKind`, and each kind holds its evidence.
The message is computed from it; only `Custom` holds free text.

| kind | holds | says |
|---|---|---|
| `Syntax` | `expected`, `found`, `contexts` | ``expected ',' or ']', found `}` while parsing `array` `` |
| `Eof` | `expected`, `open` | `expected ']', found end of input inside element `a`` |
| `Type` | `expected`, `found` | `expected a string, found a number` |
| `Range` | `value`, `target` | `70000 does not fit u16` |
| `Missing` | `field` | ``missing field `host` `` |
| `Unknown` | `what`, `name`, `nearest` | ``unknown field `hots`, perhaps `host` `` |
| `Duplicate` | `what`, `name`, `first` | ``key `a` given twice`` |
| `Limit` | `what`, `limit` | `nesting past the limit of 128` |
| `Io` | `kind`, `message` | the source's or sink's I/O error, as `write_to`, `read_from` and `Buffered` give it |
| `Custom` | `message` | what a hand-written read said |

`Expected` is what could have stood there: the grammar's `Names`, its
`Rules { rules, tokens }` where a rule stands for tokens, the
lexer's `Bytes` (a `ByteSet`, all 256 of them kept), a `Token` where a
lexer that reads characters does not say which, `More { count, unit,
of }` where a length ran past the input, or a `Rule` in words. `Found` is
`End`, the `Byte` the lexer stopped at, the input's `Text`, or something
`Named`. `Open` is what the input ended inside and where it opened;
`Context` a grammar rule in progress, where it started, its `production`
by the grammar's label where the reader knows, and whether it is the
input `whole`, the start rule from the first token.

Beside the kind, an error has a `span()` of bytes and a `path()` of
fields and indexes, outermost first, which a derive puts on in its
`map_err` only, on the way out of a failed read:

```rust
use parso_json::ReadJson;

#[derive(ReadJson)]
struct Server { host: String, port: u16 }
#[derive(ReadJson)]
struct Config { servers: Vec<Server> }

let text = r#"{"servers": [{"host": "a", "port": 80}, {"host": "b", "port": 70000}]}"#;
let e = parso_json::read::<Config>(text).unwrap_err();
assert!(matches!(e.kind(), parso::ErrorKind::Range { value, target } if value == "70000" && target == "u16"));
assert_eq!(e.path_text(), "servers[1].port");
assert_eq!(e.to_string(), "at `servers[1].port`: 70000 does not fit u16 (byte 62)");
let at = e.line_col(text.as_bytes()).unwrap(); // line 1, column 63; 62 in UTF-8 bytes and in UTF-16 units
```

`Display` is one line: `syntax error at byte N: …` for a syntax error,
`… at byte N` for the rest, and `at `path`: … (byte N)` under a path.
The same text comes from JSON, TOML, MessagePack, CBOR and BSON for
the same refusal (`tools/facade-check/tests/errors.rs` holds them to
it).

A reader made by `parser!` or by a runtime `Handle` says what the
grammar was parsing where it refused, the rules in progress, innermost
first, found by finishing the parse the tables' shortest way on the
error's cold path; the innermost by its production where it has a
label, and the start rule from the first token, the input as a whole,
not at all (it stays in `contexts`). What could have stood there is said
as the rule it is where a rule begins with those tokens: of the rules
the state that would shift them goes on by, the one of most tokens, and
of those the outermost by left corners; a rule with a `label` is said in
its label's words, and a helper the grammar made of a `*`, `?` or group
never:

```rust
// calc's grammar: `expr`, `term`, `atom`, as examples/calc.rs has it.
let e = calc::parse("2 * (3 + )").unwrap_err();
assert_eq!(
    e.to_string(),
    "syntax error at byte 9: expected `term`, found `)` while parsing `add` (`expr`) in `atom` in `term`"
);
```

The errors of *building* a parser stay their own types, for they are
about a grammar and not an input: `LexCtorError`, `CfgError`,
`AmbiguityError`, `Ambiguity` and `PrintError`, each a `Diagnostic`.

## A grammar refused

Each refusal of a description is one of the laws in `docs/dsl.md` ("The
laws") failing, shown on an input: two tokens that read one text, a token
printed before whitespace that lexes back as another, a text with two
trees, a place where the LR(1) tables stop.

`grammar!` and `parser!` take only a grammar they prove unambiguous,
and say why they refuse one in the words it is written in: a tier is its
rule, `x*`, `sep(x, ",")` and a group `( … )` are what they are, a
terminal is its spelling, and nothing the lowering makes (`expr$lvl2`,
`list$rep3`, a private character a parser's text became) is said. The
error stands on the production at fault, a second one on the other
production where there are two, with notes and a help after the message:

```text
error: the grammar is ambiguous: `Num '+' Num '+' Num` parses to two or more trees
       note: it is read as
           Num '+' (Num '+' Num)
         and as
           (Num '+' Num) '+' Num
       note: one token of lookahead does not decide: after `e '+' e`, with '+' next, the LR(1) tables can
           end `e → e '+' e` ("add")
         or
           read '+', going on in `e → e • '+' e` ("add")
       note: the DSL takes only grammars it proves unambiguous; `parso_core::cfg::Grammar` with the forest engine is the permissive tier
       help: say how "add" groups by a tier at the head of `rule e { … }`: `left { e "+" e = "add" }` groups it to the left, `right { … }` to the right, and `none { … }` not at all
 --> examples/refuse_parser_ambiguous.rs:9:23
  |
9 |             e "+" e = "add",
  |                       ^^^^^
```

The trees are the two parses of the shortest sentence the search found,
a production in parentheses (each with its label, `add(…)`, where the
parentheses alone show the two alike). The second note is where the
LR(1) construction stops: what is read to there, the token next, and its
two moves, a production ending or the token read on in another. The help
is a tier where the productions are operators of one rule (an infix,
`e "+" e`; a prefix, `"not" e`, which goes in a `right` tier; a
postfix), one of two productions written the same twice, and otherwise
which productions to rewrite. A grammar no proof clears and no sentence
of two trees refutes, a dangling `else`, says the conflict the same way,
on both productions (`tools/refusals/examples/refuse_parser_dangling_else.rs`).
A rule derived of itself again — `a` by `a = "again"`, by `s s` beside an
empty `s`, by `( Id? )*` — is refused as a cycle, on the productions that
come back: "the grammar has a cycle: `a` derives `a` again through `a → a`
("again")". An exact terminal no `terminal` declares is refused at the
character, "'+' names no token: say `terminal '+' = Plus;`" — `Plus` the
token the lexer spells, where a handle is built of a lexer and a grammar
written apart, `…` where a `grammar!` does not see the lexer — and `skip`
or `choose` of no rule, or twice, and a lexer with no tokens are refused
of a handle as of a macro, in the same words.

A name a rule says that is no rule and no token is an error under the
name. A `parser!` knows its lexer's tokens: "`tail` is no rule and no
token of the lexer". A `grammar!` does not see what another macro made,
and asks the lexer for each token it names by the lexer's `IsToken`,
whose answer for a name it has no token of is the error, under the name:

```text
error[E0277]: `tokens::Number` is no token of the lexer `Vocab`
  --> examples/refuse_grammar_unknown_token.rs:16:20
   |
16 |             Id '+' Number = "add",
   |                    ^^^^^^ no token of `Vocab`
   |
help: the trait `IsToken<15844593289091614927823962608919207632>` is not implemented for `Number`
   = note: the lexer `Vocab` makes `Id` and `Plus`
```

The help line rustc adds to a trait's own message says the trait and the
key of the name, which is what remains of the mechanism. Two names are
still asked of the lexer by its constants, and a wrong one is first said
by rustc as a value it cannot find: a `terminal '+' = Plsu;` (its
spelling, `S_Plsu`, before "`Plsu` is no token of the lexer `Vocab`"),
and in a `grammar!` with `ast;` an `ignore Remark;` (`K_Remark`).

`parso_dsl::Handle::build` refuses the same description for the same
reasons, and its `parso_dsl::Error` has them as data: `message`, the
`label` at `at`, other `labels`, `notes` and `help`; `Display` is the
message with the notes and help after it, `error.render(src, name,
&Config)` draws it over the description's text:

```text
Error[parso::refused]: the grammar is ambiguous: `'not' Id 'and' Id` parses to two or more trees
   ,-[logic.parso:6:21]
   |
 6 |         e "and" e = "and",
   |                     --^--
   |                       `-- a production of a tree of it: `e → e 'and' e` ("and")
 7 |         "not" e = "not",
   |                   --^--
   |                     `-- a production of another tree of it: `e → 'not' e` ("not")
   |
   | Note: it is read as
                ('not' Id) 'and' Id
              and as
                'not' (Id 'and' Id)
   | Note: one token of lookahead does not decide: after `'not' e`, with 'and' next, …
   | Help: put them in tiers at the head of `rule e { … }`, …: `left { e "and" e = "and" } right { "not" e = "not" }`; …
---'
```

(`core/dsl/tests/handle.rs` `a_refusal_is_drawn_over_the_description`.)

## Going on past an error, and a catalogue of messages

`parso::recover` parses on past each error from a grammar's tables
alone, as an emitted parser has them (`__parso_tables()`, cold and
emitted for every LR grammar); every `parser!` without `no_ast;`, and every `grammar!`
with `ast;`, has it as `parse_recovering(text)` beside `lossless(text)`,
both the runtime's `recover::Grammar` that the grammar emits as
`RECOVER`. Where the tables refuse a token the repair is the fewest
edits there, each putting in a token the state
takes or leaving out the one refused, after which the next three tokens
are taken: CPCT+'s search cut to edits at the error, at most three edits
and 20,000 ways tried; inserting is tried before deleting. Where none is
found the parse stops there. Nothing of it runs for an input the tables
take: a parse that succeeds never calls it, and one refused calls it
after.

`Tables::catalogue` is Menhir's `.messages`: each entry an example
sentence, refused at its end, and a message said of every error found
in the state that sentence is refused in. It is checked as it is built:
an entry taken whole, refused before its end, or refused in the state of
an entry before it is said and left out, and a test holds the list of
such to nothing. The message is the error's `help` (`Error::with_help`),
which `Display` puts after the message and a diagnostic draws as its
help.

Nix has both. `parso_nix::parse("let a = 1; a")`:

```text
Error[parso::eof]: expected '.' or '=', found end of input inside `bind`
   ,-[a.nix:1:13]
 1 | let a = 1; a
   |            ^^
   |            |`-- expected '.' or '='
   |            `-- `bind` opened here
   | Help: a `let` ends with `in` and the body its bindings are for: `let a = 1; in a`
```

`parse_recovering(text)` gives every error, 32 at most, in order in a
`Vec<Error>`, each with the repair as its help (`the parse went on as
if: insert ']' here`), or where a catalogue is given its message
(`RECOVER.recovering(text, parse(text), Some(catalogue), …)`, as
`parso_nix::parse_recovering` reads it), and where every one was repaired the
typed tree and the lossless tree of the text as repaired: a token put in
is there of no bytes where it would stand (`Lossless::missing`), one
left out is trivia marked `skipped`, so the lossless tree still prints
back the text. The typed tree has no error node of its own: a token put
in is a payload of `""`. Over nixpkgs with one random edit a file, of
11,816 files refused 6,542 are repaired whole, 13,110 errors said, each
repaired tree printing back its text.

## The diagnostic layer

```rust
pub trait Diagnostic {
    fn severity(&self) -> Severity { Severity::Error }   // Error, Warning, Note
    fn code(&self) -> Option<&str> { None }               // "parso::syntax"
    fn message(&self) -> Cow<'_, str>;
    fn primary(&self) -> Option<Label> { None }           // Label { span, message }
    fn labels(&self) -> Vec<Label> { Vec::new() }
    fn notes(&self) -> Vec<Cow<'_, str>> { Vec::new() }
    fn help(&self) -> Option<Cow<'_, str>> { None }
}
```

`Error`'s codes are stable: `parso::syntax`, `parso::eof`,
`parso::type`, `parso::range`, `parso::missing`, `parso::unknown`,
`parso::duplicate`, `parso::limit`, `parso::io`, `parso::custom`. Its primary label is
on its span; an `Eof` has a second label, "opened here", on what is
still open; a `Duplicate` one on the first occurrence; a syntax error
one, "in this `list` (`expr`)", where the innermost rule it was in
began, and the rules it was in as one note, "while parsing `list`
(`expr`) in `bind`", the message saying neither; the path is a note; an
`Unknown` with a near name has the help "did you mean `host`?". Nix's
`{ x = 1 + * 2; }`:

```text
Error[parso::syntax]: expected `expr`, found `*`
   ╭─[in.nix:1:11]
   │
 1 │ { x = 1 + * 2; }
   │       ┬   ┬
   │       │   ╰── expected `expr`
   │       ╰── in this `add` (`expr`)
   │
   │ Note: while parsing `add` (`expr`) in `bind`
───╯
```

`diagnostic::render(&diag, src, name, &Config)` draws it, in the
layout of `ariadne`, with no dependency; TOML's table defined twice:

```text
Error[parso::duplicate]: table `server` given twice
   ╭─[in.toml:4:2]
   │
 1 │ [server]
   │ ┬
   │ ╰── first given here
   ┆
 4 │ [server]
   │  ┬
   │  ╰── given again here
───╯
```

A span of many lines is bracketed at the left, lines far apart are cut
with `┆`, a column counts characters (a tab four), and notes and help
come last; an unknown name with a near one ends in `Help: did you mean
`host`?`. `tools/facade-check/tests/errors.rs` holds this page's examples
to what the code says. `Config { color, unicode }` is Unicode without colour by
default; `Config::ascii()` draws in `-|,`'` for a log.

An unknown key is drawn under the key, and its path, a note, stops at
the map it is in: `Error::path_said` is `path_text` without a last
segment that is the unknown name itself, which the message says
already, and `Display` and the note say that one.

With the feature `ariadne` (`=0.6.0`), `diagnostic::to_ariadne(&diag,
name)` gives an `ariadne::Report`; with `miette` (`=7.6.0`),
`diagnostic::to_miette(&diag, src, name)` a `miette::Diagnostic`. Both
are off by default, and the facade forwards them.
