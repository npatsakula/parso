//! A description as EBNF, for a person to read: the rules a line each,
//! their alternatives under one another, and no word of what a parser
//! does with them.
//!
//! ```text
//! expr   ::= expr "+" expr_1
//!          | expr_1
//! expr_1 ::= Num
//!          | "(" expr ")"
//! Num    ::= [0-9]+
//! ```
//!
//! A rule's tiers are rules of their own, the loosest under the rule's
//! name and each next one numbered, or under its name if it has one: in
//! a tier the rule at an end of a production is the tier on the side
//! its operators group to and the next on the other. `sep(x, s)` is
//! `(x (s x)*)?`. A production's label is not shown.

use crate::grammar::{Assoc, Grammar, Item, Rule};
use crate::lexer::{Expr, ExprKind};
use crate::parser::{Parser, Tokens};
use std::fmt::Write as _;

/// Text in double quotes, as EBNF writes a terminal.
fn quoted(text: &str, out: &mut String) {
    out.push('"');
    for c in text.chars() {
        match c {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if c.is_control() => write!(out, "\\u{{{:X}}}", c as u32).unwrap(),
            c => out.push(c),
        }
    }
    out.push('"');
}

/// A character inside a class.
fn member(c: char, out: &mut String) {
    match c {
        '\n' => out.push_str("\\n"),
        '\r' => out.push_str("\\r"),
        '\t' => out.push_str("\\t"),
        ' ' => out.push_str("\\s"),
        '\\' | ']' | '[' | '^' | '-' => {
            out.push('\\');
            out.push(c);
        }
        c if c.is_control() => write!(out, "\\u{{{:X}}}", c as u32).unwrap(),
        c => out.push(c),
    }
}

fn level(expr: &Expr) -> u8 {
    match expr.kind {
        ExprKind::Sym(_) | ExprKind::Str(_) | ExprKind::Fold(_) | ExprKind::Class(..) | ExprKind::Named(_) => 0,
        ExprKind::Star(_) | ExprKind::Plus(_) | ExprKind::Opt(_) => 1,
        ExprKind::Concat(_) => 2,
        ExprKind::Diff(_) => 3,
        ExprKind::Alt(_) => 4,
    }
}

fn expr(expr: &Expr, under: u8, out: &mut String) {
    let open = level(expr) >= under;
    if open {
        out.push('(');
    }
    let joined = |parts: &[Expr], between: &str, under: u8, out: &mut String| {
        for (i, part) in parts.iter().enumerate() {
            if i > 0 {
                out.push_str(between);
            }
            self::expr(part, under, out);
        }
    };
    match &expr.kind {
        ExprKind::Sym(c) => quoted(&c.to_string(), out),
        ExprKind::Str(s) => quoted(s, out),
        // In any case, as a regular expression's flag says it.
        ExprKind::Fold(s) => {
            quoted(s, out);
            out.push('i');
        }
        ExprKind::Named(name) => out.push_str(name),
        ExprKind::Class(ranges, negated) => {
            out.push('[');
            if *negated {
                out.push('^');
            }
            for (lo, hi) in ranges {
                member(*lo, out);
                if lo != hi {
                    out.push('-');
                    member(*hi, out);
                }
            }
            out.push(']');
        }
        ExprKind::Concat(parts) => joined(parts, " ", 2, out),
        ExprKind::Diff(parts) => joined(parts, " - ", 3, out),
        ExprKind::Alt(parts) => joined(parts, " | ", 4, out),
        ExprKind::Star(inner) | ExprKind::Plus(inner) | ExprKind::Opt(inner) => {
            self::expr(inner, 2, out);
            out.push(match expr.kind {
                ExprKind::Star(_) => '*',
                ExprKind::Plus(_) => '+',
                _ => '?',
            });
        }
    }
    if open {
        out.push(')');
    }
}

/// A sequence of a production; `own` is what the rule's own name is at
/// its first and its last place, in a tier.
fn items(items: &[Item], own: Option<(&str, &str, &str)>, out: &mut String) {
    for (i, item) in items.iter().enumerate() {
        if i > 0 {
            out.push(' ');
        }
        // One thing under a postfix stands bare; more are in parentheses.
        let group = |inner: &[Item], out: &mut String| match inner {
            [Item::Char(_) | Item::Text(..) | Item::Ref(..) | Item::Tier(_) | Item::Group(_) | Item::Named(..)] => self::items(inner, None, out),
            _ => {
                out.push('(');
                self::items(inner, None, out);
                out.push(')');
            }
        };
        // A name is the tree's, not the language's.
        match item.unnamed() {
            Item::Char(c) => quoted(&c.to_string(), out),
            Item::Text(text, _) => quoted(text, out),
            Item::Ref(name, _) => match own {
                Some((rule, first, _)) if name == rule && i == 0 && items.len() > 1 => out.push_str(first),
                Some((rule, _, last)) if name == rule && i + 1 == items.len() && items.len() > 1 => out.push_str(last),
                _ => out.push_str(name),
            },
            Item::Tier(nt) => out.push_str(nt),
            Item::Opt(inner) => {
                group(inner, out);
                out.push('?');
            }
            Item::Rep { items: inner, plus } => {
                group(inner, out);
                out.push(if *plus { '+' } else { '*' });
            }
            Item::Group(alts) => {
                out.push('(');
                for (i, alt) in alts.iter().enumerate() {
                    if i > 0 {
                        out.push_str(" | ");
                    }
                    self::items(&alt.items, None, out);
                }
                out.push(')');
            }
            Item::Named(..) => unreachable!("seen through above"),
            Item::Sep { item, sep, plus, trailing } => {
                // `x (s x)*`, and all of it optional where none is one.
                if !*plus {
                    out.push('(');
                }
                self::items(item, None, out);
                out.push_str(" (");
                self::items(sep, None, out);
                out.push(' ');
                self::items(item, None, out);
                out.push_str(")*");
                if *trailing {
                    out.push_str(" (");
                    self::items(sep, None, out);
                    out.push_str(")?");
                }
                if !*plus {
                    out.push_str(")?");
                }
            }
        }
    }
}

/// The rules of a grammar: a name and its alternatives, each a line's
/// text.
fn rules(grammar: &Grammar, lines: &mut Vec<(String, Vec<String>)>) {
    let rule_lines = |rule: &Rule, lines: &mut Vec<(String, Vec<String>)>| {
        // A tier's name: the rule's for the first, its own or a number after.
        let name = |i: usize| match rule.tiers.get(i).and_then(|tier| tier.name.as_ref()) {
            _ if i == 0 => rule.name.clone(),
            Some(named) => named.name.clone(),
            None => format!("{}_{i}", rule.name),
        };
        for (i, tier) in rule.tiers.iter().enumerate() {
            let (this, next) = (name(i), name(i + 1));
            let (first, last) = match tier.assoc {
                Assoc::Left => (&this, &next),
                Assoc::Right => (&next, &this),
                Assoc::None => (&next, &next),
            };
            let mut alts: Vec<String> = Vec::new();
            for alt in &tier.alts {
                let mut text = String::new();
                items(&alt.items, Some((&rule.name, first, last)), &mut text);
                alts.push(text);
            }
            alts.push(next.clone());
            lines.push((this, alts));
        }
        let mut alts: Vec<String> = Vec::new();
        for alt in &rule.alts {
            let mut text = String::new();
            items(&alt.items, None, &mut text);
            alts.push(if text.is_empty() { "/* nothing */".to_string() } else { text });
        }
        lines.push((name(rule.tiers.len()), alts));
    };
    // The start's rule first: it is what the whole of an input is.
    let start = grammar.start.as_ref().and_then(|start| grammar.rules.iter().position(|rule| rule.name == start.name));
    for at in start.into_iter().chain((0..grammar.rules.len()).filter(|at| Some(*at) != start)) {
        rule_lines(&grammar.rules[at], lines);
    }
}

fn laid_out(sections: &[(Option<String>, Vec<(String, Vec<String>)>)]) -> String {
    let width = sections.iter().flat_map(|(_, lines)| lines).map(|(name, _)| name.chars().count()).max().unwrap_or(0);
    let mut out = String::new();
    for (i, (title, lines)) in sections.iter().enumerate() {
        if lines.is_empty() {
            continue;
        }
        if let Some(title) = title {
            if i > 0 {
                out.push('\n');
            }
            writeln!(out, "/* {title} */").unwrap();
        }
        for (name, alts) in lines {
            for (i, alt) in alts.iter().enumerate() {
                match i {
                    0 => writeln!(out, "{name:width$} ::= {alt}").unwrap(),
                    _ => writeln!(out, "{:width$}   | {alt}", "").unwrap(),
                }
            }
        }
    }
    out
}

/// A grammar's rules as EBNF: a token by its name, a character a
/// `terminal` declares as the character.
pub fn grammar(grammar: &Grammar) -> String {
    let mut lines = Vec::new();
    rules(grammar, &mut lines);
    laid_out(&[(None, lines)])
}

/// A parser as EBNF: its rules, then its tokens, each mode's under its
/// name; a byte lexer's tokens as they are written.
pub fn parser(parser: &Parser) -> String {
    let mut sections = Vec::new();
    let mut lines = Vec::new();
    rules(&parser.grammar, &mut lines);
    sections.push((None, lines));
    let line = |name: &str, of: &Expr| {
        let mut text = String::new();
        expr(of, 5, &mut text);
        (name.to_string(), vec![text])
    };
    match &parser.tokens {
        Tokens::Text(lexer) => {
            let mut tokens: Vec<(String, Vec<String>)> = lexer.tokens.iter().map(|t| line(&t.name, &t.expr)).collect();
            tokens.extend(lexer.lets.iter().map(|named| line(&named.name, &named.expr)));
            tokens.push(line("ws", &lexer.ws));
            sections.push((Some("tokens; `ws` is passed over between them".to_string()), tokens));
            for mode in &lexer.modes {
                let mut tokens: Vec<(String, Vec<String>)> = mode.tokens.iter().map(|t| line(&t.name, &t.expr)).collect();
                tokens.extend(mode.ws.iter().map(|ws| line("ws", ws)));
                sections.push((Some(format!("tokens in mode `{}`", mode.name)), tokens));
            }
        }
        Tokens::Bytes(lexer) => {
            let tokens = crate::print::bytes_lines(lexer);
            sections.push((Some("tokens, as bytes".to_string()), tokens));
        }
    }
    laid_out(&sections)
}
