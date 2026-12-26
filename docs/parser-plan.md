# The parse plan — design note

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
its own is given: the JSON derive, the hand-reader calls, the tuple and
map impls and the DOM ask `choose_value`, `choose_members`,
`choose_members_rest`, `choose_pair`, `choose_elements` and
`choose_elements_rest`, and say `choose_*_expected_text` when a token is
refused. What such a reader still writes is the order it reads a
production in. `Prod` is one vocabulary for the whole grammar, so a match
on a rule's choice names the other rules' productions in an arm that is
never reached; a production the rule gains is still a compile error
there.

The limit of this is worth being plain about. A reader that asks at every
choice and still forgets to read a `:` is wrong and compiles. Nothing
here makes the order of calls the grammar's; the differential tests do
(`jsonagree`, `parso-json/tests/typed.rs`). Steps that carry the position
with them, so that only a reader following a production type-checks, were
considered and not built: they would peek where hand code pulls.

Not emitted yet: a whole-input `validate`, and a recognizer for a rule
that isn't predictive, which would be the LR automaton entered at that
rule. Lists written with `sep` lower to fresh nonterminals that a reader
can't name, so `choose` reaches only rules written out; JSON's lists stay
written out for that reason.

## The typed tree

`ast;` emits `pub mod ast` (`parso-macros/src/ast.rs`): an enum per rule,
a variant per production, and the fold that builds them from the reduce
tape. It goes where the direct LR tier goes, so left recursion is fine
and a grammar needs `tokens` and its `terminal` declarations and nothing
else. Nobody writes the walk from `Tree` to their own types.

What a symbol becomes:

| in the grammar | in the tree |
|---|---|
| an exact terminal | nothing |
| a payload terminal | `&'i str`, its token's text |
| a rule | that rule's enum |
| `x?`, `[ … ]` | `Option<…>`, or `bool` where nothing inside carries anything |
| `x*`, `x+` | `Vec<…>`, or `usize` likewise |
| `sep(x, s)`, `sep1(x, s)` | `Vec<…>` of the items, or `usize` |
| `( a \| b )` | an enum `<Rule>Group<n>`, `Alt0`, `Alt1`, … |
| several things in one of those | a tuple |

Names are the DSL's in camel case: rule `members_rest` is `MembersRest`,
production `"true"` is `True`. Two rules or two productions that land on
one name are refused.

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
- There is no top-down tier that builds the tree without the tape. The
  tape parse and the fold are separate passes over a predictive grammar
  that one descent could do in one.
- A grammar past the direct tier's 2,048 states gets no tree.

Measured in `BENCHMARKS.md`, "A tree from the grammar".

## XML's walks on the choices

`parso-xml/src/syntax.rs` is the only place in the crate that says what a
token begins, and it says it by asking: `next(place, kind)` is
`choose_content`, `choose_markup`, `choose_misc`, `choose_mitem`,
`choose_prolog` and `choose_element`, `in_tag` is `choose_attrs` and
`choose_close`, a value is `choose_value`, and a text run goes on while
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

What the walks still hold by hand:

- The order a production is read in: a name after `<`, `=` after an
  attribute's name, a name and `>` after `</`. As with JSON's `:`, a walk
  that forgot one would compile, and the differential tests are what
  catch it.
- A DOCTYPE is passed over by looking for its closing token, the modes
  having matched the brackets. `skip doctype;` would be the grammar's
  version and needs the walks' cursors to be a `Kinds`.
- Three messages are chosen by the token refused and not by the grammar's
  words: a second DOCTYPE, a DOCTYPE after the element, a second element.
- What no grammar says is in `checks.rs` once for the walks and for
  `validate`: matching names, repeated attributes, a PI's target, the
  nesting limit; references in range are `events::expand_entity`.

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
