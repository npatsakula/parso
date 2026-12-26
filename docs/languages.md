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
it is in: `Expr::Add(Box<Expr>, Box<Expr>)`. Nothing of the tiers shows.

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

## Nesting

`nesting 2048;` is how deep the tree may be. The fold counts each value's
depth beside where it started, an enum a level and a list or an option in
its holder's, and stops at the first value past the limit: `nested too
deep`. The fold itself never recursed; what does is dropping, comparing and
printing a tree, and `((((…` or `1 + 1 + 1 + …` two hundred thousand long
would overflow the stack there.

## Tables past the direct tier

Canonical LR(1) of a language has thousands of states, Nix 3,324, and the
direct tier, a `match` a state, stops at 2,048: past that rustc does not
finish in reasonable time or memory. Such a grammar's tables are written
out as data and walked by one loop that writes the same tape.

A state's row of actions and its row of gotos are each one of far fewer
than there are states, 2,551 and 1,067 for Nix, so each row is there once
and a state is its two rows. The walk keeps those and no state number: an
action or a goto says the rows of the state it leads to, the stack holds a
state's row of gotos, and an error is said by the row of actions it stopped
in. A step is then two loads one after the other.

Not done, and where the time is (BENCHMARKS.md): the states are canonical,
where merging them as Pager or IELR(1) does keeps the language and gives a
tenth of them; and a tier costs a reduction a token for each tier an
operand passes through, 4.1 a token in nixpkgs, which eliminating unit
productions from the automaton takes out.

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
