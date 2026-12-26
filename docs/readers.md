# Readers written by hand

A tree is the wrong result for most reads of a data format: a struct wants
its fields, a `Vec<f64>` its numbers, and whatever nobody asked for should
be passed over without being built. The format crates' typed readers are
written by hand for that reason, but they do not encode the grammar by
hand: they ask the grammar what the next token begins, pass over values by
the grammar's own recognizer, and, with `steps;`, read every production in
the grammar's order or fail to compile.

This page is also `parso::guide::readers` in the API documentation, where
its example is compiled and run.

## A reader on `choose` and `skip`

```rust
parso::parser! {
    nums {
        ws  = [' '];
        Num = ['0'..='9']+;
        start item;
        choose item;
        skip item;
        rule item {
            Num           = "num",
            "[" item* "]" = "list",
        }
    }
}
use nums::grammar::Prod;
use parso::Error;

/// The numbers of an item, added up.
fn sum(cur: &mut nums::Reader) -> Result<u64, Error> {
    let at = cur.pos();
    match cur.next_item("a number or a list")? {
        (Prod::num, token) => cur.text(token).parse().map_err(|_| cur.error_at(at, "a number of 64 bits", "one too long")),
        (Prod::list, _) => {
            let mut total = 0;
            while cur.peek_item().is_some() {
                total += sum(cur)?;
            }
            cur.expect(nums::token::K_RBracket, "a number, a list or ']'")?;
            Ok(total)
        }
        _ => unreachable!("`item` has two productions"),
    }
}

let mut cur = nums::Reader::new("[1 [2 3] 4]");
assert_eq!(sum(&mut cur), Ok(10));

let mut cur = nums::Reader::new("[1 [2");
assert_eq!(
    sum(&mut cur).unwrap_err().to_string(),
    "expected a number, a list or ']', found end of input at byte 5"
);

// `skip_item` passes over one item by the grammar's recognizer.
let mut cur = nums::Reader::new("[1 [2 3]] 4");
cur.skip_item().unwrap();
let four = cur.next("a number").unwrap();
assert_eq!(cur.text(four), "4");
```

## Three layers

**The lexer, one token ahead.** `parso::read::Lookahead` is a lexer that
has already lexed the next token, so asking its kind is a field read.
`lexer!` emits one for its tokens as `Ahead`, made by `ahead(input)`; a
byte lexer's is `counted::Ahead`; `read::Batch` is a whole input lexed at
once, which any lexer can fill and which can look further ahead,
`after(n)`. A lexing error waits in it for whoever asks for the token.

**The cursor.** `parso::read::Reader` over a `Lookahead`: `pos`, `next`,
`peek`, `bump`, `text`, `is_done`, and the errors `error_here`,
`error_at`, `unexpected` (a token the grammar does not accept there, a
`Syntax` error), `mismatch` and `mistyped` (a value of another kind than
the read wanted, a `Type` error), `refused`. Every error is `parso::Error`.

**The grammar's reader.** `reader;` in `grammar!`, always on in
`parser!`, emits `Reader<'i>`, a type over that cursor, with:

- `next_<rule>(what)` and `peek_<rule>()` for each rule in `choose`:
  `next` takes the token and returns which production it begins, or fails
  with `expected <what>, found <token>` and takes nothing; `peek` returns
  the production or `None` and never fails;
- `skip_<rule>()` for each rule in `skip`;
- `expect(kind, what)`, `unexpected(token, what)`, `refused(what)`.

A rule with an empty production is chosen by what may follow it, so taking
that token would take one that is not the rule's: such a rule gets
`peek_<rule>` alone. The reader is a type of the grammar's crate, so a
format adds its own methods in an inherent `impl`; MessagePack's
`begin_array`, `begin_map` and `key` are written that way.

An error names a token by its text, `` found `]` ``, or by its `label`
where the token is bytes, `found an integer`.

## What the grammar emits

All of these require the rules they are asked for to be decided by one
token of lookahead (LL(1)). parso works this out per rule
(`core/core/src/gplan.rs`): for each rule, which production each next
token selects (the production's FIRST set, plus the rule's FOLLOW set where
the production can be empty), and every conflict with its reason (two
productions starting with one token, an empty production where that token
can follow, a rule that begins with itself). A grammar is usually LL(1) in
its lists and literals and not in its expressions; the expressions stay
with the LR tables. A request for a rule that is not LL(1) is a compile
error that prints the conflicts.

`choose a, b;` emits for each rule:

- `choose_<rule>(kind) -> Option<Prod>`, the production a token of that
  kind selects;
- `choose_<rule>_expected()`, the tokens that select anything;
- `choose_<rule>_expected_text()`, the same in words: the rule's own
  `label` where it has one, otherwise the tokens' labels joined.

They are pure functions of one kind, so the decision compiles to a
compare. `Prod` is one enum for the whole grammar, so a `match` on a
rule's choice needs an arm for the other rules' productions.

`skip <rule>;` emits `skip_<rule>`: a recognizer for one derivation of the
rule over anything that gives kinds (`parso::source::Kinds`), with a stack
on the heap, so nesting is bounded by memory and not by the thread's stack.
It stops at the token that does not fit, the position the tables would
report.

`choose` does not make a reader read the grammar's tokens in order: a
reader that forgets a `:` compiles. `steps;` does.

## `steps;`: the order of a production as types

`steps;` emits `pub mod steps`, in which every position inside every
production is a type, and the only way from one position to the next is to
read what the grammar has there. It needs every rule of the grammar to be
LL(1).

- A position is `At_<rule>_<prod>_<n><K>`, before symbol `n` of the
  production. It is zero-sized, not `Copy`, and cannot be made outside the
  module. Two positions with the same symbols left to read are one type, so
  the two places a separated list reads an item from are one, and a reader's
  loop has one head.
- From a position, a fixed token is read by `take(cur)`, which returns the
  next position; a token with a payload by `take(cur)`, which returns the
  token and the next position; a rule by `enter()`, which returns an
  `Enter_<rule><Next>`, or by `delegated()` when another reader or a skip
  read it.
- `Enter_<rule><K>::choose(kind)` gives a `Choice_<rule><K>`: a variant per
  production, holding its first position.
- `K` is the position the reader returns to after the current production.
  Entering a rule in the middle of a production makes `K` the position after
  it; entering one in last position passes the same `K` down, so a list
  written `item rest` is a loop and not a nesting.
- `begin()` starts at the start rule and `begin_<rule>()` at any rule;
  `Root::give(value)` ends a whole rule and hands back the reader's value,
  so a reader cannot return before its rule ends.
- A cursor that pulls tokens reads the other way round: `pull(cur)` returns
  the next token as a `Held`, `choose(held.kind())` says what it begins,
  and the position that reads it takes it with `accept(held)`. A `Held` is
  not `Copy`, so a token is accepted once.
- `only()` on a rule of one production, and `unless_empty(kind)` on a rule
  that is empty or one thing, choose without a refusal, for a reader whose
  next read refuses anyway.

A function that reads a rule for whoever entered it has the form
`fn pair<K>(at: Enter_pair<K>, cur) -> Result<K, …>`: the only way to have a
`K` to return is to read a pair, each token once and in order. The programs
that must not compile, a colon forgotten, a token read twice, a value left
unread, a token read past the end, a position made up, are doctests in
`src/steps_refusals.rs`.

What the types do not check:

- `delegated()` is an assertion that something else read exactly one of
  the rule.
- A reader generic over `K` cannot call itself on a rule nested in its own,
  since `K` grows with each level; recursion goes through a function that
  begins at `Root` and a `delegated()` in the caller.
- `resumed()`, on the place after a rule, asserts that a reader called again
  is back there, for a reader that cannot keep a position between calls (XML's
  streaming walk).
- A position or a `Root` can be dropped; `#[must_use]` warns.

JSON's readers and derive, and XML's event walks, are written on
`steps` and the structured semantic walk. `tests/steps.rs` holds readers
written with nothing but steps to the LR parser on three grammars.

## The typed tree

`ast;` (on by default in `parser!`, disabled with `no_ast;`) emits `pub mod ast`: a type per rule and
constructors that build the tree where the LR parser reduces each production;
the mapping from symbols to types is in `docs/dsl.md`. Direct-coded LR
grammars need neither a reduction tape nor a generic tree between the parser
and the typed values. Where every rule is LL(1), a predictive one-pass reader
runs first; the direct LR walk is its fallback. `parse_tokens_by_tape` is the
reference path on every grammar, and the tests hold it to the same trees
(`tests/ast.rs`). Tabled grammars keep a tape internally. `leaves` gives the
tree's tokens back in input order, the fixed ones included, which is what the
tests compare a tree with.

Limits:

- A separator that carries text or a rule is refused, since a `Vec` of the
  items would drop it; write such a list out as rules.
- A grammar with `x+` is not built in one pass: `x+` lowers to two
  productions with the same start.
- An input the one pass refuses is parsed again by the tables, whose error
  names more of what was expected.
- A grammar of more than 2,048 LR states uses the tabled, tape-backed fallback.

## The lossless tree

`parso::lossless::Lossless` keeps every token and every byte of the input,
so `print()` returns the input exactly. It has a node for each production as
the grammar was lowered (the tiers' and the lists' too), and a parent for
every node and token. Whatever stands between two tokens the rules see
(whitespace, a comment, an ignored token) is the leading trivia of the token
after it; what follows the last token is the tree's trailing trivia.
`sexp()` prints it one node a line for snapshots. Nothing in it recurses.
`parse_recovering` builds one of the repaired input, a token put in by a
repair being `missing` and one left out a skipped piece of trivia.
