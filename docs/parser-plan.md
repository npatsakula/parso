# The parse plan — design note

> **As the code stands (November 2026).** The token planner this note
> starts from is gone: a lexer's scanner is printed from its IR, and the
> emitted LR walk from the grammar's (docs/ir.md). `gplan.rs` is as
> described.

2026-11-12. Tokens have had a middle-end since the planner round: an
analysis (`facts`), a plan (`planner`), and emitters that render the plan
and choose nothing. Rules had tables for building a tree and nothing for
anything else, so every reader that wanted values and not a tree was
written by hand against token kinds. `parso-core/src/gplan.rs` is the
first half of the same arrangement for rules: the facts and the plan.
Nothing is emitted from it yet.

## What it computes

From `lr::lower`, the lowering the LR(1) tables and the noncanonical test
already share, so all three number rules the same way:

- FOLLOW per nonterminal, the end of input following the start.
- For each nonterminal, which production each next terminal selects:
  FIRST of the production, plus FOLLOW of the nonterminal when the
  production can be empty.
- Conflicts, each with its reason: two productions starting with one
  terminal, an empty production where that terminal may follow, or a
  nonterminal that begins with itself.
- Per nonterminal, whether it is *predictive*: no conflict in it or in
  anything it reaches.

Predictive at the start is LL(1). The plan keeps it per nonterminal
because that is how grammars come: a left-recursive expression rule beside
lists and literals that one token decides. The first stay with the LR
tier, the second can be walked top-down.

## Why top-down at all

The reduce tape is bottom-up: a production is known when it ends. A typed
reader has to know which production it is in before reading it, to pick
the field a value belongs to, to skip a value nobody wants without
building it, and to say `expected ',' or '}'` at the token where that
stops being possible. That is why the derives never used the tape, and
why they encode the grammar by hand instead. A predictive nonterminal
gives the same knowledge from the grammar: one `match` on the next kind.

## The oracle

`ParsePlan::parse_reference` runs the plan as a table and writes a rule to
the tape when its production completes. A top-down parse completes
productions in the order a bottom-up parse reduces them, so this is
`Lr::parse_tape`'s tape, rule for rule. On a failure it reports the same
position, and the same expected set: one lookahead can expand several
empty productions before it turns out not to fit, so the set is asked of
the stack as it stood when the last token was taken, one terminal at a
time, which is exactly what the canonical tables hold in a row.

`tests/gplan.rs` holds the two together on random grammars: predictive
implies the tables build, and both parsers give the same result, tape and
error on random sentences. 300,000 cases per property pass; of 2,000
generated grammars 714 are predictive with a language, which read 365
sentences and refuse 5,347.

## What the real grammars read as

`parso-json/tests/plan_golden_parse.txt`: JSON is predictive throughout,
as written, hand-rolled lists included.

`parso-xml/tests/plan_golden_parse.txt`: XML is predictive throughout
since its walks moved onto the plan. As first written it was not, in two
places that were both a shared prefix: `document` had two productions
starting with `misc`, and `tag` two starting with `Name attrs`, and
everything that reaches `tag` inherited it. Now a DOCTYPE is an optional
`prolog` and a tag is `Name attrs close`, with `close` either `/>` or the
content and the end tag.

## What is emitted from it

`skip <rule>;` in `grammar!` emits `skip_<rule>` and
`skip_<rule>_expected` into the grammar's module
(`parso-macros/src/descent.rs`): a recognizer for one derivation of the
rule over anything that gives kinds (`parso::source::Kinds`), with a heap
stack the caller keeps, so depth is bounded by memory and not by the
thread's stack. It needs `tokens` with a strict bridge, and a rule the
plan calls predictive; anything else is a compile error that prints the
conflicts.

A state reads one kind and runs as far as that kind decides. Which
production each nonterminal on the way takes is settled at expansion, a
production that completes without another read returns at expansion too,
and a nonterminal in last position is a jump. So `item rest` lists loop
with nothing pushed and only nesting still open at the next read grows
the stack. A state may read two more kinds in place before it goes back
to the dispatch loop; more than that multiplies code by the kinds that
can start each choice.

On a failure the stream is at the kind that didn't fit, the same position
the tables give. The expected set is the failing state's own: where an
empty production was taken on the way there, what that production could
have started with is not listed, so the set can be smaller than
`parse_reference`'s. `tests/descent.rs` holds verdict and position to
`parse_kinds`, and the set only to being non-empty.

JSON's `skip_value` is this recognizer for `value`. Measured cost in
`BENCHMARKS.md`, "The skip from the grammar".

`choose a, b;` emits, for each rule named, the plan's row for it:

- `choose_<rule>(kind) -> Option<Prod>`, the production a token of that
  kind selects, which is the one it begins or an empty one it may follow;
- `choose_<rule>_expected()`, the terminals that select anything there;
- `choose_<rule>_expected_text()`, the same in words: the rule's own
  `label` (`label pair = "a string key";`) where it has one, and the
  terminals' labels joined otherwise.

They are pure functions of one kind and read nothing, so a reader pulls
and peeks exactly as it would by hand and the decision folds into a
compare. This is what a reader that maps productions onto something of
its own is given, and what the JSON readers were on first. They are on
`steps` now for everything that has an order; what stays on
`choose_value` is a read of one token, a number or a string or `null`
before an `Option`, where there is no order to get wrong. What a reader
on `choose` still writes is the order it reads a production in. `Prod` is one vocabulary for the whole grammar, so a match
on a rule's choice names the other rules' productions in an arm that is
never reached; a production the rule gains is still a compile error
there.

The limit of this is worth being plain about. A reader that asks at every
choice and still forgets to read a `:` is wrong and compiles. Nothing in
`choose` makes the order of calls the grammar's; the differential tests
do (`jsonagree`, `parso-json/tests/typed.rs`), and `steps;` below is the
emission that does.

`steps;` emits `pub mod steps` (`parso-macros/src/steps.rs`): the order a
production is read in, as types. It needs the bridge as `skip` does and
every rule predictive, not only the ones a reader names.

- Every place inside a production is a type, `At_<rule>_<prod>_<n><K>`,
  before the production's symbol `n`. It is zero-sized, not `Copy`, and
  its field is the module's, so a reader can't make one or keep one.
- Two places with the same symbols left to read are one type, named for
  the first by rule. After its comma, `',' pair rest` is where
  `pair rest` starts, so the two places a separated list reads an item
  from are one position and a reader's loop has one head and one body.
  Without it the body of a derived struct, the whole match on its keys,
  would be written once for the first member and once for the rest.
- The one way on from a position reads what the grammar has there. An
  exact terminal: `take(cur) -> Result<Next, &Refused>`. A payload
  terminal: `take(cur) -> Result<(Tok, Next), &Refused>`, the token
  handed over. A rule: `enter() -> Enter_<rule><Next>`, or
  `delegated() -> Next`, which says something else read one of that rule
  from the cursor, another reader or a skip.
- `Enter_<rule><K>::choose(kind)` is `choose_<rule>` giving a
  `Choice_<rule><K>` in place of a `Prod`: a variant per production,
  holding that production's first position, or what is owed where the
  production is empty.
- `K` is what the reader is owed when the production it stands in is
  done, and past the last symbol `Next` is `K` itself. Entering a rule in
  the middle of a production makes `K` the position after it; entering
  one in last position passes the same `K` down. So `item rest` comes
  round to one type and a list is a loop with nothing nested, as it is a
  jump in `skip`.
- `begin()` is `Enter_<start><Root>`, `begin_<rule>()` the same for any
  rule; `Refused` is the terminals that would have been taken and the
  words `choose_*_expected_text` has for them.
- The cursor is `parso::source::Toks`, `Kinds` with `take() -> Tok`.
- A cursor made for pulling reads the other way round: `pull(cur)` takes
  the next token as a `Held`, `choose(held.kind())` asks what it is, and
  the position that reads it takes it with `accept(held)`, which gives
  what `take` gives or the refusal with the token, for the error. A
  `Held` is not `Copy` and only `pull` makes one, so a token is accepted
  once and by one position. `take` peeks and then advances; on JSON's
  cursor that is the pending slot written and read back for every token,
  and the DOM read 2% to 10% slower on it, where pulling first is at
  parity.
- `only()` on a rule with one production is its first position with
  nothing looked at: the step that reads its first token is what refuses
  another. `unless_empty(kind)` on a rule that is nothing or one thing is
  the empty production on the kinds that select it and the other on any
  kind else, one compare and no refusal, for a reader whose next read
  refuses anyway, as an element's own reader does at the start of an
  array.
- `Root::give(value)` spends the `Root` a whole rule yields to hand
  `value` back. A reader that returns something of its own, a struct and
  not a `K`, ends in it, so it can't return before its rule's end: it
  would have no `Root` to give.

A function that reads a rule for whoever entered it is
`fn pair<K>(at: Enter_pair<K>, cur) -> Result<K, …>`: the only way to
have a `K` to return is to read a pair, each token once and in order.
What that refuses is kept as doctests that must not compile
(`src/steps_refusals.rs`): the colon forgotten, a token read twice, the
value left unread, a token read past the end, a position or `Root` made
up. Each error was read once when the case was written and is named
there, since `compile_fail` only says there was one.

What types don't hold, and tests still do:

- `delegated()` is an assertion. That the callee read exactly one of the
  rule is checked by nothing here.
- A reader generic over `K` can't call itself on a rule nested in its
  own, `K` growing with each level, so recursion goes through a function
  that begins at `Root` and a `delegated()` in the caller. Typed order is
  inside each reader, not across them.
- `resumed()`, on the place after a rule, says a reader called again is
  back there. Nothing checks that either. It is there for a reader that
  can keep no position between calls; one that can, keeps it, as XML's
  batch walk does on its element stack.
- `choose` and the `take` or `accept` after it test the same kind twice.
  That folds: the JSON readers' loops are the same instructions on steps
  as they were on bare compares, compared in the binaries.
- A `Root` can be dropped like any position, and a reader that builds
  its value without `give` compiles. `give` makes stopping short a type
  error for the reader that uses it, and nothing makes a reader use it.
- A reader whose caller comes back between tokens can't hold a position
  across the calls. JSON's driver tier (`begin_object`, `next_key`,
  `begin_array`, `next_element`) reads each call's tokens on steps,
  starting at `begin_<rule>()` for what the call is in the middle of: the
  key and its colon are one call and typed, the `}` after the last member
  is seen by one call and belongs to a production no call holds, so it is
  taken on `choose`'s word, where `resumed()`, which came with XML's
  walks, would now read it. The derive and the DOM read a whole object in
  one function and have no such seam.
- A position can be dropped: the reader then has no `K` and can't
  return, but a function that returns nothing owed, an error path, drops
  them freely. `#[must_use]` warns on the plain case.

`tests/steps.rs` holds readers written with nothing but steps to
`parse_kinds` and to `skip` on the three grammars of `tests/descent.rs`:
verdict and position always, the tokens handed over being the input's
payload tokens in order, and a refusal being the plan's row. Sugar is
reachable here where it isn't for `choose`: what `sep`, `?` and `*`
lower to have entries and choices like any rule, named `rule_sep1`,
`rule_opt1`.

JSON's readers are on it (`parso-json/src/typed.rs`, `value.rs`, the
derive in `parso-json-derive/src/read.rs`): an object is
`'{' members '}'` read from `begin_value()`, each member a key accepted,
the colon accepted, the value `delegated()` to the field's reader, and
the struct given back for the `Root`. No reader compares a kind to a
constant; `reconstruct_path`, which replays tokens already read to name
where an error is, matches the scanner's `K_*` by name. Fourteen mutants
seeded in the three files say what that buys: the ones that forget,
repeat or misplace a punctuation token don't compile, and the ones that
compile are the limits above, a value said read that wasn't, a token
pulled and dropped.

What it cost was not in the steps. The derived readers came out 4% to 6%
slower on arrays of numbers, and the binaries showed why: the cursor's
`next_tok`, an index check and two loads, was `#[inline]`, and in the
reshaped functions the inliner left it a call per token where it had
inlined it before. It is `#[inline(always)]` now. A reader on steps is
more small functions for the inliner to weigh, and what it does with the
cursor under them is worth looking at in the binary before blaming the
types.

Tried for `skip` and not kept, in `BENCHMARKS.md`, "Skipping faster":
reading three or four kinds in a state where it reads two, and a table
tier, one load per token for the next state. Neither gained on six
documents of nine with none slower, and the table, written by hand for
JSON in the lab, is slower on seven.

Not emitted yet: a whole-input `validate`, and a recognizer for a rule
that isn't predictive, which would be the LR automaton entered at that
rule. Lists written with `sep` lower to fresh nonterminals that `choose`
can't name; `steps` reaches them, and JSON's lists stay written out
because its labels and the driver's `begin_members1` name the rules.

## The typed tree

`ast;` emits `pub mod ast` (`parso-macros/src/ast.rs`): an enum per rule,
a variant per production, and the fold that builds them from the reduce
tape. It goes where the direct LR tier goes, so left recursion is fine
and a grammar needs `tokens` and its `terminal` declarations and nothing
else. Nobody writes the walk from `Tree` to their own types. Where one
token decides every production the tree is built in one pass with no
tape, by the same code a production at a time; that is below.

What a symbol becomes:

| in the grammar | in the tree |
|---|---|
| an exact terminal | nothing |
| a payload terminal | `&'i str`, its token's text |
| a rule | that rule's enum |
| `x?`, `[ … ]` | `Option<…>`, or `bool` where nothing inside carries anything |
| `x*`, `x+` | `Vec<…>`, or `usize` likewise |
| `sep(x, s)`, `sep1(x, s)` | `Vec<…>` of the items, or `usize` |
| `sep_trailing(x, s)`, `sep1_trailing(x, s)` | the same; a separator after the last is taken and not kept |
| `( a \| b )` | an enum `<Rule>Group<n>`, `Alt0`, `Alt1`, … |
| `( a = "plus" \| b = "minus" )` | the variants `Plus`, `Minus` |
| `op:( … )` | the group's enum is `<Rule><Field>`, `ExprOp`, where no other is |
| several things in one of those | a tuple |
| `name:x` in a production | a field: the variant is `Variant { name: …, … }` |
| a rule's one production, with no `= "label"` | a struct of its fields, `pub struct Call { func, args }` |

A production names every symbol that carries something or none: an exact
terminal carries nothing and is no field, and a production that names
some of its carriers and not the others is refused, as is a name inside
a list or an option (`x:[ … ]` names the whole). A keyword is a field as
Rust has it, raw: `"else" else:expr` is `r#else`. A rule of one production
may leave it without a label, and is then a struct whose every carrier is
named; `rule call { func:Id "(" args:sep(expr, ",") ")" }` is `Call { span,
func, args }`. A rule of more productions labels each.

Names are the DSL's in camel case: rule `members_rest` is `MembersRest`,
production `"true"` is `True`. Two rules or two productions that land on
one name are refused.

With `ast spans;`, which `parser!` always says, each rule's type is a
struct of where it stood and what it is, and its enum is `<Rule>Kind`:

```rust
pub struct Expr<'i, S = Span> { pub span: S, pub kind: ExprKind<'i, S> }
pub enum ExprKind<'i, S = Span> { Add(Box<Expr<'i, S>>, Term<'i, S>), … }
```

`Expr<'i>` is the tree with its spans. What a node keeps of where it
stood is a type, `S: SpanRepr`, `Span` by default: `parse` gives
`Expr<'_>`, and `parse_as::<()>` the same tree with no places in it,
`let tree: Expr<'_, ()> = parse_as(src)?`, each node the size of its
kind. The fold asks `S::of_tokens(spans, from, end)`, which for `()` is
nothing, so that tree costs what one of no spans did: Nix's tree is
73.7 instructions a byte with spans and 68.8 with `()` (69.8 before
spans were added, the grammar's labels having saved one since). An
enum of productions that holds no node has no `S` (`AtomKind<'i>`).
`parse_tokens_as`, `fold`, `try_fold` and `leaves` are generic alike;
`parse` and `parse_tokens` are the ones that keep `Span`.

`span()` is `parso::Span`, two `u32` byte offsets: the first byte of the
node's first token to the end of its last, so layout and comments around
it are not in it, and a node of no tokens is empty where the token before
it ends. The fold has where each value started already (`Build.starts`,
a token index) and where a production ends; the span is the two looked up
in the token spans as the node is made. A payload's text is a slice of
the input, and `Span::within(input, text)` is where it stood. Two nodes
are equal when their kinds are, so a tree compares as a shape; a node
made by hand is `Expr::from(ExprKind::…)`, of no place. `grammar!` leaves
spans out unless asked: the lab's JSON tree (`--bin tree`) is the tree
without them, as before.

Boxes go where a ring of enums holding each other by value closes, one
per ring: the enums are walked depth first from the start rule, and an
enum that holds one still being walked holds it boxed. So `expr '+' term`
is `Add(Box<Expr>, Term)`, with `term` unboxed although it reaches `expr`
again through parentheses, where the box is. Nothing inside a `Vec` is
boxed.

The fold is one loop over the tape with a value stack per nonterminal and
one stack of where each value started, since a reduction records only
where it ended and a payload's token is found by counting back. Lists
come in two kinds. Where the item is a single rule, its values are
already side by side on that rule's stack when the list's own reductions
fire, a list being reduced after the last of them, so the list's stack
holds a count and whoever holds the list takes that many off the item
stack as one `Vec`. Any other list is pushed item by item as its
reductions come, which is back to front, and turned round once.

`leaves` is the way back: the tree's terminals in input order, the exact
ones included, each as the grammar spells it. That is what the tests hold
a tree to, since a tree in a grammar's own types has nothing else to be
compared with: its leaves have to be the tokens it was parsed from
(`tests/ast.rs`).

What it doesn't do:

- A separator that carries text or a rule is refused: a `Vec` of items
  would drop it. Write such a list out as rules.
- `leaves` gives terminals as the grammar names them, `'t'` for a token
  spelled `true`. Text needs the lexer's spellings and its rule for what
  goes between tokens, and no `print` is emitted.
- The fold doesn't recurse, but dropping, comparing or printing a tree
  does, as deep as the tree nests.
- A grammar with `x+` is not built in one pass. `x+` lowers to two
  productions that start alike, which the tables read and one token
  doesn't decide, so such a grammar takes the tape and the fold whole.
  Deciding it would take the lowering giving `x+` as `x x*`.
- The one pass's own refusal is not reported. It says where the input
  went wrong and with a weaker expected set than the tables', so a
  refused input is parsed again by the tables and theirs is the error:
  an input that doesn't parse is read twice.
- A grammar past the direct tier's 2,048 states gets no tree.

### The lossless tree

`parso::lossless::Lossless` is the other tree a tape makes: every token
in it, the ones no rule names among them, and every byte of the input,
so `print()` gives the input back byte for byte. It is built from the
lexer's whole scan and the tape, a node a production as the grammar was
lowered (the sugar's and the tiers' too, a link no node), with a parent
for every node and token. The rule for trivia is one and fixed:
whatever stands between two tokens the rules see (layout, a comment, a
token `ignore`d) is the leading trivia of the token after it, and what
is after the last one is the tree's trailing trivia. `sexp()` dumps it
one node a line for snapshots. Its walks do not recurse.

Nix has it first, `parso_nix::lossless(text)`: over nixpkgs 24.05 all
34,232 files print back as they were, at 83.3 instructions a byte
where the typed tree is 73.6 and rnix's lossless tree 267.8.

### One pass where one token decides

What the fold does for a reduction depends on the rule and on where the
reduction ended, and on nothing else in the tape. So each rule's action
is a method of `ast::Build`, the value stacks, taking that end, and the
fold is a loop that calls them. A top-down walk can call them too. It
completes productions in the order the tables reduce them, children
before their parent and left before right, and where it completes one the
cursor is just past the production's last token, which is the
reduction's end. `descent::build_fn` is that walk: the recognizer `skip`
emits, the same states and the same run of expansion-time decisions,
calling a rule's method where its production ends.

It differs from the recognizer in one thing. A recognizer has nothing to
do after a rule in last position, so `item rest` is a jump and a list
holds nothing. A builder has the parent's action still to run, so it
comes back to the end of every production, and a list written
`item rest` holds a state for each item until the list ends, on the heap
stack the walk already had. That is what the tables hold for the same
list.

`parse_tokens` takes the one pass when `ParsePlan::is_ll1` says every
nonterminal is predictive, and otherwise the tape and the fold as before;
`fold` stays public either way, and a one-pass grammar also has
`parse_tokens_by_tape`, the two passes, to be held to. The tests hold
every tree to `fold` of the tape of the same tokens (`tests/ast.rs`), on
random words and on sentences generated from the grammars, so a
difference between the walk and the tables is a failing property and not
a wrong tree.

Measured in `BENCHMARKS.md`, "A tree from the grammar" and "The tree in
one pass".

## XML's walks on the choices

`parso-xml/src/syntax.rs` is the only place in the crate that says what a
token begins, and it says it by asking: `next(place, kind)` is
`choose_content`, `choose_markup`, `choose_misc`, `choose_mitem`,
`choose_prolog` and `choose_element`, and a text run goes on while
`choose_more` says so. The walk over a batch (`events.rs`) and the one over
windows (`stream.rs`) both call it, where each had its own match on token
kinds and its own tests of whether an element was open.

`place` is where in `document` the walk stands between two events: before
the element with or without a DOCTYPE behind it, inside content, after the
element. It is the one thing the walks keep that the grammar also knows,
and it is derived from the element stack and two flags.

The grammar changed for it in a third way besides the left-factoring. Text
and entities that touch are one run and one event, so `content` now says a
run is followed by markup or the end tag and never by another run, which
the walks had as a loop of their own.

Inside one event the order is typed, on `xml_grammar::steps`. A start tag
is `Name attrs close` read from `begin_tag()`: the name accepted, each
attribute its name, its `=` and a value chosen and accepted, then `>` or
`/>`. The walks fetch for themselves, a fetch being able to fail or to
want more input, and hand each token to the step through
`syntax::held`, so no walk compares a kind to a constant. A DOCTYPE is
read the same way by `syntax::doctype`, item by item with its subset,
where the walks had a loop looking for the `>`; `skip doctype;` would
have needed their cursors to be a `Kinds`, and the steps need only a
token at a time.

The end tag is where the two walks differ, and why `resumed()` exists.
`close` is `'>' content '\\' EndName ')'`, and the content is the events
between: the walk returns to its caller after the `>` and is called again
at the `</`. The batch walk keeps the position the `>` left,
`At_close_pair_1<Root>`, beside the element's name on its stack, where it
is no bytes, and the end tag spends it: an end tag can't be read but from
an open start tag's place. The streaming walk can't keep it. Its reader
copies the whole cursor to look one event ahead, and a position is not
`Clone`, since a copy is a token read twice. So the place after a rule,
where a reader hands control to whoever reads that rule, has
`resumed()`, which says the reader is back there. It is an assertion as
`delegated()` is, emitted only for those places and only at `Root`, and
the streaming end tag begins with it.

What the walks still hold by hand:

- Where the walk stands between two events, `place`. Positions order the
  tokens of one call.
- Three messages are chosen by the token refused and not by the grammar's
  words: a second DOCTYPE, a DOCTYPE after the element, a second element.
- What no grammar says is in `checks.rs` once for the walks and for
  `validate`: matching names, repeated attributes, a PI's target, the
  nesting limit; references in range are `events::expand_entity`.

- That there are two walks. One written once over a trait for what
  differs, the token, what a fetch halts with, what is kept of an open
  element, was right and was 3% to 10% slower on seven or eight of the
  eight documents in each of four forms, the last with the same
  functions out of line as the two it replaced; it was also 33 lines
  longer. Not kept (`BENCHMARKS.md`, "One XML walk for both: tried, not
  kept").

Measured in `BENCHMARKS.md`, "XML walks on the grammar's choices".

## What it refuses

- A conflicted nonterminal is never walked top-down, by anything. Where a
  conflict leaves an entry in the table, the lower-numbered rule stays in
  it and the nonterminal is marked, so nothing reads the entry.
- No ordered choice, no backtracking, no longest match. A grammar that
  needs more than one token gets the LR tier or gets rewritten; the plan
  prints the conflict so the rewrite is a short one.
- Rule numbers are the lowering's, and they depend on how the grammar's
  names order. A plan and tables built from one grammar value agree;
  numbers from `grammar!`'s expansion and from `grammar()` at run time
  need not.
