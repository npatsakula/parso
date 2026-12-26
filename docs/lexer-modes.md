# Lexer modes

A regular token set cannot follow nesting. `/* a /* b */ c */` and
`` `a ${ `b ${c}` } d` `` need a stack, so `lexer!` has one.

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
```

- `main` is the top level, where lexing starts. It must define `ws`.
- A `mode` with its own `ws` line skips that whitespace. One with no `ws`
  line is **raw**: nothing is skipped and its tokens abut, as in a string
  body.
- `=> push x` enters mode `x`. `=> pop` returns to whichever mode pushed
  this one, so `}` closes a `{` or a `${` correctly without knowing which.
- `=> goto x` replaces the current mode with `x`. A later pop returns where
  the replaced mode would have, so an element's `tag → content → close` holds
  one stack slot however long it runs. A goto at the base changes the base.
- A pop at the base and an input ending inside a mode are errors
  (`ModedLexError::PopAtBase`, `ModedLexError::Unclosed`).
- A token belongs to one mode. Kinds are one flat space in declaration
  order, capped at 254 across all modes, so `K_*`, `tokens path;` and
  `compat::Bridge` work as they do for a plain lexer. To parse, map each
  kind through `Bridge::term_of`.

A lexer with no `mode` and no `=>` takes the plain path, and its expansion
does not change.

## The laws

Every moded lexer keeps both directions of the reversibility law:

- `print(ts) = Some(s)` ⟹ `lex(s) = Ok(ts)`
- `lex(s) = Ok(ts)` ⟹ `print(ts) = Some(s′)`, and `lex(s′) = Ok(ts)`

`print` replays the transitions and puts a token's mode's separator before
it, unless it is first or the mode is raw. Text in raw modes therefore
round-trips exactly, and whitespace elsewhere normalizes, as it always has.

### Printing

`print` returns `None` for a token illegal in the mode reached by replaying
the transitions, for an unbalanced sequence, and for abutting raw tokens that
would not lex back. `Chars("a") Chars("b")` spells one `Chars`, and no static
check can forbid that without forbidding the token. So a lexer with a raw mode
re-lexes its printed output and compares. The first law then holds by
construction.

### Lexing

The second law rests on construction checks:

| Check | Applies to |
| --- | --- |
| 1 nothing nullable, 2 tokens disjoint | every mode |
| 3 token vs ws, 4 separator in ws, 6 ws not too long | modes with `ws` |
| 5 adjacency, generalized below | every token |

The proof walks the original `s` and printed `s′` in step, with the same mode
stack. Suppose the tokens so far agree, and the next token `t` was lexed in
mode `M`.

If `M` has whitespace, `s′` has a separator there, and checks 3, 4 and 6 skip
exactly it and stop at `t`. Now take the longest match at `t`. The two inputs
agree from `t` up to the first separator `s′` inserted. A longer match inside
that stretch would also have matched in `s`, contradicting maximal munch.
Check 2 makes the longest match unique. So a different token needs a `long`
that crosses that first inserted separator.

That separator comes straight after `t`, or after a run of abutting tokens
through raw modes. So for `short` and `long` in one mode:

- if `short` can land in a mode with separator `c`: `short·c·Σ* ∩ long = ∅`
- for each token `e` reachable through raw modes from where `short` lands,
  whose own successor has separator `c`: `short·Σ*·e·c·Σ* ∩ long = ∅`

A pop lands in any mode that pushes this one, or that pushes a mode gotos lead
here from, an over-approximation that only rejects more. A goto lands in its
target. It needs nothing else from the proof: the walk relies only on both
inputs holding the same stack, and the stack is a function of the tokens so far,
which goto keeps true, and on knowing the modes a token can land in. Failing either is `LexCtorError::AdjacentTokensConflict`. With
no raw modes this is exactly a plain lexer's check 5.

Here is what it catches. With a raw mode between `(` and `)`, the input `(a)b`
prints as `(a) b`. A top-level token spelling `(a) b` would swallow the whole
run on the way back, so it is rejected, even though it only conflicts through
the raw mode.

## Engines and streaming

`ModedLexer` runs on the derivative engine and is the reference.
`ModedByteLexer` holds one `ByteLexer` per mode. `lexer!` emits `lexer()` and
`stepper()` for them.

The baked scan tier is off for moded lexers, so there is no `Scanner` impl,
no `lex` function, and no mask or SIMD path: mask classification reads bytes
without knowing the mode. A moded lexer is therefore slower than a plain one.
`ScanSource` and its rewind are not involved, so there is no stack checkpoint
to keep in step.

`ModedByteLexer::scan_step` keeps the purity `docs/streaming.md` promises. It
takes the mode as an argument and remembers nothing. The caller owns the
`ModeStack`, applies `transition(kind)` on each `Step::Token`, and checks the
stack is back at the base on `Step::Done`. Retrying a straddling token stays
exact, because the stack changes only when a token completes.

The stack is a heap `Vec` and nothing recurses, so hostile nesting costs memory
linear in the input and cannot overflow the call stack.
