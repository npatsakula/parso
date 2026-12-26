# The language of `lexer!`, `grammar!` and `parser!`

parso builds a lexer and an LR(1) parser from a description. The same
description language is read by three macros and, as text, while a program
runs:

- `lexer!` takes tokens and gives a lexer;
- `grammar!` takes rules over the tokens of a `lexer!` and gives a parser;
- `parser!` takes both in one body, with rules that write punctuation and
  keywords as the text they are, and gives a typed tree. It is what most
  users want.
- `parso::dsl::text::parser` reads the body of a `parser!` from a string and
  `parso::dsl::handle::Handle` runs it (see "At run time" below and
  `docs/runtime.md`).

Every description is checked as it is built. A lexer whose tokens could be
read two ways, or a grammar that is ambiguous or not LR(1), is a compile
error (or an `Err` at run time) that shows the input where it goes wrong.

This page is also `parso::guide::language` in the API documentation, where
every example is compiled and run as a test.

## A first parser

```rust
parso::parser! {
    calc {
        ws  = [' ' '\n'];
        Num = ['0'..='9']+;
        start expr;
        rule expr {
            left { expr "+" expr = "add", expr "-" expr = "sub" }
            left { expr "*" expr = "mul" }
            Num          = "num",
            "(" expr ")" = "paren",
        }
    }
}

use calc::{Expr, ExprKind};

fn eval(e: &Expr) -> i64 {
    match &e.kind {
        ExprKind::Add(a, b) => eval(a) + eval(b),
        ExprKind::Sub(a, b) => eval(a) - eval(b),
        ExprKind::Mul(a, b) => eval(a) * eval(b),
        ExprKind::Num(text) => text.parse().unwrap(),
        ExprKind::Paren(inner) => eval(inner),
    }
}

let tree = calc::parse("2 * (3 + 4) - 1").unwrap();
assert_eq!(eval(&tree), 13);
assert_eq!(tree.span().range(), 0..15);

let error = calc::parse("2 * (3 +").unwrap_err();
assert_eq!(error.offset(), Some(8));
```

`parse` returns the tree or a `parso::Error` (`docs/errors.md`). The module
`calc` holds the tree's types, `parse`, and the parts it is made of:
`calc::token` (the lexer) and `calc::grammar` (the parser).

## Tokens

A lexer is a name, then statements ending in `;`:

```text
ws    = [' ' '\t' '\n'];         whitespace between tokens (required at the top level)
Name  = expression;              a token; its kind is its declaration order
let n = expression;              a named piece of a token, not a token itself
keywords;                        a one-text token is removed from every other token
comment "#";                     a line comment
comment "/*" "*/";               a block comment, not nested
mode name { … }                  a mode: tokens of its own (below)
```

Expressions, from loosest to tightest:

| syntax | meaning |
|---|---|
| `a \| b` | either |
| `a - b` | what `a` matches and `b` does not |
| `a b` | `a` then `b` |
| `a*`, `a+`, `a?` | repetition, one or more, optional |
| `a{n}`, `a{m..=n}`, `a{m..n}` | exact or bounded repetition (up to 1024) |
| `any` | any single character (reserved in text lexers) |
| `"let"` | that text; `"select"i` matches it in any ASCII case |
| `'x'` | one character |
| `['a'..='z' '_']` | a class of characters and ranges; `[^'"' '\\']` its complement |
| `( … )` | a group |
| `digit` | a piece named by an earlier `let` |

Each token is the longest match at the input's position. No order between
tokens decides anything: the lexer is checked, as it is built, to be
*reversible*, so that printing its tokens with the separator between them
lexes back to the same tokens. The checks refuse:

1. a token or whitespace that matches the empty string;
2. two tokens that match the same text (use `-` or `keywords;`);
3. a token and whitespace where one can begin the other;
4. whitespace that does not match the separator, its smallest character,
   which printing puts between tokens;
5. a token that, followed by the separator, can be extended into the start
   of another token, so that two printed tokens would lex back as one;
6. whitespace that matches the separator followed by more characters.

The refusal names the tokens involved and a text that shows the problem.

```rust
parso::lexer! {
    Words {
        ws = [' ' '\n'];
        keywords;
        let digit = ['0'..='9'];
        Let   = "let";
        Ident = ['a'..='z'] ['a'..='z' '0'..='9']*;
        Int   = digit+;
        Float = digit+ '.' digit+;
        Eq    = "=";
    }
}

use words::Words;
let tokens = words::lex("let x1 = 2.5").unwrap();
let kinds: Vec<_> = tokens.kinds.iter().map(|&k| words::kind_of(k as usize)).collect();
assert_eq!(kinds, [Words::Let, Words::Ident, Words::Eq, Words::Float]);
assert_eq!(tokens.spans[1], (4, 6));
```

`lexer! { Words { … } }` emits the module `words` with the enum `Words`, a
variant a token, and `lex(&str)`, which returns every token at once as kinds
and byte spans (a lexer with modes has `structural` instead), `next_token` and `ahead` for reading one token at a time,
`K_<Token>` constants (the kind of each token as a `u8`), `S_<Token>` (the
text of a token that is one text) and the lexer's IR (`IR`, see
`docs/ir.md`). A kind fits a byte: an emitted lexer has at most 254 tokens.

With `keywords;`, a token that is a single text, such as `Let = "let"`, is
taken out of every other token that matches it, so `Ident` above means
`['a'..='z'] ['a'..='z' '0'..='9']* - "let"`. `"let1"` is still an `Ident`.

In `parser!`, text a rule writes, `"if"`, is taken out of every token that
matches it without `keywords;`: a rule that says `"if" expr` makes `if` a
keyword and no longer a name. A token declared as text and said only by its
name, `Kw` beside `Id = ['a'..='z']+`, is not, and the two are refused as a
lexer's are, the text they share shown, unless `keywords;` is written.

`comment "#";` is a line comment: the token `Comment`, which opens a mode
with the comment's text up to the end of the line. `comment "/*" "*/";` is a
block comment, one token. `parser!` ignores both kinds; with `lexer!` they
are ordinary tokens.

## Modes

Some tokens depend on what came before: a string with interpolations, a
nested comment, XML's text between tags. A mode is a set of tokens with its
own whitespace; a token can enter or leave one.

```rust
parso::lexer! {
    pub Tpl {
        ws = [' ' '\n'];
        Ident  = ['a'..='z']+;
        LBrace = "{" => push main;
        RBrace = "}" => pop;
        Tick   = "`" => push text;

        mode text {
            End    = "`" => pop;
            Interp = "${" => push main;
            Dollar = "$";
            Chars  = [^'`' '$']+;
        }
    }
}

use tpl::Tpl;
let tokens = tpl::structural("`a ${ b } c`").unwrap();
let kinds: Vec<_> = tokens.kinds.iter().map(|&k| tpl::kind_of(k as usize)).collect();
assert_eq!(kinds, [Tpl::Tick, Tpl::Chars, Tpl::Interp, Tpl::Ident, Tpl::RBrace, Tpl::Chars, Tpl::End]);
```

- `main` is the top level, where lexing starts.
- `=> push m` enters mode `m`; `=> pop` returns to the mode that pushed the
  current one, so `}` closes both `{` and `${`; `=> goto m` replaces the
  current mode, so a sequence of modes (tag, content, end tag) holds one
  stack slot.
- A mode with its own `ws` skips that whitespace. A mode without `ws` is
  *raw*: nothing is skipped, and its tokens touch, as in a string body.
- An input that pops at the top level, or ends inside a mode, is refused.
- Kinds are numbered across all modes in first-appearance order.
- A token name may be declared in more than one mode if every declaration
  matches the same language. Shared tokens share one flat kind while keeping
  mode-specific transitions (for example, `=> pop` in one mode and staying
  in another). Duplicate token names within the same mode are refused.

The checks above hold per mode, and check 5 also follows the tokens that
can come next through raw modes. That keeps the lexer reversible: printing
replays the transitions and puts a mode's separator before each token
(none in a raw mode), and lexing the printed text holds the same mode stack
as lexing the original, so a different token would have to cross the first
separator printing inserted, which check 5 rules out. Two raw tokens that
touch, `Chars("a") Chars("b")`, print as one `Chars`; printing re-lexes its
output and returns `None` for such a sequence. The mode stack is on the heap, so deep
nesting costs memory, not the call stack.

## Lexers over bytes

`bytes` before the name makes a lexer of a binary format: tokens are byte
patterns, nothing is skipped, and a token's header can say how many bytes
or tokens follow it (`bytes(n)`, `items(n)`, `extent(n)`), with `n` read
from the header. The containers' ends are tokens of no bytes, so the
grammar over them is an ordinary one. MessagePack, CBOR, BSON, DER and
protobuf are written this way; `docs/counted.md` describes the syntax.

## Rules

```text
start rule;                      the rule the input is
rule name { productions }        a rule (optional prefix: `silent`, `choose`, `skip`, and inline `"label"`)
label Token = "a number";        how an error names a token, or a rule
ignore Comment, Space;           tokens no rule sees (or inline `ignore Name = …;` in `parser!`)
silent rule_a, rule_b;           rules whose values are not carried in `semantics;`
nesting 512;                     how deep a tree may nest (text `parser!` defaults to 512; `nesting unlimited;` opts out; `bytes` parsers use runtime `Limits::depth`, default 512)
no_ast;                          omit the typed `ast` module in `parser!`
tables;                          LR tables as data rather than code
lang;                            the language it reads, as `LANG`
```

A rule is a list of productions, each `symbols = "label",`. The label names
the production in the tree and in errors. A rule with one production may
leave out its label. The labels `$next` and `$action` are reserved for
productions the grammar generates.

Symbols:

| syntax | meaning |
|---|---|
| `Num` | a token, by its name |
| `"+"`, `'+'` | in `parser!`, the token whose text this is |
| `expr` | a rule |
| `x?`, `[ x y ]` | optional |
| `x*`, `x+` | repetition |
| `sep(x, ",")`, `sep1(x, ",")` | `x` separated by `","`, possibly empty or at least one |
| `sep_trailing(x, ",")`, `sep1_trailing(x, ",")` | the same, a separator after the last allowed |
| `( a \| b )` | a choice; `( a = "plus" \| b = "minus" )` names its alternatives |
| `name:x` | a named field in the tree |
| `@name` | with `semantics;`, a typed action after the symbols before it |

### Operators

A rule may start with *tiers*, `left { … }`, `right { … }` or
`none { … }`, from the loosest binding to the tightest, followed by the
productions that are in no tier (the operands):

```rust
parso::parser! {
    ops {
        ws  = [' '];
        Num = ['0'..='9']+;
        start expr;
        rule expr {
            right { expr "->" expr = "implies" }
            none  { expr "==" expr = "eq" }
            left  { expr "+" expr = "add" }
            right { "-" expr = "neg" }
            Num = "num",
        }
    }
}

use ops::ExprKind;
let tree = ops::parse("1 -> 2 -> 3").unwrap();
// `right`: 1 -> (2 -> 3)
let ExprKind::Implies(_, rhs) = &tree.kind else { panic!() };
assert!(matches!(rhs.kind, ExprKind::Implies(..)));
// `none`: `a == b == c` is refused.
assert!(ops::parse("1 == 2 == 3").is_err());
```

In a `left` tier, the rule's name on the left of an operator means "this
tier" and on the right "the next, tighter tier": `a + b + c` is
`(a + b) + c`. `right` is the mirror image, and `none` uses the tighter
tier on both sides. A prefix operator belongs in a `right` tier and a
postfix one in a `left` tier. Anywhere else, the rule's name means the
whole rule. A named tier, `left sum { … }`, can be used as a symbol by
other rules: that tier and everything tighter. The tiers do not show in the
tree: every production is a variant of the rule's enum.

### Ambiguity

A grammar that is ambiguous, or not LR(1), does not compile. The error
shows an input with two parses, or the state where the tables stop being
LR(1), at the productions involved:

```rust,compile_fail
parso::parser! {
    sum {
        ws = [' '];
        Id = ['a'..='z']+;
        start e;
        rule e {
            e "+" e = "add",
            Id      = "id",
        }
    }
}
fn main() {}
```

## The tree

`parser!` emits a tree by default unless `no_ast;` is written; `grammar!`
emits one with `ast;`. In `parser!`, tokens may also carry inline `ignore`
and `"label"` modifiers (`ignore Comment "a comment" = …;`), and rules may
carry inline `silent`, `choose`, `skip`, and `"label"` modifiers
(`silent choose rule attrs "'>' or an attribute" { … }`). Each rule
is a struct with its `span` and its `kind`, an enum with a variant per
production (`Expr` and `ExprKind` for `expr`). A rule of one production with
no label is a struct of its named fields.

| in the grammar | in the tree |
|---|---|
| a token with fixed text (`"+"`, `"let"`) | nothing |
| any other token | `&str`, its text |
| a rule | that rule's type |
| `x?`, `[ … ]` | `Option<…>`, or `bool` if nothing inside is kept |
| `x*`, `x+`, `sep(…)` and the other lists | `Vec<…>`, or `usize` if nothing inside is kept |
| `( a \| b )` | an enum `<Rule>Group<n>`, variants `Alt0`, `Alt1`, … |
| `( a = "plus" \| b = "minus" )` | variants `Plus`, `Minus` |
| `name:x` | a field: the variant is `Variant { name, … }` |
| several kept symbols in one place | a tuple |

Names are converted to Rust's case (`members_rest` is `MembersRest`); a
field named like a keyword is raw (`else:expr` is `r#else`). A production
names all of its kept symbols or none. Boxes are added where types would
otherwise contain themselves.

```rust
parso::parser! {
    list {
        ws  = [' '];
        Num = ['0'..='9']+;
        label Num = "a number";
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

use list::ItemKind;
let text = "[1, [2, 3]]";
let tree = list::parse(text).unwrap();
assert_eq!(tree.items[0].kind, ItemKind::Num("1"));
assert!(matches!(tree.items[1].kind, ItemKind::Nested(_)));
assert_eq!(&text[tree.items[1].span().range()], "[2, 3]");

let error = list::parse("[1, ]").unwrap_err();
assert_eq!(error.to_string(), "syntax error at byte 4: expected `item`, found `]`");
```

A node's span covers its first token to its last; trees compare by shape,
not by position. `parse_as::<()>` builds the same tree without spans.
The tree is built without recursion, but dropping, comparing or printing a
very deep tree recurses; `parser!` defaults to `nesting 512;` (refusing
deeper inputs with an `ErrorKind::Limit` error), which can be overridden
with `nesting N;` or disabled with `nesting unlimited;`.

## Recovery and the lossless tree

Every `parser!` without `no_ast;` (and every `grammar!` with `ast;`) also has:

- `parse_recovering(input)`: parses past errors, repairing each by the
  fewest tokens inserted or deleted where it was found, and returns the
  repaired tree, its lossless tree and every error;
- `lossless(input)`: a tree that keeps every token, comment and space, and
  prints back to the input byte for byte.

```rust
parso::parser! {
    args {
        ws  = [' '];
        Num = ['0'..='9']+;
        comment "#";
        start args;
        rule args { "(" items:sep(Num, ",") ")" }
    }
}

let text = "(1, 2 # two\n, 3)";
let tree = args::lossless(text).unwrap();
assert_eq!(tree.print(), text.as_bytes());

let repaired = args::parse_recovering("(1 2, 3)");
assert_eq!(repaired.errors.len(), 1);
assert_eq!(repaired.tree.unwrap().items, ["1", "2", "3"]);
```

Comments and whitespace belong to the token after them as leading trivia;
whatever follows the last token is the tree's trailing trivia.
`parso::recover` and `parso::lossless` describe both in detail.

## The laws

What the checks buy is three round trips. Each holds of every description
that builds: a description that could break one is refused, and the refusal
shows an input it would break on.

1. **Tokens print back.** Printing tokens with the separator between them
   and lexing the text gives the same tokens. `print` returns `None` for
   tokens it cannot print so, a text not of its token's kind among them:
   - `parso::lex::Lexer::print`, a lexer of one mode;
   - `parso::modes::ModedLexer::print`, a mode's separator after each token
     lexed in it, the tokens of a mode with no whitespace abutting;
   - `parso::ir::LexIr::print`, the IR an emitted lexer and a handle run;
   - `parso::counted::CountedLexer::print`, a lexer over bytes, whose counts
     must be the items after them;
   - `parso::dsl::handle::Handle::print`, a handle's lexer by its IR, an
     `if` read as an identifier (`Id`'s kind, `if`'s text) refused as
     `LexIr::print` refuses it.

   The other way round is not the identity: text lexed and printed has each
   run of whitespace made one separator. The lossless tree keeps the text.
2. **A text has at most one tree.** Every grammar is proven unambiguous:
   by LR(1) tables, or, for a `grammar!` without `ast`, by the noncanonical
   test, served by the forest engine.
3. **Trees print back.** The lossless tree of a `parser!` or of a
   `grammar!` with `ast` prints the input byte for byte:
   `lossless(input)?.print() == input`, and so does a handle's,
   `handle.lossless(input)?.print() == input` — the same tree as the
   emitted parser's of the same description, the lab holding their
   S-expressions equal on JSON, TOML and Nix — refused where `parse`
   refuses, and built where a typed tree is past its `nesting`.
   `parso_core::cfg::Grammar::print`
   prints a core `Ast` to the tokens that parse to it, with the fewest
   parentheses: the tree parsed from what it prints is the tree.

   A `parser!`'s typed tree has no printer: it keeps what a production
   names, not the tokens a rule only matches. Print the lossless tree, or
   build the text from the typed tree by hand.

`parso_core::cfg::Grammar` is the tier that checks nothing of the kind:
its forest `parse` returns every tree a grammar allows, and nothing is
proved unambiguous. What builds anything of a grammar — the LR(1)
tables, the proofs, the parse plan — is `Grammar::checked`, a grammar
and its start that `validate` passed: a type that carries the check, so
the rest is built only of what was checked.

## The language it reads

`lang;` in a `lexer!` or a `parser!` also emits `LANG`, the language it
reads as a constant: a `parso::format::lang::Lang`, a byte automaton a
const can hold, with `has` to ask of a text and `shared` for the
shortest text two of them share — a check that runs in const
evaluation, what tells an untagged enum's variants apart by what they
read.

```rust
parso::parser! {
    stamp {
        ws    = [' '];
        Num   = ['0'..='9'];
        Minus = "-";
        T     = "T";
        lang;
        start stamp;
        rule stamp { Num Num Num Num Minus Num Num Minus Num Num = "date", }
    }
}

use parso::format::lang::{Verdict, shared};
assert!(stamp::LANG.has("2026-11-22"));
assert!(matches!(shared(&stamp::LANG, &stamp::LANG), Verdict::Shared(_)));
```

A `lexer!`'s `LANG` is the texts it scans, its tokens and its
whitespace in any order — exactly, a lexer of one mode scanning any
such text whole. A `parser!`'s is the texts its rules accept: exactly
them — its terminals' texts, the whitespace and the ignored tokens
between them and around the whole — where its rules are not recursive
and its lexer is of one mode, and where either is not, the star of its
tokens, a superset `LANG.exact` is `false` of.

## Readers written by hand

A tree is not always what is wanted: a format's typed reader decides what
to read next itself. For those, the grammar can emit pieces of a top-down
reader, checked against the LR tables:

- `skip rule;` emits `skip_<rule>`, which passes over one `rule` without
  building anything;
- `choose rule;` emits `choose_<rule>(kind)`, the production a token of that
  kind starts, and `next_<rule>`/`peek_<rule>` on the `Reader`;
- `steps;` emits `steps`, types for every position inside every production,
  so that a reader that forgets a token, or reads one twice, does not
  compile.

They need the rule to be decided by one token of lookahead (LL(1)); the
macro refuses otherwise and prints the conflict. `docs/readers.md` describes
them, with a reader written on `choose` and `skip`.

## `grammar!` with a separate lexer

`grammar!` takes rules over a `lexer!`'s tokens. `tokens path;` names the
lexer's module, and since a rule cannot write text, each punctuation token
used in a rule gets a character: `terminal '+' = Plus;`. Every token the
grammar uses must be declared and every declared one used; the macro checks
both.

```rust
parso::lexer! {
    Words {
        ws    = [' '];
        Id    = ['a'..='z']+;
        Comma = ",";
    }
}

parso::grammar! {
    names {
        tokens words;
        start list;
        terminal ',' = Comma;
        ast;
        rule list { items:sep1(Id, ',') }
    }
}

fn main() {
    let text = "a, bc, d";
    let tokens = words::lex(text).unwrap();
    let tree = names::ast::parse_tokens(text, &tokens.spans, &tokens.kinds).unwrap();
    assert_eq!(tree.items, ["a", "bc", "d"]);
}
```

Without `ast;`, a grammar gives `parse_kinds`, which writes the reductions
to a tape, for a reader that builds its own values.

## Values with semantics of your own

`semantics;` on a `grammar!` or `parser!` emits a `semantics` module with a
`Semantics` trait and parse entry points. The trait has an associated type per
rule, inline group, and positioned action, and a fallible method per production
or action. Payloads borrow from the input; exact terminals have no argument;
options and lists arrive as `Option` and `Vec` in input order. Methods take
`&mut self`, so the implementor can also hold an arena, a cache, or validation
state. No cloning, equality, or hashing is required of the values.

```rust
parso::parser! {
    calc {
        ws = [' '];
        Num = ['0'..='9']+;
        start sum;
        semantics;
        rule sum { sum "+" Num = "add", Num = "num" }
    }
}

struct Eval;
impl<'i> calc::semantics::Semantics<'i> for Eval {
    type Error = std::num::ParseIntError;
    type Sum = u64;

    fn sum_num(
        &mut self,
        _span: calc::semantics::Span,
        text: &str,
    ) -> Result<u64, Self::Error> {
        text.parse()
    }

    fn sum_add(
        &mut self,
        _span: calc::semantics::Span,
        left: u64,
        right: &str,
    ) -> Result<u64, Self::Error> {
        Ok(left + right.parse::<u64>()?)
    }
}

assert_eq!(calc::semantics::parse("1 + 2 + 3", &mut Eval).unwrap(), 6);
```

A method's error is `semantics::Error::Semantic`; lexing, syntax, and nesting
failures are `Error::Syntax`. A rule whose associated type is `()` validates
without constructing a value.

Direct-coded LR grammars call methods as productions reduce, without a tape.
If later input has a syntax error, earlier actions are **not rolled back**;
the syntax error still takes priority. `parse_tokens_by_tape` recognizes the
whole input before calling any action and is the reference path.
`semantics::fold` applies the same actions to an existing successful tape.
Direct-coded and tabled grammars both deliver reductions directly to the semantic
callback; neither needs a temporary tape for ordinary semantic parsing.

For incremental work, `semantics::Parser` is an explicit, caller-owned session.
`Parser::new(input, spans)` accepts tokens one at a time through
`advance(Input, &mut state)`. `Parser::scan(input)` instead owns the generated
lexer's chunked `TokenSource`, so `advance_scan(&mut state)` drives scanning and
parsing together:

```rust,ignore
let mut parser = calc::semantics::Parser::scan("1 + 2 + 3");
let mut eval = Eval;
let value = loop {
    match parser.advance_scan(&mut eval) {
        calc::semantics::Progress::Finished => break parser.take_root(),
        calc::semantics::Progress::Output => {}
        calc::semantics::Progress::Error => panic!("{:?}", parser.take_error()),
        calc::semantics::Progress::NeedInput => unreachable!(),
    }
};
assert_eq!(value, 6);
```

By default, a positioned action produces one `Output` pause after its method and
value-stack effects complete; an `output` directive narrows the stops to its named
methods. Resuming never replays an action. Session semantic errors are
fail-fast, unlike the batch syntax-priority policy. `reset` and `reset_scan`
retain parser and semantic allocations for reuse. Scanning sessions keep the
whole input, diagnostic token kinds, and semantic spans: this is incremental
scanning of resident input, not bounded-memory windowed streaming.

`output name, name;` beside `semantics;` names the methods a session stops
after: each is a method of the grammar, an action's or a production's, and
a stop comes after none other. The other methods run where they reduce,
inside the steps that say the named ones, and the batch entry points are the
same as without the directive. A reader that wants an event per element of a
document and none per attribute makes the element's methods its `output`.
Where one token decides every production, the session is written in regions
between the stops: the productions that hold no stop run in one straight
walk with what they collect in locals, and only a production still open at a
stop is kept on the stack. Note that `parser!` defaults to `nesting 512;`
(override with `nesting N;` or opt out with `nesting unlimited;`), while
standalone `grammar!` has no default nesting limit unless `nesting N;` is
declared.

```rust,ignore
parso::parser! {
    log {
        ws = [' '];
        Line = ['a'..='z']+;
        start log;
        semantics;
        output line;
        rule log { = "nil", Line @line log = "cons" }
    }
}
```

### Actions inside a production

Write `@name` between symbols to run a typed action at that position. An action
may have an empty prefix and may stand at the end of its production, inside an
inline group alternative, or inside optional (`x?`, `[…]`), repeated (`x*`,
`x+`), or separated-list item (`sep(item, s)`) bodies. Actions are not
permitted inside a `sep` separator, which carries no value. Each marker adds an
associated type, `@head` becoming
`Head`, and a fallible method, `@head` becoming `head`. Action names share the
trait's type and method namespaces; a collision with another action, rule,
group, production, or `Error` is a compile error. Keyword-shaped names written
as raw identifiers, such as `rule r#match` or `@r#fn`, are accepted. `self`,
`Self`, `super`, and `crate` cannot be raw identifiers and are compile errors.

The marker is normalized to a synthetic production over the completed prefix.
Its method receives every value in that prefix, from the production's start
through the marker, in input order. Exact terminals contribute no argument.
Its return value becomes a nonterminal at the marker's position. The enclosing
production therefore receives that action output followed by the suffix's
values; the original prefix values have been moved into the action and are not
passed again. No `Clone` is required.

With several markers, each later action receives the preceding action's output
too, together with the symbols between them. The final production method
receives the last action's output and the remaining suffix. An action at the
end leaves only its output for the enclosing method. An action's span covers
the whole completed prefix; an empty prefix is empty at the current token
boundary. Actions do not add levels to AST nesting limits.

```rust
parso::parser! {
    staged {
        ws = [' '];
        Num = ['0'..='9']+;
        start value;
        semantics;
        rule value {
            left { value "+" @head Num = "add" }
            Num = "num",
        }
    }
}

#[derive(Debug, PartialEq)]
struct Move(String);

struct Staged;
impl<'i> staged::semantics::Semantics<'i> for Staged {
    type Error = ();
    type Value = Move;
    type Head = Move;

    fn value_num(
        &mut self,
        _span: staged::semantics::Span,
        text: &str,
    ) -> Result<Move, ()> {
        Ok(Move(text.to_string()))
    }

    // This runs when the `value "+"` prefix is complete, before the right
    // `Num` is shifted or consumed. The action replaces the move-only prefix.
    fn head(
        &mut self,
        _span: staged::semantics::Span,
        lhs: Move,
    ) -> Result<Move, ()> {
        Ok(lhs)
    }

    // The final method receives Head, not the original prefix values.
    fn value_add(
        &mut self,
        _span: staged::semantics::Span,
        head: Move,
        rhs: &str,
    ) -> Result<Move, ()> {
        Ok(Move(format!("{}{rhs}", head.0)))
    }
}

assert_eq!(
    staged::semantics::parse("1 + 2", &mut Staged).unwrap(),
    Move("12".to_string())
);
```

The typed `ast` entry points keep the original production's shape: action
outputs exist only in `semantics`, not in typed AST values. The generic
reduction tape, `rule_shape`/`rule_shapes`, and `Tree` still expose the
synthetic `$action` productions used by the LR machinery. As with
end-of-production methods, the first semantic error stops later semantic
actions. A later direct LR syntax error still takes priority over actions
already run; `parse_tokens_by_tape` recognizes the whole input before running
any action.

Every generated action method is required, so an omitted implementation does not
compile:

```rust,compile_fail
parso::parser! {
    bad {
        ws = [' '];
        Num = ['0'..='9']+;
        start r#match;
        semantics;
        rule r#match { Num @r#fn = "done" }
    }
}

struct Missing;
impl<'i> bad::semantics::Semantics<'i> for Missing {
    type Error = ();
    type Match = ();
    type Fn = u8;

    // `fn r#fn` is missing.
    fn match_done(
        &mut self,
        _span: bad::semantics::Span,
        _action: u8,
    ) -> Result<(), ()> {
        Ok(())
    }
}

fn main() {}
```

## Including a parser

A `use` in a `parser!` includes another parser's language as a part of
its own. `use path as d;` names the parser by where it is — `inner::date`,
a crate and the parser's module in it, or a module of this crate — and
includes it under `d`: its rule `stamp` is `d_stamp`, its token `Year`
is `DYear`, a `let`, a tier or a mode is `d_<name>`. The rules of it
that no rule here reaches are left out.

```rust
mod inner {
    parso::parser! {
        pub date {
            ws = [' '];
            let digit = ['0'..='9'];
            Year = digit digit digit digit;
            Two  = digit digit;
            start stamp;
            rule stamp { date:date "T" time:time }
            rule date  { year:Year "-" month:Two "-" day:Two }
            rule time  { hour:Two ":" minute:Two }
        }
    }
}

parso::parser! {
    pub conf {
        use inner::date as d;
        ws = [' '];
        Key = ['a'..='z' '_']+;
        start entry;
        rule entry { key:Key "=" on:d_date }
    }
}

fn main() {
    let tree = conf::parse("born = 1999-12-31").unwrap();
    assert_eq!(tree.key, "born");
    assert_eq!(tree.on.span().range(), 7..17);
}
```

The parser is fetched at expansion time: every `parser!` of text
exports its description as `description!` beside its module, the
includer invokes it and merges what it is fed back, the whole checked
as one parser is. Each includer pays for proving the union: a grammar
that is ambiguous or tokens that overlap are refused here as the
includer's own would be, at the `use`, with a note of the line in the
parser included — every place in another crate collapses to the `use`
that included it. Two parsers that both include a third are refused,
the diamond's tokens two under different names and both matching the
same text.

The inner's tokens join the top level, and what skips between them must
be what skipped them there. Where its language is read inside one of
the includer's tokens — a `mode`, delimited by the one token that opens
and closes it — the `use` names the mode, `use … as d in mode;`, and
the inner's tokens join that mode. The same text may be a token of the
top level and of the mode then, the includer's `+` and the included's,
and a rule that writes it says the one of the side it is on. The
inner's `ws`, `start`, `nesting` and what it asks a macro to emit are
its own and are not included. The includer's tree has types of its own
for the included rules, copies of their shapes and not the inner's, and
it exports its whole — the union, the `use`s gone — so whoever includes
it fetches that and fetches nothing of the inner's again.

```rust
mod inner {
    parso::parser! {
        pub sum {
            ws = [' '];
            let digit = ['0'..='9'];
            Num = digit+;
            start sum;
            rule sum { lhs:Num "+" rhs:Num }
        }
    }
}

parso::parser! {
    pub tpl {
        use inner::sum as d in interp;
        ws = [' '];
        Word = ['a'..='z']+;
        Plus = "+";
        Open = "${" => push interp;
        mode interp { ws = [' ']; Close = "}" => pop; }
        start tpl;
        rule tpl { parts:part+ }
        rule part { sum = "sum", Open on:d_sum Close = "interp", }
        rule sum { lhs:Word "+" rhs:Word }
    }
}

fn main() {
    // `+` is the top level's `Plus` outside the mode and the mode's
    // own inside it, one text two tokens.
    let tree = tpl::parse("left + right ${ 1 + 2 }").unwrap();
    assert_eq!(tree.parts[1].span().range(), 13..23);
}
```

## A description in a file

`parser!(pub file = "src/calc.parso")` reads the description from a file
relative to the crate's `CARGO_MANIFEST_DIR`; `lexer!` and `grammar!` take
`file = …` the same way. The file holds what the braces would. Cargo
rebuilds when it changes, and an error is reported as `file:line:column`
with the file's text.

## At run time

The same text, read while a program runs, gives a `Handle` that lexes and
parses as the emitted code does, with a tree of named nodes instead of
types:

```rust
use parso::dsl::{handle::Handle, text};

let description = text::parser(r#"calc {
    ws  = [' '];
    Num = ['0'..='9']+;
    start expr;
    rule expr {
        left { expr "+" expr = "add" }
        Num = "num",
    }
}"#).unwrap();
let calc = Handle::build(&description).unwrap();

let tree = calc.parse("1 + 2").unwrap();
assert_eq!(tree.rule(tree.root()), "expr");
assert_eq!(tree.label(tree.root()), "add");
assert_eq!(calc.parse("1 +").err().unwrap().offset(), Some(3));
```

`Handle::build` refuses what `parser!` refuses, with the same messages, and
`Handle::extend` adds tokens and rules to a handle. Every `parser!` also
carries its own text as `DSL`, and, in a crate that sees `parso::dsl` (any
crate using the `parso` facade), a `handle()` built from the tables the
macro already made.
`docs/runtime.md` covers handles, back ends and the `parso` command.

## IDE support & fast builds

Inside `lexer!`, `grammar!`, and `parser!`, the macros emit span-mapped
documentation and symbol anchors inside a hidden `const _: () = { ... };`
block (with zero runtime cost):

- **Hover docs & highlighting:** hovering any non-Rust DSL keyword (`ws`,
  `rule`, `start`, `mode`, `push`, `pop`, `goto`, `left`, `right`, `none`,
  `ignore`, `comment`, `silent`, `skip`, `choose`, `ast`, `spans`, `no_ast`,
  `semantics`, `output`, `steps`, `reader`, `tables`, `nesting`, `unlimited`,
  `lang`, `sep`, `sep1`, `bytes`, `items`, `extent`, `end`, `top`, `tag`,
  `last`, `varint`, `u8`–`u64le`, `file`) shows its docs and a short example
  in rust-analyzer.
- **Intra-DSL navigation:** modes, `let` bindings, tokens, and rules support
  hover previews, Go-to-Definition, Find References, and Rename across the
  macro body.
- **Error recovery & stubs:** when a description has syntax errors mid-edit,
  the macros recover at statement boundaries to report multiple errors in one
  pass while keeping stub definitions for tokens, `Node`, `Prod`, `ast::*`,
  `parse`, `semantics::Semantics`, and `Reader` so downstream Rust code keeps
  completing.

For large grammars, proc-macro expansion (DFA minimization, reversibility
checks, LR(1) table building, and ambiguity proofs) runs in unoptimized host
code by default in dev builds. Adding this to your workspace `Cargo.toml`
speeds up expansion in both `cargo check` and rust-analyzer without losing
debug info in your own crate:

```toml
[profile.dev.build-override]
opt-level = 2
```
