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
| `Custom` | `message` | what a hand-written read said |

`Expected` is what could have stood there: the grammar's `Names`, its
`Rules { rules, tokens }` where a rule stands for tokens, the
lexer's `Bytes` (a `ByteSet`, all 256 of them kept), `More { count, unit,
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
the same refusal (`parso-facade-check/tests/errors.rs` holds them to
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
`parso::duplicate`, `parso::limit`, `parso::custom`. Its primary label is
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
`host`?`. `parso-facade-check/tests/errors.rs` holds this page's examples
to what the code says. `Config { color, unicode }` is Unicode without colour by
default; `Config::ascii()` draws in `-|,`'` for a log. `Diagnostics` is
an ordered collection of them, sorted by place on asking.

`diagnostic::lsp_range(src, span)` gives a span as an editor's protocol
counts it: the line from 0 and the character in UTF-16 units, the
fields of `lsp_types::Range` without depending on it.

With the feature `ariadne` (`=0.6.0`), `diagnostic::to_ariadne(&diag,
name)` gives an `ariadne::Report`; with `miette` (`=7.6.0`),
`diagnostic::to_miette(&diag, src, name)` a `miette::Diagnostic`. Both
are off by default, and the facade forwards them.
