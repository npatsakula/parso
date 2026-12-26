//! A description as the text it is written in: what `lexer!`,
//! `grammar!` and `parser!` take between their braces' name and end,
//! and what [`crate`]'s loader reads back to the same description.
//!
//! The text is no copy of what was written: comments are gone, every
//! `let` stands first, and a part is in parentheses wherever leaving
//! them out would make another description of it.

use crate::bytes::{Action, Bytes};
use crate::grammar::{Alt, Assoc, Grammar, Item};
use crate::lexer::{Expr, ExprKind, Then, Token};
use crate::parser::{Parser, Tokens};
use parso_core::counted::{Count, CountFrom, Written};
use std::fmt::Write as _;

const INDENT: &str = "    ";

// ---- a lexer over text

/// How tightly an expression holds together: an atom, a postfix, a
/// sequence, a difference, a choice.
fn level(expr: &Expr) -> u8 {
    match expr.kind {
        ExprKind::Sym(_) | ExprKind::Str(_) | ExprKind::Fold(_) | ExprKind::Class(..) | ExprKind::Named(_) => 0,
        ExprKind::Star(_) | ExprKind::Plus(_) | ExprKind::Opt(_) => 1,
        ExprKind::Concat(_) => 2,
        ExprKind::Diff(_) => 3,
        ExprKind::Alt(_) => 4,
    }
}

/// `expr` where only what holds tighter than `under` stands bare.
fn expr_under(expr: &Expr, under: u8, out: &mut String) {
    if level(expr) >= under {
        out.push('(');
        expr_top(expr, out);
        out.push(')');
    } else {
        expr_top(expr, out);
    }
}

fn expr_top(expr: &Expr, out: &mut String) {
    let joined = |parts: &[Expr], between: &str, under: u8, out: &mut String| {
        for (i, part) in parts.iter().enumerate() {
            if i > 0 {
                out.push_str(between);
            }
            expr_under(part, under, out);
        }
    };
    match &expr.kind {
        ExprKind::Sym(c) => write!(out, "{c:?}").unwrap(),
        ExprKind::Str(s) => write!(out, "{s:?}").unwrap(),
        ExprKind::Fold(s) => write!(out, "{s:?}i").unwrap(),
        ExprKind::Named(name) => out.push_str(name),
        ExprKind::Class(ranges, negated) => {
            out.push('[');
            if *negated {
                out.push('^');
            }
            for (i, (lo, hi)) in ranges.iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                match lo == hi {
                    true => write!(out, "{lo:?}").unwrap(),
                    false => write!(out, "{lo:?}..={hi:?}").unwrap(),
                }
            }
            out.push(']');
        }
        // A part of its own kind is in parentheses: bare, it would be
        // more parts of this one.
        ExprKind::Concat(parts) => joined(parts, " ", 2, out),
        ExprKind::Diff(parts) => joined(parts, " - ", 3, out),
        ExprKind::Alt(parts) => joined(parts, " | ", 4, out),
        ExprKind::Star(inner) | ExprKind::Plus(inner) | ExprKind::Opt(inner) => {
            expr_under(inner, 2, out);
            out.push(match expr.kind {
                ExprKind::Star(_) => '*',
                ExprKind::Plus(_) => '+',
                _ => '?',
            });
        }
    }
}

fn text_token(token: &Token, indent: &str, out: &mut String) {
    write!(out, "{indent}{} = ", token.name).unwrap();
    expr_top(&token.expr, out);
    match &token.then {
        Then::Stay => {}
        Then::Pop => out.push_str(" => pop"),
        Then::Push(mode, _) => write!(out, " => push {mode}").unwrap(),
        Then::Goto(mode, _) => write!(out, " => goto {mode}").unwrap(),
    }
    out.push_str(";\n");
}

fn text_statements(lexer: &crate::lexer::Lexer, out: &mut String) {
    if lexer.keywords {
        writeln!(out, "{INDENT}keywords;").unwrap();
    }
    for named in &lexer.lets {
        write!(out, "{INDENT}let {} = ", named.name).unwrap();
        expr_top(&named.expr, out);
        out.push_str(";\n");
    }
    write!(out, "{INDENT}ws = ").unwrap();
    expr_top(&lexer.ws, out);
    out.push_str(";\n");
    for token in &lexer.tokens {
        text_token(token, INDENT, out);
    }
    for comment in &lexer.comments {
        write!(out, "{INDENT}comment {:?}", comment.open).unwrap();
        if let Some(close) = &comment.close {
            write!(out, " {close:?}").unwrap();
        }
        out.push_str(";\n");
    }
    for mode in &lexer.modes {
        writeln!(out, "{INDENT}mode {} {{", mode.name).unwrap();
        let inner = format!("{INDENT}{INDENT}");
        if let Some(ws) = &mode.ws {
            write!(out, "{inner}ws = ").unwrap();
            expr_top(ws, out);
            out.push_str(";\n");
        }
        for token in &mode.tokens {
            text_token(token, &inner, out);
        }
        writeln!(out, "{INDENT}}}").unwrap();
    }
}

/// A lexer over text, as `lexer!` takes it.
pub fn lexer(lexer: &crate::lexer::Lexer) -> String {
    let mut out = format!("{} {{\n", lexer.name);
    text_statements(lexer, &mut out);
    out.push_str("}\n");
    out
}

// ---- a lexer over bytes

fn bytes_expr(bytes: &Bytes, out: &mut String) {
    // What stands bare as a part of a sequence or under a postfix.
    let part = |inner: &Bytes, out: &mut String| match inner {
        Bytes::Concat(_) => {
            out.push('(');
            bytes_expr(inner, out);
            out.push(')');
        }
        _ => bytes_expr(inner, out),
    };
    match bytes {
        Bytes::Class(ranges, negated) => {
            out.push('[');
            if *negated {
                out.push('^');
            }
            for (i, (lo, hi)) in ranges.iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                match lo == hi {
                    true => write!(out, "0x{lo:02X}").unwrap(),
                    false => write!(out, "0x{lo:02X}..=0x{hi:02X}").unwrap(),
                }
            }
            out.push(']');
        }
        Bytes::Text(text) => match text[..] {
            [one] => write!(out, "0x{one:02X}").unwrap(),
            _ => {
                out.push_str("b\"");
                for b in text {
                    match b {
                        b'"' | b'\\' => write!(out, "\\{}", *b as char).unwrap(),
                        0x20..=0x7E => out.push(*b as char),
                        _ => write!(out, "\\x{b:02X}").unwrap(),
                    }
                }
                out.push('"');
            }
        },
        Bytes::Any => out.push_str("any"),
        Bytes::Named(name) => out.push_str(name),
        Bytes::Concat(parts) => {
            for (i, inner) in parts.iter().enumerate() {
                if i > 0 {
                    out.push(' ');
                }
                part(inner, out);
            }
        }
        // A choice is always in parentheses: between a token's forms a
        // bare `|` is the next form.
        Bytes::Alt(parts) => {
            out.push('(');
            for (i, inner) in parts.iter().enumerate() {
                if i > 0 {
                    out.push_str(" | ");
                }
                bytes_expr(inner, out);
            }
            out.push(')');
        }
        Bytes::Star(inner) | Bytes::Plus(inner) | Bytes::Opt(inner) | Bytes::Times(inner, _) | Bytes::Upto(inner, _) => {
            part(inner, out);
            match bytes {
                Bytes::Star(_) => out.push('*'),
                Bytes::Plus(_) => out.push('+'),
                Bytes::Opt(_) => out.push('?'),
                Bytes::Times(_, n) => write!(out, "{{{n}}}").unwrap(),
                Bytes::Upto(_, n) => write!(out, "{{..{n}}}").unwrap(),
                _ => unreachable!("matched above"),
            }
        }
    }
}

/// `[k *] source [+ k]`, `last` before a field the header already has.
fn count(count: Count, last: bool, out: &mut String) {
    if count.from == CountFrom::Tag(0) && count.times == 1 && count.plus >= 0 {
        // The same count whatever the header: nothing of it is read.
        return write!(out, "{}", count.plus).unwrap();
    }
    if count.times != 1 {
        write!(out, "{} * ", count.times).unwrap();
    }
    if last {
        out.push_str("last ");
    }
    match count.from.written() {
        Written::Tag(mask) => write!(out, "tag & 0x{mask:02X}").unwrap(),
        Written::Big(1) => out.push_str("u8"),
        Written::Big(width) => write!(out, "u{}", u32::from(width) * 8).unwrap(),
        Written::Little(width) => write!(out, "u{}le", u32::from(width) * 8).unwrap(),
        Written::Varint => out.push_str("varint"),
    }
    match count.plus {
        0 => {}
        plus if plus > 0 => write!(out, " + {plus}").unwrap(),
        plus => write!(out, " - {}", -i16::from(plus)).unwrap(),
    }
}

fn form(form: &crate::bytes::Form, out: &mut String) {
    let before = out.len();
    bytes_expr(&form.header, out);
    let (word, counted) = match form.action {
        Action::Plain => return,
        Action::Open => ("items", None),
        Action::Bytes(c, last) => ("bytes", Some((c, last))),
        Action::Items(c, last) => ("items", Some((c, last))),
        Action::Extent(c, last) => ("extent", Some((c, last))),
    };
    if out.len() > before {
        out.push(' ');
    }
    write!(out, "{word}(").unwrap();
    match counted {
        Some((c, last)) => count(c, last, out),
        None => out.push_str(".."),
    }
    out.push(')');
}

fn bytes_statements(lexer: &crate::bytes::Lexer, out: &mut String) {
    for named in &lexer.lets {
        write!(out, "{INDENT}let {} = ", named.name).unwrap();
        // At the top of a `let` a choice is read bare or not, the same.
        bytes_expr(&named.bytes, out);
        out.push_str(";\n");
    }
    for token in &lexer.tokens {
        write!(out, "{INDENT}{}{} = ", if token.top { "top " } else { "" }, token.name).unwrap();
        for (i, one) in token.forms.iter().enumerate() {
            if i > 0 {
                out.push_str(" | ");
            }
            form(one, out);
        }
        out.push_str(";\n");
    }
    if let Some(end) = &lexer.end {
        write!(out, "{INDENT}end {}", end.name).unwrap();
        if let Some((_, close)) = &end.close {
            out.push_str(" = ");
            bytes_expr(close, out);
        }
        out.push_str(";\n");
    }
}

/// A byte lexer's names, each with its forms as they are written: the
/// parts `let` named, the tokens, the end token.
pub(crate) fn bytes_lines(lexer: &crate::bytes::Lexer) -> Vec<(String, Vec<String>)> {
    let text = |write: &dyn Fn(&mut String)| {
        let mut out = String::new();
        write(&mut out);
        out
    };
    let mut lines: Vec<(String, Vec<String>)> = Vec::new();
    for token in &lexer.tokens {
        lines.push((token.name.clone(), token.forms.iter().map(|one| text(&|out| form(one, out))).collect()));
    }
    if let Some(end) = &lexer.end {
        let close = match &end.close {
            Some((_, close)) => text(&|out| bytes_expr(close, out)),
            None => "/* no bytes: where a container's last item stops */".to_string(),
        };
        lines.push((end.name.clone(), vec![close]));
    }
    lines.extend(lexer.lets.iter().map(|named| (named.name.clone(), vec![text(&|out| bytes_expr(&named.bytes, out))])));
    lines
}

/// A lexer over bytes, as `lexer!` takes it.
pub fn bytes(lexer: &crate::bytes::Lexer) -> String {
    let mut out = format!("bytes {} {{\n", lexer.name);
    bytes_statements(lexer, &mut out);
    out.push_str("}\n");
    out
}

// ---- a grammar

fn items(items: &[Item], out: &mut String) {
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        match item {
            Item::Char(c) => write!(out, "{c:?}").unwrap(),
            Item::Text(text, _) => write!(out, "{text:?}").unwrap(),
            Item::Ref(name, _) => out.push_str(name),
            // No rule can say a tier but by its name, which a model has.
            Item::Tier(nt) => out.push_str(nt),
            Item::Opt(inner) => {
                out.push('[');
                self::items(inner, out);
                out.push(']');
            }
            Item::Rep { items: inner, plus } => {
                out.push('(');
                self::items(inner, out);
                out.push_str(if *plus { ")+" } else { ")*" });
            }
            Item::Group(alts) => {
                out.push('(');
                for (i, alt) in alts.iter().enumerate() {
                    if i > 0 {
                        out.push_str(" | ");
                    }
                    self::items(&alt.items, out);
                    if let Some(label) = &alt.label {
                        write!(out, " = {:?}", label.name).unwrap();
                    }
                }
                out.push(')');
            }
            Item::Named(name, inner) => {
                write!(out, "{}:", name.name).unwrap();
                self::items(std::slice::from_ref(&**inner), out);
            }
            Item::Sep { item, sep, plus, trailing } => {
                out.push_str(match (plus, trailing) {
                    (false, false) => "sep(",
                    (true, false) => "sep1(",
                    (false, true) => "sep_trailing(",
                    (true, true) => "sep1_trailing(",
                });
                self::items(item, out);
                out.push_str(", ");
                self::items(sep, out);
                out.push(')');
            }
        }
    }
}

fn alts(alts: &[Alt], indent: &str, out: &mut String) {
    for alt in alts {
        out.push_str(indent);
        let before = out.len();
        items(&alt.items, out);
        // A rule's only production may have no label.
        match alt.label.is_empty() {
            true => out.push_str(",\n"),
            false => {
                if out.len() > before {
                    out.push(' ');
                }
                writeln!(out, "= {:?},", alt.label).unwrap();
            }
        }
    }
}

fn names(word: &str, named: &[crate::grammar::Named], out: &mut String) {
    if !named.is_empty() {
        let list: Vec<&str> = named.iter().map(|n| n.name.as_str()).collect();
        writeln!(out, "{INDENT}{word} {};", list.join(", ")).unwrap();
    }
}

/// The grammar's statements; `whole` is false for a parser's, which
/// says no `tokens`, `terminal`, `ast` or `reader`.
fn grammar_statements(grammar: &Grammar, whole: bool, out: &mut String) {
    if let (true, Some(path)) = (whole, &grammar.tokens) {
        writeln!(out, "{INDENT}tokens {};", path.name).unwrap();
    }
    if let Some(start) = &grammar.start {
        writeln!(out, "{INDENT}start {};", start.name).unwrap();
    }
    for (c, words) in &grammar.labels {
        writeln!(out, "{INDENT}label {c:?} = {words:?};").unwrap();
    }
    for (token, words) in &grammar.token_labels {
        writeln!(out, "{INDENT}label {token} = {words:?};").unwrap();
    }
    if whole {
        for terminal in &grammar.terminals {
            writeln!(out, "{INDENT}terminal {:?} = {};", terminal.exact, terminal.token.name).unwrap();
        }
    }
    names("ignore", &grammar.ignores, out);
    if let Some(limit) = grammar.nesting {
        writeln!(out, "{INDENT}nesting {limit};").unwrap();
    }
    for skip in &grammar.skips {
        writeln!(out, "{INDENT}skip {};", skip.name).unwrap();
    }
    names("choose", &grammar.chooses, out);
    let ast = if grammar.ast_spans { "ast spans" } else { "ast" };
    let flags = [("tables", grammar.tables, true), ("steps", grammar.steps.is_some(), true), (ast, grammar.ast.is_some(), whole), ("reader", grammar.reader.is_some(), whole)];
    for (word, set, said) in flags {
        if set && said {
            writeln!(out, "{INDENT}{word};").unwrap();
        }
    }
    for rule in &grammar.rules {
        writeln!(out, "{INDENT}rule {} {{", rule.name).unwrap();
        let inner = format!("{INDENT}{INDENT}");
        for tier in &rule.tiers {
            let word = match tier.assoc {
                Assoc::Left => "left",
                Assoc::Right => "right",
                Assoc::None => "none",
            };
            match &tier.name {
                Some(name) => writeln!(out, "{inner}{word} {} {{", name.name).unwrap(),
                None => writeln!(out, "{inner}{word} {{").unwrap(),
            }
            alts(&tier.alts, &format!("{inner}{INDENT}"), out);
            writeln!(out, "{inner}}}").unwrap();
        }
        alts(&rule.alts, &inner, out);
        writeln!(out, "{INDENT}}}").unwrap();
    }
}

/// A grammar, as `grammar!` takes it.
pub fn grammar(grammar: &Grammar) -> String {
    let mut out = format!("{} {{\n", grammar.name);
    grammar_statements(grammar, true, &mut out);
    out.push_str("}\n");
    out
}

/// A parser, as `parser!` takes it: its tokens, then its rules.
pub fn parser(parser: &Parser) -> String {
    let mut out = String::new();
    match &parser.tokens {
        Tokens::Text(lexer) => {
            writeln!(out, "{} {{", parser.grammar.name).unwrap();
            text_statements(lexer, &mut out);
        }
        Tokens::Bytes(lexer) => {
            writeln!(out, "bytes {} {{", parser.grammar.name).unwrap();
            bytes_statements(lexer, &mut out);
        }
    }
    grammar_statements(&parser.grammar, false, &mut out);
    out.push_str("}\n");
    out
}
