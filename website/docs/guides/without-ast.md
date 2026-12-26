---
sidebar_position: 3
title: What If You Don't Need an AST?
---

# What If You Don't Need an AST?

Building a full tree allocates nodes you immediately throw away if you only want to **validate input**, **compute a result**, **populate a domain struct**, **stream events**, or **skip unused fields**.

Parso gives you three zero-AST paths—all backed by the same checked grammar:

| Need | Directive | How it runs |
|---|---|---|
| Evaluate / validate / construct custom types in one pass | `no_ast; semantics;` | Direct-coded LR or structured walk calls your trait methods as rules reduce |
| Yield events incrementally from a caller-driven session | `semantics; output foo;` | Resumable `semantics::Parser` pauses after named methods |
| Let your Rust code pull tokens and skip ignored subtrees | `no_ast; choose r; skip r;` (or `steps;`) | Top-down LL(1) cursor; `steps;` proves token order in the type system |
| Validate the entire input before running any side effects | `semantics::parse_tokens_by_tape` / `fold` | Full syntax check into a flat tape, then run actions |

## 1. Direct single-pass `semantics;`

Add `no_ast; semantics;` inside `parser!` (or `semantics;` inside `grammar!`) to emit a `semantics` module with a `Semantics<'i>` trait:

- One associated type per rule, inline group, and `@action`.
- One fallible method per production or action.
- Borrowed `&str` payloads, `Option` and `Vec` in input order, and `&mut self` for arenas, caches, or validation state.
- **No `Clone`, `Eq`, or `Hash` required** on your values.
- Setting a rule's associated type to `()` validates it without building a value.

```rust
parso::parser! {
    calc {
        ws  = [' '];
        Num = ['0'..='9']+;
        no_ast;
        semantics;
        start sum;
        rule sum {
            sum "+" Num = "add",
            Num         = "num",
        }
    }
}

struct Eval;

impl<'i> calc::semantics::Semantics<'i> for Eval {
    type Error = std::num::ParseIntError;
    type Sum = u64;

    fn sum_num(&mut self, _span: calc::semantics::Span, text: &str) -> Result<u64, Self::Error> {
        text.parse()
    }

    fn sum_add(
        &mut self,
        _span: calc::semantics::Span,
        left: u64,
        right: &str,
    ) -> Result<u64, Self::Error> {
        Ok(left + right.parse::<u64>()?)
    }
}

assert_eq!(calc::semantics::parse("1 + 2 + 3", &mut Eval).unwrap(), 6);
```

- Semantic errors return `semantics::Error::Semantic`; lexing, syntax, and nesting failures return `Error::Syntax`.
- In direct batch parsing, methods run as productions reduce—no tape allocated. If later input has a syntax error, earlier actions are **not rolled back**, and the syntax error takes priority. Use `parse_tokens_by_tape` if you need validation before any side effect runs.

### Mid-production actions (`@name`)

Place `@head` anywhere inside a production to run logic as soon as the prefix before it completes—for example, validating a tag header or pushing context before reading the body:

```rust
parso::parser! {
    staged {
        ws  = [' '];
        Num = ['0'..='9']+;
        no_ast;
        semantics;
        start value;
        rule value {
            left { value "+" @head Num = "add" }
            Num = "num",
        }
    }
}
```

The generated `head(&mut self, span, lhs)` method runs **before** the right-hand `Num` is consumed. Its return value replaces the prefix values (so even move-only non-`Clone` types work cleanly), and `value_add` receives `(span, head_output, rhs)`.

### Incremental sessions (`semantics::Parser` + `output`)

For event-style parsing, `semantics::Parser::scan(input)` drives lexing and parsing incrementally:

```rust
let mut parser = calc::semantics::Parser::scan("1 + 2 + 3");
let mut eval = Eval;
let value = loop {
    match parser.advance_scan(&mut eval) {
        calc::semantics::Progress::Finished  => break parser.take_root(),
        calc::semantics::Progress::Output    => { /* inspect emitted item */ }
        calc::semantics::Progress::Error     => panic!("{:?}", parser.take_error()),
        calc::semantics::Progress::NeedInput => unreachable!(),
    }
};
```

Add `output item, other;` to pause **only** after the methods you care about (everything else runs straight through inside each step). Call `reset` / `reset_scan` to reuse allocations across documents.

## 2. Pull-based readers (`choose`, `skip`, and `steps;`)

When your Rust type knows what field it wants next—like a JSON/MsgPack struct deserializer skipping unknown keys—ask the grammar for LL(1) decision helpers:

- `choose rule;` emits `choose_<rule>(kind)` and `next_<rule>` / `peek_<rule>` on `Reader<'i>`.
- `skip rule;` emits `skip_<rule>()`, which skips an entire value using a heap-backed stack (zero allocations for AST nodes, safe against deep nesting).

```rust
parso::parser! {
    nums {
        ws  = [' '];
        Num = ['0'..='9']+;
        no_ast;
        start item;
        choose item;
        skip item;
        rule item {
            Num           = "num",
            "[" item* "]" = "list",
        }
    }
}

use nums::grammar::Prod;
use parso::Error;

fn sum(cur: &mut nums::Reader<'_>) -> Result<u64, Error> {
    let at = cur.pos();
    match cur.next_item("a number or a list")? {
        (Prod::num, tok) => cur
            .text(tok)
            .parse()
            .map_err(|_| cur.error_at(at, "a 64-bit integer", "number out of range")),
        (Prod::list, _) => {
            let mut total = 0;
            while cur.peek_item().is_some() {
                total += sum(cur)?;
            }
            cur.expect(nums::token::K_RBracket, "a number, a list or ']'")?;
            Ok(total)
        }
        _ => unreachable!("`item` has two productions"),
    }
}

let mut cur = nums::Reader::new("[1 [2 3] 4]");
assert_eq!(sum(&mut cur).unwrap(), 10);

// Skip an entire nested list without decoding it
let mut cur = nums::Reader::new("[1 [2 3]] 4");
cur.skip_item().unwrap();
let four = cur.next("a number").unwrap();
assert_eq!(cur.text(four), "4");
```

*(Rules with an empty production only get `peek_<rule>`, because taking the lookahead token might consume a token belonging to whatever follows.)*

### `steps;`: grammar order enforced by the type system

Add `steps;` when every rule is LL(1) and you want the Rust compiler to prove your hand-written reader reads every token **once and in order**. Parso emits zero-sized, non-`Copy` typestate structs (`At_<rule>_<prod>_<n><K>`, `Enter_<rule><K>`, `Choice_<rule><K>`, `Held`): forgetting a comma, reading a token twice, or returning early before a rule closes becomes a **compile error**.

## 3. Reduction tape (`parse_kinds` / `semantics::fold`)

If you want to validate an entire input before triggering any callbacks—or run multiple independent passes over the same parsed structure—use:
- `semantics::parse_tokens_by_tape` (validates everything first, then executes `Semantics` methods).
- `semantics::fold` (replays `Semantics` over an already-parsed tape).
- Standalone `grammar!` without `ast;` (`parse_kinds`), which writes reductions straight to a flat tape.
