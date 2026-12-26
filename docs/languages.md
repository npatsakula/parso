# A programming language in `parser!`

A format's grammar is a dozen rules that one token decides. A language's
has operators that bind and group, words that are names unless they are
keywords, strings with expressions in them, comments anywhere, and more
states than a format has. `parso-nix` is the grammar this was written
against, and it is one `parser!`. What it needed is here.

## Tiers

```rust
rule expr {
    right { Id ":" expr = "lambda", "if" expr "then" expr "else" expr = "if" }
    right { expr "->" expr = "implies" }
    left  { expr "||" expr = "or" }
    none  { expr "==" expr = "eq", expr "!=" expr = "ne" }
    left  { expr "+" expr = "add", expr "-" expr = "sub" }
    right { "-" expr = "neg" }
    left  { expr select = "apply" }
    right select { expr "." Id = "field" }
    Id           = "name",
    "(" expr ")" = "paren",
    "[" select* "]" = "list",
}
```

A rule's body may begin with tiers, `left { … }`, `right { … }` or
`none { … }`, loosest first, and ends in the productions that are in no
tier, which bind tightest. In a tier a production's own rule at its first
or last place is the tier itself on the side the tier groups to and the
next tier on the other: under `left`, `a - b - c` is `(a - b) - c`; under
`right`, `a -> b -> c` is `a -> (b -> c)`; under `none`, `a == b == c` is
no sentence. Anywhere else, in the middle of a production, in parentheses,
in another rule, the rule's name is the whole of it. A prefix operator is
a production of a `right` tier and a postfix one of a `left`.

A tier may have a name, `right select { … }`, and the name is then a
symbol any rule can say: that tier and what binds tighter. Nix's list
holds selections and no applications, `[ f x ]` being two items.

The tree is one enum for the rule, a variant a production, whichever tier
it is in: `ExprKind::Add(Box<Expr>, Box<Expr>)`, each `Expr` a struct of
its `span` and its `kind`. Nothing of the tiers shows. A production that
names its symbols is a struct variant: `"if" cond:expr "then" then:expr
"else" else:expr = "if"` is `ExprKind::If { cond, then, r#else }`, and a
rule of one production with no label is a struct, `rule formal { name:Id
default:("?" expr)? }` Nix's `Formal { span, name, default }`. The span
is a type parameter, `Expr<'i, S = Span>`: `parse_as::<()>` reads the
same tree with no places in it, for what wants its shape alone.

What it lowers to is the stratified grammar a careful author would write:
a nonterminal a tier, `expr$lvlN`, and a production from each to the next.
So everything that reads a grammar reads this one, the LR(1) construction,
the ambiguity proof, `skip`, the printer, and a tier that makes the grammar
ambiguous, a prefix operator beside a `left` operator in one tier, is the
compile error any ambiguous grammar is. In `ast` a tier's values are its
rule's: they share the rule's stack in the fold, and the production to the
next tier does nothing.

## Keywords

`"let"` in a rule beside `Id = ['a'..='z']+;` is two tokens that both match
`let`, which the lexer's second check refuses. `lexer!` has `keywords;`,
which `parser!` always says: a token that is one piece of text is taken out
of every other token of its mode that matches it, `Id` becoming
`['a'..='z']+ - "let"`. The tokens are then disjoint as the checks want and
no order decides anything; a rule just writes the word.

A word in any case, as SQL's keywords are, is a string with the suffix
`i`: `Select = "select"i;` is `select`, `SELECT`, `Select` and the rest,
each ASCII letter a class of its two cases and every other character itself
(`Re::string_ci`; `é` stays `é`). `keywords;` takes it out of a name in
every case the name matches, and a rule of a `parser!` says it as it was
declared, `"select"`, or by its token's name, and takes it in any case.
`"from"i` in a rule is refused: the word is a token, declared once. Its
`S_Select` is the text as written, and `parso::dsl::print` says `"select"i`
back. Case-insensitive strings were `Re::string_ci` once before, with no way
to say them in the DSL, and went with what nothing read (17de6d2).

A lexer whose tokens the one-pass scan has no shape for, which a name with
words taken out is, has `structural` all the same, by `lex` and its tables.

## Modes, and what no rule sees

`parser!` takes `mode name { … }` and `=> push`, `=> pop`, `=> goto` as
`lexer!` does (docs/lexer-modes.md). A token of a mode that is one piece of
text is a terminal by its name, `Interp expr Close`, and two tokens of two
modes may be the same text. Such a parser has no `Reader`: its tokens come
whole.

`ignore Hash, Words, EndLine, Block;` names tokens the lexer makes and no
rule sees. They are taken out before the parse. An input may end inside one
mode if its last token is an ignored one, a comment with no line end after
it; what else is left open the rules refuse.

A line comment is a mode, `Hash = '#' => push comment;` with `Words =
[^'\n']+;` and `EndLine = '\n' => pop;`, and not one token: `'#' [^'\n']*`
followed by the separator is a longer token of the same kind, which the
fifth check refuses.

`comment "#";` says all of that in one line, and `comment "/*" "*/";` a
block comment: the opening, text with no closing in it, the closing, one
token, not nested. They lower to what the long form is, the first
comment's token `Comment`, the next `Comment1` and so on, every line
comment's opening pushing the one mode `comment` of `CommentText =
[^'\n']+;` and `CommentEnd = '\n' => pop;`, and `parser!` ignores each of
them. `lexer!` takes the line too, its tokens being there for whoever
reads them; `parso::dsl::print` says it back as it was written. A comment
that nests is still the long form, a mode that pushes itself
(tests/modes.rs).

## Nesting

`nesting 2048;` is how deep the tree may be. The fold counts each value's
depth beside where it started, an enum a level and a list or an option in
its holder's, and stops at the first value past the limit: `nested too
deep`. The fold itself never recursed; what does is dropping, comparing and
printing a tree, and `((((…` or `1 + 1 + 1 + …` two hundred thousand long
would overflow the stack there.

## The tables

Whether a grammar is LR(1) is decided on the canonical states, Nix 3,324
of them. The tables kept are fewer, by two things done to them after.

States of one core, the same items but for their lookaheads, are made one
wherever no conflict comes of it (`Lr::merge`): two merged, the states
they lead to are merged too, and if any state so made would reduce by two
rules on one token, none of that is done. Where the grammar is LALR(1)
these are the LALR(1) states, and where it is not, what of them can be had.
Nix is 719.

A tier's step to the next makes nothing, so the tables take it in no
reduction (`Lr::without_units`): a state reached by a nonterminal, where it
would reduce by such a rule, does at once what the state that reduction
leads to does, and so down the chain. An operand that passed through
sixteen tiers in sixteen reductions passes in none: 4.07 reductions a
token in nixpkgs before, 1.63 after.

Neither changes what is taken or the tree. What they would change is what
an error says: a merged state may reduce on a token that cannot follow and
refuse it a step later, at the same token, in a state whose row is not
what could have stood there. So an error is read off no row. The tokens
before it are walked again and each terminal asked whether the tables would
take it (`lr::Walk::expected`), which is the canonical state's row exactly,
and costs a parse that failed about one parse more.

A grammar of up to 2,048 states is a `match` a state, the direct tier,
and Nix is again one. A state's arms are one for each thing it does, a
reduction on twenty tokens being one arm, and a goto is a function of its
own where the states are many: as an arm a token with the gotos inline,
these 719 states took rustc five minutes, and take it seventeen seconds.

Past 2,048 states, or where the grammar says `tables;`, the tables are
data walked by one loop that writes the same tape. A state's row of
actions and its row of gotos are each one of far fewer than there are
states, so each row is there once and a state is its two rows; the walk
keeps those and no state number, and a step is two loads one after the
other. The same rows are written out beside the direct tier too, being
what an error is said from. Walked, Nix's tables cost 7.8 cycles a byte
where the `match` costs 2.8 (BENCHMARKS.md); `tables;` is for a build
that should be quick and a binary that should be small.

## What Nix found

- The lexer passed the six checks as first written. Flex's rules carry
  over: maximal munch is the same, an order among rules becomes a
  subtraction, and what flex does with trailing context or a token of no
  characters has no counterpart: a path that runs into `${` is one token up
  to the brace, and what follows the closing brace is not path any more.
- A string's text holds no escape and no dollar: `Chars`, `Escape`,
  `Dollar`, `Dollars` are four tokens. With an escaped quote inside the text
  token, text, a quote and the separator would be a longer text, and the
  adjacency check through a raw mode refuses it.
- `{ }` before `:` and `{ }` alone are both written out: an empty list of
  formals and an empty list of bindings would be two reductions on one
  token.
- A list that may end in its separator, a function's formals, is a rule
  that holds itself; under a star it is not LR(1).
