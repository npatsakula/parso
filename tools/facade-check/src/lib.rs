//! Builds, or the emission reaches past the facade. See `Cargo.toml`.

parso::lexer! {
    pub Vocab {
        ws = [' '];
        Id = ['a'..='z']+;
        Plus = "+";
    }
}

parso::grammar! {
    sum {
        tokens vocab;
        start total;
        terminal '+' = Plus;

        rule total {
            Id '+' total = "add",
            Id           = "one",
        }
    }
}

// A `skip` rule emits a recognizer over `parso::source::Kinds`, and `steps`
// positions that read through `parso::source::Toks`.
parso::grammar! {
    list {
        tokens vocab;
        start items;
        terminal '+' = Plus;
        skip items;
        choose more;
        steps;
        ast;

        rule items {
            Id more = "first",
        }
        rule more {
            = "end",
            '+' Id more = "next",
        }
    }
}

parso::lexer! {
    pub Nested {
        ws = [' '];
        Word = ['a'..='z']+;
        Open = "(" => push inner;

        mode inner {
            Text = ['a'..='z' ' ']+;
            Close = ")" => pop;
        }
    }
}

#[test]
fn moded_output_resolves_through_the_facade_too() {
    let spans = nested::IR.spans("a (b c) d").expect("lexes");
    assert_eq!(spans.len(), 5);
    assert_eq!(nested::lexer().lex("a (b c) d".chars()).expect("lexes").len(), 5);
}

#[test]
fn the_facade_alone_lexes_and_parses() {
    let tokens = vocab::lexer().lex("a + b".chars()).expect("lexes");
    assert_eq!(tokens.len(), 3);
    assert!(sum::grammar().checked(&sum::START).unwrap().lr().is_some());
}

#[test]
fn serde_is_no_normal_dependency_of_parso_json() {
    // S1: the serde bridge sits behind the `serde` feature, off by
    // default, so a user who never asks for it builds no serde. The
    // tree of normal edges says so; serde appears only under
    // dev-dependencies, which `-e normal` walks none of.
    let cargo = std::env::var("CARGO").unwrap_or_else(|_| "cargo".into());
    let manifest = concat!(env!("CARGO_MANIFEST_DIR"), "/../../Cargo.toml");
    let out = std::process::Command::new(cargo)
        .args(["tree", "--manifest-path", manifest, "-p", "parso-json", "-e", "normal"])
        .output()
        .expect("`cargo tree` runs");
    assert!(
        out.status.success(),
        "`cargo tree` failed: {}",
        String::from_utf8_lossy(&out.stderr)
    );
    let tree = String::from_utf8_lossy(&out.stdout);
    assert!(
        !tree.contains("serde"),
        "serde is a normal dependency of parso-json:\n{tree}"
    );
}

#[test]
fn a_skip_recognizer_resolves_through_the_facade() {
    use parso::source::KindSlice;
    let (good, bad) = ([vocab::K_Id, vocab::K_Plus, vocab::K_Id], [vocab::K_Id, vocab::K_Plus, vocab::K_Plus]);
    let mut s = KindSlice { kinds: &good, at: 0 };
    assert_eq!(list::skip_items(&mut s, &mut Vec::new()), Ok(()));
    assert_eq!(s.at, 3);
    let mut s = KindSlice { kinds: &bad, at: 0 };
    let state = list::skip_items(&mut s, &mut Vec::new()).expect_err("`+ +` is no list");
    assert_eq!((s.at, list::skip_items_expected(state).len()), (2, 1));
    assert_eq!(list::choose_more(vocab::K_Plus), Some(list::Prod::next));
    assert_eq!(list::choose_more(vocab::K_Id), None);
}

#[test]
fn a_typed_tree_resolves_through_the_facade() {
    use list::ast::{Items, More};
    let text = "a + b";
    let scan = vocab::structural(text).expect("lexes");
    let tree = list::ast::parse_tokens(text, &scan.spans, &scan.kinds).expect("parses");
    assert_eq!(tree, Items::First("a", More::Next("b", Box::new(More::End))));
}

#[test]
fn steps_resolve_through_the_facade() {
    use list::steps::{begin, Choice_items, Choice_more, Refused, Root};
    use parso::source::{Kinds, Tok, Toks, TK_END};
    struct Cur<'a>(&'a [u8], usize);
    impl Kinds for Cur<'_> {
        fn peek_kind(&mut self) -> u8 {
            self.0.get(self.1).copied().unwrap_or(TK_END)
        }
        fn advance(&mut self) {
            self.1 += 1;
        }
    }
    impl Toks for Cur<'_> {
        fn take(&mut self) -> Tok {
            self.1 += 1;
            Tok { kind: self.0[self.1 - 1], start: self.1 as u32 - 1, len: 1 }
        }
    }
    fn items(cur: &mut Cur<'_>) -> Result<(Root, usize), &'static Refused> {
        let Choice_items::first(at) = begin().choose(cur.peek_kind())?;
        let (mut more, mut n) = (at.take(cur)?.1.enter(), 1);
        loop {
            match more.choose(cur.peek_kind())? {
                Choice_more::end(done) => return Ok((done, n)),
                Choice_more::next(at) => (more, n) = (at.take(cur)?.take(cur)?.1.enter(), n + 1),
            }
        }
    }
    let mut cur = Cur(&[vocab::K_Id, vocab::K_Plus, vocab::K_Id], 0);
    assert_eq!(items(&mut cur).map(|(_, n)| n).ok(), Some(2));
    let mut cur = Cur(&[vocab::K_Id, vocab::K_Plus, vocab::K_Plus], 0);
    let refused = items(&mut cur).expect_err("`+ +` is no list");
    assert_eq!((cur.1, refused.words), (2, "Id"));
}

// A byte lexer: counted tokens and an end token, scanned by two tables
// that name `parso::counted`.
parso::lexer! {
    pub bytes Frames {
        Nil  = 0xC0;
        Text = 0xD9 bytes(u8);
        List = [0x90..=0x9F] items(tag & 0x0F);
        end End;
    }
}

/// The kinds of `input`, or none if it doesn't lex.
pub fn frames_kinds(input: &[u8]) -> Vec<u8> {
    let _ = (frames::K_Nil, frames::Frames::Text, frames::Frames::End);
    frames::lex(input).map(|s| s.kinds).unwrap_or_default()
}

// A record by its pattern: what the two derives emit names `parso::record`.
#[derive(parso::record::Scan, parso::record::Print, Debug, PartialEq)]
#[scan("{name}={count}")]
pub struct Count<'a> {
    pub name: &'a str,
    pub count: u32,
}

#[test]
fn a_derived_record_reads_and_writes() {
    use parso::record::Print as _;
    let count: Count = parso::record::scan(b"lines=42").unwrap();
    assert_eq!(count, Count { name: "lines", count: 42 });
    let mut out = Vec::new();
    count.print(&mut out);
    assert_eq!(out, b"lines=42");
}

// Each format's derives through the facade alone: what they emit names
// `::parso::bson` and the like, there being no `parso_bson` to name.
#[derive(Debug, PartialEq, parso::json::ReadJson, parso::json::WriteJson)]
pub struct InJson {
    pub name: String,
}

#[derive(Debug, PartialEq, parso::msgpack::ReadMsgpack, parso::msgpack::WriteMsgpack)]
pub struct InMsgpack {
    pub name: String,
}

#[derive(Debug, PartialEq, parso::cbor::ReadCbor, parso::cbor::WriteCbor)]
pub struct InCbor {
    pub name: String,
}

#[derive(Debug, PartialEq, parso::toml::ReadToml, parso::toml::WriteToml)]
pub struct InToml {
    pub name: String,
}

#[derive(Debug, PartialEq, parso::bson::ReadBson, parso::bson::WriteBson)]
pub struct InBson {
    pub name: String,
}

#[derive(Debug, PartialEq, parso::der::ReadDer, parso::der::WriteDer)]
pub struct InDer {
    pub n: i64,
}

#[derive(Debug, PartialEq, parso::protobuf::ReadProto, parso::protobuf::WriteProto)]
pub struct InProto {
    pub n: u32,
}

#[cfg(test)]
mod derive_tests {
    use super::*;

    #[test]
    fn each_format_derive_reads_what_it_wrote_through_the_facade() {
        let json = InJson { name: "a".into() };
        assert_eq!(parso::json::read::<InJson>(&parso::json::write(&json).unwrap()).unwrap(), json);
        let m = InMsgpack { name: "a".into() };
        assert_eq!(parso::msgpack::read::<InMsgpack>(&parso::msgpack::write(&m).unwrap()).unwrap(), m);
        let c = InCbor { name: "a".into() };
        assert_eq!(parso::cbor::read::<InCbor>(&parso::cbor::write(&c).unwrap()).unwrap(), c);
        let t = InToml { name: "a".into() };
        assert_eq!(parso::toml::read::<InToml>(&parso::toml::write(&t).unwrap()).unwrap(), t);
        let b = InBson { name: "a".into() };
        assert_eq!(parso::bson::read::<InBson>(&parso::bson::write(&b).unwrap()).unwrap(), b);
        let d = InDer { n: 7 };
        assert_eq!(parso::der::read::<InDer>(&parso::der::write(&d).unwrap()).unwrap(), d);
        let p = InProto { n: 7 };
        assert_eq!(parso::protobuf::read::<InProto>(&parso::protobuf::write(&p)).unwrap(), p);
    }
}

/// What the derives take through the facade (`tests/matrix.rs` holds the
/// rest); what they refuse is pinned, message and place, by
/// parso-refusals' examples, but for what `cargo check` cannot see.
///
/// What the shared attributes say compiles in every map format:
///
/// ```
/// #[derive(parso::json::ReadJson, parso::toml::ReadToml, parso::msgpack::ReadMsgpack)]
/// #[parso(deny_unknown)]
/// struct Server {
///     #[parso(name = "server-name", alias = "name")]
///     name: String,
///     #[parso(default = 8080)]
///     port: u16,
///     #[parso(flatten, prefix = "db_")]
///     db: Db,
/// }
/// #[derive(parso::json::ReadJson, parso::toml::ReadToml, parso::msgpack::ReadMsgpack)]
/// struct Db {
///     host: String,
/// }
/// let s: Server = parso::json::read(r#"{"name":"a","db_host":"h"}"#).unwrap();
/// assert_eq!((s.port, s.db.host.as_str()), (8080, "h"));
/// ```
///
/// A key of one format's encoding alone, `ext`, said once in the shared
/// namespace: MessagePack's derive reads the newtype as an extension of
/// type 7, and the other formats' pass it over, the newtype being its
/// bytes there:
///
/// ```
/// #[derive(parso::json::ReadJson, parso::json::WriteJson, parso::msgpack::ReadMsgpack, parso::msgpack::WriteMsgpack,
///          parso::cbor::ReadCbor, parso::cbor::WriteCbor, Debug, PartialEq)]
/// #[parso(ext = 7)]
/// struct Point(Vec<u8>);
///
/// let p = Point(vec![1, 2]);
/// assert_eq!(parso::msgpack::write(&p).unwrap(), [0xD5, 7, 1, 2]);
/// assert_eq!(parso::cbor::write(&p).unwrap(), [0x42, 1, 2]);
/// assert_eq!(parso::json::write(&p).unwrap(), "[1,2]");
/// assert_eq!(parso::msgpack::read::<Point>(&[0xD5, 7, 1, 2]).unwrap(), p);
/// ```
///
/// A struct of type parameters is held to its flattened keys where it
/// is built with them said, the checks being of its read, which
/// `cargo check`, and so the refusal pins, does not build:
///
/// ```compile_fail
/// #[derive(parso::json::ReadJson)]
/// struct Inner { x: i64 }
/// #[derive(parso::json::ReadJson)]
/// struct Outer<T> { x: T, #[parso(flatten)] inner: Inner }
/// let _ = parso::json::read::<Outer<i64>>("{}");
/// ```
///
/// And so to the numbers of its `oneof`s:
///
/// ```compile_fail
/// #[derive(parso::protobuf::ReadProto)]
/// enum Pick { #[proto(key = 1)] Text(String) }
/// #[derive(parso::protobuf::ReadProto)]
/// struct M<T> where T: Default + for<'a> parso::protobuf::ReadField<'a> { count: T, #[proto(oneof)] pick: Option<Pick> }
/// let _ = parso::protobuf::read::<M<i32>>(&[]);
/// ```
pub mod refused {}

parso::parser! {
    pub facade_pair {
        ws = [' '];
        Num = ['0'..='9']+;
        no_ast;
        start pair;
        rule pair { Num Num = "pair" }
    }
}

#[test]
fn facade_parser_and_walk_ir_resolve() {
    let _ = core::mem::size_of::<parso::walk_ir::Op>();
    let _ = (
        parso::__private::dsl_docs::rule,
        parso::__private::dsl_docs::ws,
        parso::__private::dsl_docs::left,
        parso::__private::dsl_docs::push,
        parso::__private::dsl_docs::file,
    );
    let tokens = facade_pair::token::structural("1 2").expect("lexes");
    assert_eq!(tokens.kinds.len(), 2);
    let mut tape = Vec::new();
    facade_pair::grammar::parse_kinds(&tokens.kinds, &mut tape).expect("parses");
    assert!(!tape.is_empty());
}
