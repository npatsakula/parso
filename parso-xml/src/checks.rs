//! The AST-side checks, walked over the parsed AST by
//! [`Xml::validate`](crate::Xml::validate): what the event walk refuses
//! and a CFG cannot say. End-tag name equality and attribute uniqueness
//! are context-sensitive; character references in range, a processing
//! instruction's target and the nesting limit are about values and
//! resources. Each is the walk's own rule, so the two paths accept one
//! language.

use parso_core::cfg::Ast;

use crate::xml_grammar::{Node, Prod};
use crate::events::{attr_value, expand_entity};
use crate::{Error, ErrorKind, XmlTok};

/// The walk's finding without its offset, which the AST can't give.
fn contract(e: Error) -> Error {
    match e.kind {
        ErrorKind::Syntax { what, .. } => Error::custom(what),
        ErrorKind::Message(_) => e,
    }
}

/// Every check, at `depth` open elements against the handle's limit.
pub(crate) fn check(
    ast: &Ast<XmlTok<'_>, Node, Prod>,
    depth: u32,
    max_depth: u32,
) -> Result<(), Error> {
    check_names(ast)?;
    check_values(ast, depth, max_depth)
}

/// Values and resources: references that name no character, a
/// processing instruction with no target, nesting past the limit.
fn check_values(
    ast: &Ast<XmlTok<'_>, Node, Prod>,
    depth: u32,
    max_depth: u32,
) -> Result<(), Error> {
    match ast {
        Ast::Terminal(XmlTok::Entity(t)) => expand_entity(t, 0).map(drop).map_err(contract),
        Ast::Terminal(XmlTok::AttrDq(q) | XmlTok::AttrSq(q)) => {
            attr_value(q, 0).map(drop).map_err(contract)
        }
        Ast::Terminal(XmlTok::PI(t) | XmlTok::TopPI(t)) => {
            let body = &t[2..t.len() - 2];
            if body.is_empty() || body.starts_with(char::is_whitespace) {
                return Err(Error::custom("expected a processing instruction target"));
            }
            Ok(())
        }
        Ast::Terminal(_) => Ok(()),
        Ast::NonTerminal { node, prod, children } => {
            let inner = depth + matches!((node, prod), (Node::tag, Prod::pair)) as u32;
            if inner > max_depth {
                return Err(Error::custom("nesting limit exceeded"));
            }
            for child in children {
                check_values(child, inner, max_depth)?;
            }
            Ok(())
        }
    }
}

/// Checks the two rules a CFG cannot express, over the parsed AST:
/// end-tag name equality and attribute uniqueness. The AST carries no
/// byte offsets, so these render as contract texts; the walk reports
/// the same findings with offsets.
pub(crate) fn check_names(
    ast: &Ast<XmlTok<'_>, Node, Prod>,
) -> Result<(), Error> {
    match ast {
        Ast::NonTerminal { node: Node::tag, prod: Prod::pair, children } => {
            let name = children.first();
            let end = children.last();
            match (name, end) {
                (
                    Some(Ast::Terminal(XmlTok::Name(a))),
                    Some(Ast::Terminal(XmlTok::EndName(b))),
                ) => {
                    if a != b {
                        return Err(Error::custom(format!(
                            "mismatched end tag: expected `</{a}>`, found `</{b}>`"
                        )));
                    }
                }
                _ => return Err(Error::custom("malformed element")),
            }
            for child in &children[1..children.len() - 1] {
                check_names(child)?;
            }
        }
        Ast::NonTerminal { node: Node::attrs, prod: Prod::cons, children } => {
            let mut names = Vec::new();
            collect_attr_names(ast, &mut names);
            let mut sorted = names.clone();
            sorted.sort_unstable();
            sorted.dedup();
            if sorted.len() != names.len() {
                return Err(Error::custom("duplicate attribute"));
            }
            for child in children {
                check_names(child)?;
            }
        }
        Ast::NonTerminal { children, .. } => {
            for child in children {
                check_names(child)?;
            }
        }
        Ast::Terminal(_) => {}
    }
    Ok(())
}

/// Walks an `attrs` nil/cons chain collecting attribute-name texts.
fn collect_attr_names<'x, 'i>(
    ast: &'x Ast<XmlTok<'i>, Node, Prod>,
    out: &mut Vec<&'x str>,
) {
    let Ast::NonTerminal { node: Node::attrs, prod: Prod::cons, children } = ast else {
        return;
    };
    if let Some(Ast::NonTerminal { node: Node::attr, children: attr_children, .. }) = children.first() {
        if let Some(Ast::Terminal(XmlTok::Name(n))) = attr_children.first() {
            out.push(n);
        }
    }
    if let Some(rest) = children.get(1) {
        collect_attr_names(rest, out);
    }
}
