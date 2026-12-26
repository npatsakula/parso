---
sidebar_position: 1
title: Build Your First Parser
---

# Build Your First Parser

In this guide you will write a checked arithmetic expression parser with `parso::parser!`, evaluate its typed AST, inspect its error messages, and see how Parso catches grammar bugs at compile time.

## 1. Add the dependency

```toml
[dependencies]
parso = { version = "0.1", features = ["macros"] }
```

## 2. Declare tokens, rules, and precedence

```rust
parso::parser! {
    calc {
        // Skipped between tokens (required at top level of text lexers).
        ws  = [' ' '\t' '\n'];

        // Tokens that carry text.
        Num = ['0'..='9']+ ('.' ['0'..='9']+)?;

        // Human-readable name used in syntax error messages.
        label Num = "a number";

        // Entry rule.
        start expr;

        // Precedence tiers go from loosest to tightest.
        rule expr {
            left { expr "+" expr = "add", expr "-" expr = "sub" }
            left { expr "*" expr = "mul", expr "/" expr = "div" }
            right { "-" expr = "neg" }
            Num          = "num",
            "(" expr ")" = "paren",
        }
    }
}
```

A few things to notice:
- Quoted strings inside rules (`"+"`, `"-"`, `"("`, `")"`) become exact tokens automatically—no separate token declarations needed.
- `= "add"` names the production, which becomes the Rust enum variant `ExprKind::Add`.
- `left { ... }` makes operators at that tier left-associative (`1 - 2 - 3` parses as `(1 - 2) - 3`). `right { ... }` is right-associative (and works for prefix operators like unary `-`). `none { ... }` refuses chaining (`a == b == c` is a syntax error).
- Precedence tiers do **not** show up in the generated tree—every alternative is a variant of `ExprKind`.

## 3. Evaluate the generated tree

```rust
use calc::{Expr, ExprKind};

fn eval(e: &Expr<'_>) -> f64 {
    match &e.kind {
        ExprKind::Add(l, r) => eval(l) + eval(r),
        ExprKind::Sub(l, r) => eval(l) - eval(r),
        ExprKind::Mul(l, r) => eval(l) * eval(r),
        ExprKind::Div(l, r) => eval(l) / eval(r),
        ExprKind::Neg(x)    => -eval(x),
        ExprKind::Num(text) => text.parse().expect("lexer matched a valid number"),
        ExprKind::Paren(x)  => eval(x),
    }
}

fn main() {
    let input = std::env::args()
        .nth(1)
        .unwrap_or_else(|| "2 * (3 + 4) - 1".to_string());

    match calc::parse(&input) {
        Ok(tree) => println!("{input} = {}", eval(&tree)),
        Err(e) => {
            eprintln!("{}", e.render(input.as_bytes()));
            std::process::exit(1);
        }
    }
}
```

`calc::parse` borrows `&str` payloads straight from `input`—zero string allocations.

## 4. See compile-time safety in action

### Ambiguous grammar

Drop the `left { ... }` tier and write an ambiguous rule:

```rust
parso::parser! {
    bad {
        ws = [' '];
        Id = ['a'..='z']+;
        start e;
        rule e {
            e "+" e = "add",
            Id      = "id",
        }
    }
}
```

This fails to compile with a concrete witness showing an input that has two parses: `Id '+' Id '+' Id` (either `(a + b) + c` or `a + (b + c)`).

### Overlapping tokens

Write a named keyword token alongside an identifier token:

```rust
parso::parser! {
    bad_lex {
        ws    = [' '];
        Let   = "let";
        Ident = ['a'..='z']+;
        start stmt;
        rule stmt { Let Ident }
    }
}
```

Parso refuses this because `"let"` matches both `Let` and `Ident`—token declaration order never silently decides ties. Fix it by adding `keywords;` (which subtracts every single-text token from all other tokens), or write `"let"` directly inside the rule (which `parser!` carves out automatically).

## 5. Keep larger grammars in `.parso` files

When a grammar grows beyond a few dozen lines, move it to its own file relative to `CARGO_MANIFEST_DIR`:

```rust
parso::parser!(pub file = "src/calc.parso");
```

Cargo rebuilds automatically when `src/calc.parso` changes, and errors point to `src/calc.parso:line:column`.

## Next steps

- Learn every AST type rule, spans, `parse_recovering`, and the byte-exact `lossless` tree in [Using the Generated AST & Lossless CST](./using-the-ast.md).
- Skip building a tree completely with `semantics;` or typestate readers in [Parsing Without an AST](./without-ast.md).
- Browse every keyword in the [`parser!` Complete Keyword Guide](../reference/parser-macro.md).
