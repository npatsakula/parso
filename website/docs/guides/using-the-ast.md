---
sidebar_position: 2
title: Using the Generated AST & Lossless CST
---

# Using the Generated AST & Lossless CST

By default, `parso::parser!` generates a strongly typed AST module (`ast;` is always on unless you write `no_ast;`). It also generates `parse_recovering` and a byte-exact `lossless` CST for tools like linters, formatters, and editors.

## How grammar constructs map to Rust types

- A **rule with multiple productions** (or one labeled production) generates two types:
  - `Rule<'i>` — a struct carrying the node's span and `pub kind: RuleKind<'i>`.
  - `RuleKind<'i>` — an enum with one variant per production label (`"add"` → `Add`).
- A **rule with one unlabeled production** generates a single struct whose fields are its named symbols.

Each symbol inside a production maps predictably:

| Grammar syntax | Generated Rust type |
|---|---|
| Fixed-text token (`"+"`, `"let"`) | *(omitted — carries no extra information)* |
| Any other token (`Num`, `Ident`) | `&'i str` (borrowed slice of input) |
| Rule (`expr`) | That rule's struct (`Expr<'i>`) |
| `x?`, `[ x y ]` | `Option<T>`, or `bool` if nothing inside carries data |
| `x*`, `x+`, `sep(…)`, `sep1(…)`, `sep_trailing(…)`, `sep1_trailing(…)` | `Vec<T>`, or `usize` if nothing inside carries data |
| `( a \| b )` | Enum `<Rule>Group<n>` with variants `Alt0`, `Alt1`, … |
| `( a = "plus" \| b = "minus" )` | Enum with named variants `Plus`, `Minus` |
| `name:x` | Named struct/variant field `name` (raw if Rust keyword, e.g. `else:expr` → `r#else`) |
| Multiple unnamed kept symbols | Tuple variant `(T0, T1, …)` |
| Self-recursive field | Automatically wrapped in `Box<…>` |

Names are converted to Rust casing (`members_rest` becomes `MembersRest`). Within one production, either name **all** kept symbols or **none** of them.

## Working with named fields and spans

```rust
parso::parser! {
    list {
        ws  = [' '];
        Num = ['0'..='9']+;
        label Num = "a number";
        start list;
        rule list {
            "[" items:sep(item, ",") "]"
        }
        rule item {
            Num  = "num",
            list = "nested",
        }
    }
}

use list::ItemKind;

let text = "[1, [2, 3]]";
let tree = list::parse(text).unwrap();

assert_eq!(tree.items[0].kind, ItemKind::Num("1"));
assert!(matches!(tree.items[1].kind, ItemKind::Nested(_)));
assert_eq!(&text[tree.items[1].span().range()], "[2, 3]");
```

- `node.span()` returns a `parso::Span` covering the first token through the last token.
- Equality compares **shape, not byte position**—convenient for unit tests.
- Don't need spans? Call `parse_as::<()>(text)` to build the exact same tree without storing spans.

## Nesting depth limits

Trees are constructed iteratively on the heap, so parsing never blows the call stack. However, dropping, comparing, or printing a very deep Rust AST recurses—so `parso::parser!` defaults to:

```text
nesting 512;
```

Deeper inputs fail cleanly with `ErrorKind::Limit { what: "nesting", limit: 512 }`. Change it with `nesting 1024;` or opt out with `nesting unlimited;` (note that standalone `grammar!` has no default limit unless you write `nesting N;`).

## Error recovery & the lossless CST

Every `parser!` without `no_ast;` also emits:

- **`lossless(input)`** — returns a `parso::lossless::Lossless` concrete syntax tree keeping **every token, comment, and whitespace byte**. `tree.print()` always equals `input.as_bytes()` byte for byte.
- **`parse_recovering(input)`** — repairs syntax errors by minimal token insertions/deletions and returns the repaired typed tree, its lossless tree, and all errors collected.

```rust
parso::parser! {
    args {
        ws  = [' '];
        Num = ['0'..='9']+;
        comment "#";
        start args;
        rule args { "(" items:sep(Num, ",") ")" }
    }
}

let text = "(1, 2 # two\n, 3)";
let cst = args::lossless(text).unwrap();
assert_eq!(cst.print(), text.as_bytes());

let repaired = args::parse_recovering("(1 2, 3)");
assert_eq!(repaired.errors.len(), 1);
assert_eq!(repaired.tree.unwrap().items, ["1", "2", "3"]);
```

Whitespace and comments attach as **leading trivia** to the following token; whatever trails the last token becomes the tree's **trailing trivia**.

:::note Typed AST vs lossless CST
The typed AST drops fixed punctuation (`"("`, `","`) and trivia, so it has no printer. Whenever you need formatting, refactoring, or source-preserving edits, use `lossless(input)`.
:::

## Current AST limits

- A `sep(...)` separator that carries text or a rule cannot fit in `Vec<Item>` (it would drop the separator); write such a list out as ordinary rules instead.
- A grammar with `x+` skips the LL(1) one-pass shortcut and builds through direct LR(1).
- Grammars with more than 2,048 LR states automatically use the tabled, tape-backed fallback.
