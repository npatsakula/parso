# astlf

Askar Safin's Haskell reference for parso's engine, from the `astlf.tar` he
shared in December 2022. parso's lexer and grammar checks are ports of it:

| Here | In parso |
|---|---|
| `Lex.hs`, `lexer` (`intLexer`) | `core/core/src/lex.rs` — the reversible lexer |
| `Lex.hs`, `contextFree` | `core/core/src/cfg.rs` — grammar checks, ambiguity search |
| `Kleene` package, as `Lex.hs` uses it | `core/core/src/re.rs` |
| `Main.hs` | a front end: reads a grammar file and runs it |
| `o.test` | a sample input for `Main.hs` |
| `Dockerfile` | builds and runs it (Debian bullseye, GHC 8.10.4) |

The files are as he shared them; the comments in them are partly in Russian.
To run it: `docker build vendor/astlf`, which ends with `./Main o.test`.

## Posts

`posts/` holds his writing on the problem, as plain text taken from the public
archives, each with its source link:

- `2021-01-how-to-do-reversible-parsing.md` — the problem: five requirements
  (lex + CFG, ambiguity checked before input, guaranteed round trip, AST rather
  than parse tree, grammars built at run time) and the tools he ruled out.
- `2021-05-check-cfg-ambiguity.md` — announcing `check-cfg-ambiguity`, the
  bounded brute-force ambiguity check.
- `2021-07-reversible-parsing-solved.md` — the first version of `Lex.hs`: the
  round-trip laws `lexer` and `contextFree` guarantee, and the status of the
  five requirements.
- `2024-06-never-use-parser-combinators-and-peg.md` — why CFG over PEG, with
  the PTS grammar whose `A :: B ==> C` ambiguity Parsec hid. parso's tests use
  that grammar (`cfg.rs`, `the_posts_grammar_*`; `macros/src/lib.rs`).

## Licence

The July 2021 post says of the first version of this code: "Assume this code
as public domain." The tarball carries no licence of its own. The posts are his
and are kept here for reference, with their links.
