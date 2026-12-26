//! The reference tier (test-only): serialize into the named AST,
//! print through the reversible grammar, render through the proved
//! bridge — pinned byte-equal to the streaming path.

use crate::grammar::json_grammar;
use crate::string::escape_into;
use crate::Error;
use crate::Result;
use serde::Serialize;
use parso_core::cfg::{Ast, Tok};

fn render(tokens: Vec<Tok<char, JsonTokOwn>>) -> Result<String, Error> {
    // The exact-terminal spellings come from the PROVED bridge —
    // derived from the lexer's own rules at handle construction,
    // never a hand `'t' => "true"` table (the section law's
    // weakest link, closed).
    let json = crate::grammar::JsonGrammar::new()?;
    let mut out = String::new();
    for token in tokens {
        match token {
            Tok::Exact(c) => out.push_str(
                json.bridge()
                    .exact_spelling(c)
                    .expect("the bridge proved print spellings"),
            ),
            Tok::Payload(JsonTokOwn::Str(s)) => {
                out.push('"');
                escape_into(&s, &mut out);
                out.push('"');
            }
            Tok::Payload(JsonTokOwn::Num(s)) => out.push_str(&s),
        }
    }
    Ok(out)
}



use crate::grammar::json_grammar::{Node, Prod};

type AstOwn = Ast<JsonTokOwn, Node, Prod>;

#[derive(Debug, Clone, PartialEq)]
enum JsonTokOwn {
    Str(String),
    Num(String),
}

fn convert_own(t: &JsonTokOwn) -> &'static str {
    match t {
        JsonTokOwn::Str(_) => "Str",
        JsonTokOwn::Num(_) => "Num",
    }
}

fn value_ast(prod: Prod, children: Vec<AstOwn>) -> AstOwn {
    Ast::NonTerminal {
        node: Node::value,
        prod,
        children,
    }
}

fn terminal_str(s: String) -> AstOwn {
    value_ast(Prod::string, vec![Ast::Terminal(JsonTokOwn::Str(s))])
}

fn terminal_num(s: String) -> AstOwn {
    value_ast(Prod::number, vec![Ast::Terminal(JsonTokOwn::Num(s))])
}

/// Right-folds items into the nil/cons/more chain the grammar prints.
fn elements_chain(items: Vec<AstOwn>) -> AstOwn {
    // Built right-to-left with pure moves: each cons is referenced
    // exactly once (cloning the accumulated chain would be quadratic).
    let nil_rest = || Ast::NonTerminal {
        node: Node::elements_rest,
        prod: Prod::nil,
        children: vec![],
    };
    let mut rest: Option<AstOwn> = None;
    let mut elements = Ast::NonTerminal {
        node: Node::elements,
        prod: Prod::nil,
        children: vec![],
    };
    for (i, item) in items.into_iter().enumerate().rev() {
        // The head cons belongs to `elements`; a cons after a comma
        // belongs to `elements1`.
        let node = if i == 0 { Node::elements } else { Node::elements1 };
        let r = rest.take().unwrap_or_else(nil_rest);
        let cons = Ast::NonTerminal {
            node,
            prod: Prod::cons,
            children: vec![item, r],
        };
        if i == 0 {
            elements = cons;
        } else {
            // more = [E ',', N elements1] → one child.
            rest = Some(Ast::NonTerminal {
                node: Node::elements_rest,
                prod: Prod::more,
                children: vec![cons],
            });
        }
    }
    elements
}

fn members_chain(pairs: Vec<AstOwn>) -> AstOwn {
    // Built right-to-left with pure moves (cloning would be quadratic).
    let nil_rest = || Ast::NonTerminal {
        node: Node::members_rest,
        prod: Prod::nil,
        children: vec![],
    };
    let mut rest: Option<AstOwn> = None;
    let mut members = Ast::NonTerminal {
        node: Node::members,
        prod: Prod::nil,
        children: vec![],
    };
    for (i, pair) in pairs.into_iter().enumerate().rev() {
        // The head cons belongs to `members`; a cons after a comma
        // belongs to `members1`.
        let node = if i == 0 { Node::members } else { Node::members1 };
        let r = rest.take().unwrap_or_else(nil_rest);
        let cons = Ast::NonTerminal {
            node,
            prod: Prod::cons,
            children: vec![pair, r],
        };
        if i == 0 {
            members = cons;
        } else {
            rest = Some(Ast::NonTerminal {
                node: Node::members_rest,
                prod: Prod::more,
                children: vec![cons],
            });
        }
    }
    members
}

fn pair_ast(key: String, value: AstOwn) -> AstOwn {
    // pair = [P str, E ':', N value] → children = [key, value].
    Ast::NonTerminal {
        node: Node::pair,
        prod: Prod::pair,
        children: vec![Ast::Terminal(JsonTokOwn::Str(key)), value],
    }
}

struct RefSer;

impl serde::Serializer for RefSer {
    type Ok = AstOwn;
    type Error = Error;
    type SerializeSeq = SeqSer;
    type SerializeTuple = SeqSer;
    type SerializeTupleStruct = SeqSer;
    type SerializeTupleVariant = TupleVariantSer;
    type SerializeMap = MapSer;
    type SerializeStruct = MapSer;
    type SerializeStructVariant = StructVariantSer;

    fn serialize_bool(self, v: bool) -> Result<AstOwn> {
        Ok(value_ast(if v { Prod::r#true } else { Prod::r#false }, vec![]))
    }

    fn serialize_i8(self, v: i8) -> Result<AstOwn> {
        self.serialize_i64(v as i64)
    }
    fn serialize_i16(self, v: i16) -> Result<AstOwn> {
        self.serialize_i64(v as i64)
    }
    fn serialize_i32(self, v: i32) -> Result<AstOwn> {
        self.serialize_i64(v as i64)
    }
    fn serialize_i64(self, v: i64) -> Result<AstOwn> {
        Ok(terminal_num(v.to_string()))
    }
    fn serialize_u8(self, v: u8) -> Result<AstOwn> {
        self.serialize_u64(v as u64)
    }
    fn serialize_u16(self, v: u16) -> Result<AstOwn> {
        self.serialize_u64(v as u64)
    }
    fn serialize_u32(self, v: u32) -> Result<AstOwn> {
        self.serialize_u64(v as u64)
    }
    fn serialize_u64(self, v: u64) -> Result<AstOwn> {
        Ok(terminal_num(v.to_string()))
    }
    fn serialize_f32(self, v: f32) -> Result<AstOwn> {
        self.serialize_f64(v as f64)
    }
    fn serialize_f64(self, v: f64) -> Result<AstOwn> {
        if !v.is_finite() {
            return Err(Error::custom("floats must be finite"));
        }
        let mut text = v.to_string();
        if !text.contains('.') && !text.contains('e') && !text.contains('E') {
            text.push_str(".0");
        }
        Ok(terminal_num(text))
    }

    fn serialize_char(self, v: char) -> Result<AstOwn> {
        self.serialize_str(&v.to_string())
    }

    fn serialize_str(self, v: &str) -> Result<AstOwn> {
        Ok(terminal_str(v.to_string()))
    }

    fn serialize_bytes(self, _v: &[u8]) -> Result<AstOwn> {
        Err(Error::custom("bytes are not JSON"))
    }

    fn serialize_none(self) -> Result<AstOwn> {
        Ok(value_ast(Prod::null, vec![]))
    }

    fn serialize_some<T: ?Sized + Serialize>(self, value: &T) -> Result<AstOwn> {
        value.serialize(self)
    }

    fn serialize_unit(self) -> Result<AstOwn> {
        Ok(value_ast(Prod::null, vec![]))
    }

    fn serialize_unit_struct(self, _name: &'static str) -> Result<AstOwn> {
        Ok(value_ast(Prod::null, vec![]))
    }

    fn serialize_unit_variant(
        self,
        _name: &'static str,
        _index: u32,
        variant: &'static str,
    ) -> Result<AstOwn> {
        Ok(terminal_str(variant.to_string()))
    }

    fn serialize_newtype_struct<T: ?Sized + Serialize>(
        self,
        _name: &'static str,
        value: &T,
    ) -> Result<AstOwn> {
        value.serialize(self)
    }

    fn serialize_newtype_variant<T: ?Sized + Serialize>(
        self,
        _name: &'static str,
        _index: u32,
        variant: &'static str,
        value: &T,
    ) -> Result<AstOwn> {
        let inner = value.serialize(RefSer)?;
        let members = members_chain(vec![pair_ast(variant.to_string(), inner)]);
        Ok(value_ast(Prod::object, vec![members]))
    }

    fn serialize_seq(self, _len: Option<usize>) -> Result<SeqSer> {
        Ok(SeqSer { items: Vec::new() })
    }

    fn serialize_tuple(self, len: usize) -> Result<SeqSer> {
        self.serialize_seq(Some(len))
    }

    fn serialize_tuple_struct(self, _name: &'static str, len: usize) -> Result<SeqSer> {
        self.serialize_seq(Some(len))
    }

    fn serialize_tuple_variant(
        self,
        _name: &'static str,
        _index: u32,
        variant: &'static str,
        len: usize,
    ) -> Result<TupleVariantSer> {
        Ok(TupleVariantSer {
            variant: variant.to_string(),
            items: Vec::with_capacity(len),
        })
    }

    fn serialize_map(self, _len: Option<usize>) -> Result<MapSer> {
        Ok(MapSer {
            pairs: Vec::new(),
            key: None,
        })
    }

    fn serialize_struct(self, _name: &'static str, _len: usize) -> Result<MapSer> {
        self.serialize_map(None)
    }

    fn serialize_struct_variant(
        self,
        _name: &'static str,
        _index: u32,
        variant: &'static str,
        _len: usize,
    ) -> Result<StructVariantSer> {
        Ok(StructVariantSer {
            variant: variant.to_string(),
            pairs: Vec::new(),
        })
    }
}

struct SeqSer {
    items: Vec<AstOwn>,
}

impl SeqSer {
    fn finish(self) -> AstOwn {
        value_ast(Prod::array, vec![elements_chain(self.items)])
    }
}

impl serde::ser::SerializeSeq for SeqSer {
    type Ok = AstOwn;
    type Error = Error;

    fn serialize_element<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<()> {
        self.items.push(value.serialize(RefSer)?);
        Ok(())
    }

    fn end(self) -> Result<AstOwn> {
        Ok(self.finish())
    }
}

impl serde::ser::SerializeTuple for SeqSer {
    type Ok = AstOwn;
    type Error = Error;

    fn serialize_element<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<()> {
        serde::ser::SerializeSeq::serialize_element(self, value)
    }

    fn end(self) -> Result<AstOwn> {
        serde::ser::SerializeSeq::end(self)
    }
}

impl serde::ser::SerializeTupleStruct for SeqSer {
    type Ok = AstOwn;
    type Error = Error;

    fn serialize_field<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<()> {
        serde::ser::SerializeSeq::serialize_element(self, value)
    }

    fn end(self) -> Result<AstOwn> {
        serde::ser::SerializeSeq::end(self)
    }
}

struct TupleVariantSer {
    variant: String,
    items: Vec<AstOwn>,
}

impl serde::ser::SerializeTupleVariant for TupleVariantSer {
    type Ok = AstOwn;
    type Error = Error;

    fn serialize_field<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<()> {
        self.items.push(value.serialize(RefSer)?);
        Ok(())
    }

    fn end(self) -> Result<AstOwn> {
        let array = value_ast(Prod::array, vec![elements_chain(self.items)]);
        let members = members_chain(vec![pair_ast(self.variant, array)]);
        Ok(value_ast(Prod::object, vec![members]))
    }
}

struct MapSer {
    pairs: Vec<(AstOwn, AstOwn)>,
    key: Option<AstOwn>,
}

impl MapSer {
    fn finish(self) -> AstOwn {
        let pairs: Vec<AstOwn> = self
            .pairs
            .into_iter()
            .map(|(k, v)| match k {
                Ast::Terminal(JsonTokOwn::Str(key)) => pair_ast(key, v),
                _ => unreachable!("keys are validated strings"),
            })
            .collect();
        value_ast(Prod::object, vec![members_chain(pairs)])
    }
}

impl serde::ser::SerializeMap for MapSer {
    type Ok = AstOwn;
    type Error = Error;

    fn serialize_key<T: ?Sized + Serialize>(&mut self, key: &T) -> Result<()> {
        let ast = key.serialize(RefSer)?;
        match ast {
            // Keys serialize as value/string nodes; store the bare
            // terminal the pair node carries.
            Ast::NonTerminal { prod: Prod::string, children, .. } if matches!(
                children.first(),
                Some(Ast::Terminal(JsonTokOwn::Str(_)))
            ) =>
            {
                self.key = Some(children[0].clone());
                Ok(())
            }
            _ => Err(Error::custom("object keys must be strings")),
        }
    }

    fn serialize_value<T: ?Sized + Serialize>(&mut self, value: &T) -> Result<()> {
        let key = self.key.take().expect("serialize_key first");
        self.pairs.push((key, value.serialize(RefSer)?));
        Ok(())
    }

    fn end(self) -> Result<AstOwn> {
        Ok(self.finish())
    }
}

impl serde::ser::SerializeStruct for MapSer {
    type Ok = AstOwn;
    type Error = Error;

    fn serialize_field<T: ?Sized + Serialize>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<()> {
        self.pairs
            .push((Ast::Terminal(JsonTokOwn::Str(key.to_string())), value.serialize(RefSer)?));
        Ok(())
    }

    fn end(self) -> Result<AstOwn> {
        Ok(self.finish())
    }
}

struct StructVariantSer {
    variant: String,
    pairs: Vec<(AstOwn, AstOwn)>,
}

impl serde::ser::SerializeStructVariant for StructVariantSer {
    type Ok = AstOwn;
    type Error = Error;

    fn serialize_field<T: ?Sized + Serialize>(
        &mut self,
        key: &'static str,
        value: &T,
    ) -> Result<()> {
        self.pairs
            .push((Ast::Terminal(JsonTokOwn::Str(key.to_string())), value.serialize(RefSer)?));
        Ok(())
    }

    fn end(mut self) -> Result<AstOwn> {
        let inner = MapSer {
            pairs: std::mem::take(&mut self.pairs),
            key: None,
        }
        .finish();
        let members = members_chain(vec![pair_ast(self.variant.clone(), inner)]);
        Ok(value_ast(Prod::object, vec![members]))
    }
}

/// The reference serializer: build the named AST, print through
/// the reversible grammar, render. Pinned byte-equal to the
/// streaming path by test.
pub(super) fn to_string_reference<T: ?Sized + Serialize>(
    value: &T,
) -> Result<String, Error> {
    let ast = value.serialize(RefSer)?;
    let tokens = json_grammar::grammar()
        .print(&crate::grammar::json_grammar::START, convert_own, &ast)
        .map_err(|e| Error::custom(format!("printing failed: {e}")))?;
    render(tokens)
}
