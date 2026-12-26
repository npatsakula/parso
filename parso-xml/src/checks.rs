//! What a CFG cannot say, in one place for the three paths that hold a
//! document to it: the two event walks as they go, and
//! [`Xml::validate`](crate::Xml::validate) over the parsed AST. End-tag name equality and attribute uniqueness
//! are context-sensitive; character references in range, a processing
//! instruction's target and the nesting limit are about values and
//! resources. Each is the walk's own rule, so the two paths accept one
//! language.

use parso_core::cfg::Ast;

use crate::grammar::xml_grammar::{Node, Prod};
use crate::events::{attr_value, expand_entity};
use crate::error::{ErrorKind, Expected, Found};
use crate::grammar::XmlTok;
use crate::Error;

/// A processing instruction's target and data, from what stands between
/// `<?` and `?>`: `None` where there is no target.
pub(crate) fn pi_parts(body: &str) -> Option<(&str, &str)> {
    let (target, data) = match body.find(char::is_whitespace) {
        Some(i) => (&body[..i], body[i..].trim()),
        None => (body, ""),
    };
    (!target.is_empty()).then_some((target, data))
}

/// A processing instruction of no target.
pub(crate) fn no_pi_target() -> ErrorKind {
    ErrorKind::Syntax { expected: "a processing instruction's target".into(), found: "none".into(), contexts: Vec::new() }
}

/// Elements nested past `limit`.
pub(crate) fn too_deep(limit: u32) -> ErrorKind {
    ErrorKind::Limit { what: "nesting", limit: limit as usize }
}

/// An end tag that closes another element than the open one.
pub(crate) fn mismatched(open: &str, found: &str) -> ErrorKind {
    ErrorKind::Syntax {
        expected: Expected::Names(vec![format!("`</{open}>`").into()]),
        found: Found::Text(format!("</{found}>")),
        contexts: Vec::new(),
    }
}

/// An attribute named twice in one tag.
pub(crate) fn duplicate(name: &str) -> ErrorKind {
    ErrorKind::Duplicate { what: "attribute", name: name.to_string(), first: None }
}

/// The walk's finding without its offset, which the AST can't give.
fn contract(e: Error) -> Error {
    Error::new(e.kind().clone())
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
            pi_parts(&t[2..t.len() - 2]).map(drop).ok_or_else(|| Error::new(no_pi_target()))
        }
        Ast::Terminal(_) => Ok(()),
        Ast::NonTerminal { node, prod, children } => {
            let inner = depth + matches!((node, prod), (Node::close, Prod::pair)) as u32;
            if inner > max_depth {
                return Err(Error::new(too_deep(max_depth)));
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
        // A tag is its name, its attributes and how it closes; a pair closes
        // with content and the end tag's name.
        Ast::NonTerminal { node: Node::tag, children, .. } => {
            let [Ast::Terminal(XmlTok::Name(a)), attrs, close] = &children[..] else {
                return Err(Error::custom("malformed element"));
            };
            check_names(attrs)?;
            if let Ast::NonTerminal { prod: Prod::pair, children, .. } = close {
                let [content, Ast::Terminal(XmlTok::EndName(b))] = &children[..] else {
                    return Err(Error::custom("malformed element"));
                };
                if a != b {
                    return Err(Error::new(mismatched(a, b)));
                }
                check_names(content)?;
            }
        }
        Ast::NonTerminal { node: Node::attrs, prod: Prod::cons, children } => {
            let mut names = Vec::new();
            collect_attr_names(ast, &mut names);
            // The walk's own finding: the first name that was seen before.
            if let Some(i) = (1..names.len()).find(|&i| names[..i].contains(&names[i])) {
                return Err(Error::new(duplicate(names[i])));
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
