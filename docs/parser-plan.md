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

`parso-xml/tests/plan_golden_parse.txt`: XML is not, in two places, and
both are a shared prefix and nothing deeper. `document` has two
productions that both start with `misc`, and `tag` has two that both start
with `Name attrs`. Everything that reaches `tag` inherits that
(`element`, `child`, `content`, `item`); the prolog, the DOCTYPE and
attributes are predictive already. Left-factoring the two rules is the
whole distance.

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
