# parso-nix

A parser of the Nix expression language into a typed tree, in the crate `parso-nix`; nothing is evaluated.

## Reads

- `parse(&str)` reads a text into its tree, `Expr`, whose types are in `syntax`: `ExprKind`, `Param`, `Pattern`, `Bind`, `Attr`, `Part` and the rest. Every node has its `Span` in bytes, and borrows its text from the input.
- `lossless(&str)` gives the tree with every token, comment and space; `print()` gives the input back byte for byte.
- `parse_recovering(&str)` goes on past errors, 32 at most, each repaired by the fewest tokens put in or left out; it gives the tree, the lossless tree and an error for each repair. A text `parse` takes is read the same way, with no errors.
- `grammar` is the whole language as one `parser!`: the tokens, in modes (a string and an indented string are modes of their own that `${` leaves and `}` comes back to), and the rules.

Text is kept as written: an escape as its two characters, an indented string's lines with their indentation. What they mean is left to whoever evaluates.

An error says the byte where it was found, what could have stood there, and the rule it was in. Where the catalogue in `messages` has a message for the parser's state, `help_text()` says it, such as "a binding ends with `;`".

## What differs from Nix

- A path with `${` in it is its first part and the interpolation (`ExprKind::PathInterp`); what follows the closing brace is read as it would be alone, so `./a${b}.c` is a selection of `c`.
- A tree nests no deeper than 2,048, counting every rule on the way down; past that a parse is refused with `nested too deep`.

## Example

```rust
use parso_nix::syntax::ExprKind;

fn main() {
    let text = "{ pkgs, ... }: { name = \"hello\"; } # a comment\n";
    let tree = parso_nix::parse(text).unwrap();
    assert!(matches!(tree.kind, ExprKind::Lambda { .. }));
    assert_eq!(parso_nix::lossless(text).unwrap().print(), text.as_bytes());

    let error = parso_nix::parse("{ a = 1 }").unwrap_err();
    assert_eq!(error.offset(), Some(8));
    assert_eq!(error.help_text(), Some("a binding ends with `;`: `{ a = 1; }`"));

    let repaired = parso_nix::parse_recovering("{ a = 1 b = 2; c = ; }");
    assert_eq!(repaired.errors.len(), 2);
    assert!(repaired.tree.is_some());
}
```

## Testing

- `tests/nix.rs` holds what is taken and what is refused to `rnix`. The two part on purpose where `rnix` takes what the language's own grammar refuses: `a ? b ? c`, and a function with no parentheses as an operand (`1 + x: x`, `a b: c`).
- `tests/tables.rs` checks the parse tables `parser!` emits against the reference tables, on the tree and on the error.
- `tools/plan-lab/src/bin/nix.rs` reads every `.nix` file under a directory, a nixpkgs checkout, with both parsers: which files each takes, damaged copies of them (a character taken out, put in or changed), and what the reading costs.
