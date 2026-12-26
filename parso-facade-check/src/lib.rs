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
    assert!(sum::grammar().compile(&sum::START).unwrap().uses_lr());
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

/// What the derives refuse, each a compile error at the attribute that
/// says it (`tests/matrix.rs` holds what they take).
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
/// In another format's own namespace it is refused, nothing there
/// reading it:
///
/// ```compile_fail
/// #[derive(parso::json::ReadJson)]
/// #[json(ext = 7)]
/// struct Point(Vec<u8>);
/// ```
///
/// TOML has no null, so a `None` cannot be kept:
///
/// ```compile_fail
/// #[derive(parso::toml::WriteToml)]
/// struct A { #[parso(keep_none)] a: Option<i64> }
/// ```
///
/// A key no derive reads, with the one meant offered:
///
/// ```compile_fail
/// #[derive(parso::json::ReadJson)]
/// struct A { #[parso(nmae = "x")] a: i64 }
/// ```
///
/// A format's own namespace is held to the same keys:
///
/// ```compile_fail
/// #[derive(parso::json::ReadJson)]
/// struct A { #[json(name = 3)] a: i64 }
/// ```
///
/// `prefix` is of a `flatten`:
///
/// ```compile_fail
/// #[derive(parso::json::ReadJson)]
/// struct A { #[parso(prefix = "x_")] a: i64 }
/// ```
///
/// TOML keeps no raw bytes for `rest`:
///
/// ```compile_fail
/// #[derive(parso::toml::ReadToml)]
/// struct A<'i> { #[parso(rest)] a: parso::format::Rest<'i> }
/// ```
///
/// Two fields of one name:
///
/// ```compile_fail
/// #[derive(parso::cbor::ReadCbor)]
/// struct A { #[parso(name = "x")] a: i64, x: i64 }
/// ```
///
/// An enum both untagged and tagged:
///
/// ```compile_fail
/// #[derive(parso::msgpack::ReadMsgpack)]
/// #[parso(untagged, tag = "t")]
/// enum A { B(i64) }
/// ```
///
/// A tagged enum's variant with no fields to write beside the tag:
///
/// ```compile_fail
/// #[derive(parso::json::WriteJson)]
/// #[parso(tag = "t")]
/// enum A { B(i64) }
/// ```
///
/// The bare attributes of before are gone:
///
/// ```compile_fail
/// #[derive(parso::json::ReadJson)]
/// struct A { #[field = "x"] a: i64 }
/// ```
///
/// A key in the wrong place, said where it goes (`ext` is a newtype's):
///
/// ```compile_fail
/// #[derive(parso::json::ReadJson)]
/// struct A { #[parso(ext = 7)] a: Vec<u8> }
/// ```
///
/// `transparent` is of a struct of one field:
///
/// ```compile_fail
/// #[derive(parso::msgpack::ReadMsgpack)]
/// #[parso(transparent)]
/// struct A { a: i64, b: i64 }
/// ```
///
/// Read `from` one type or `try_from` one:
///
/// ```compile_fail
/// #[derive(parso::json::ReadJson)]
/// #[parso(from = i64, try_from = u64)]
/// struct A(i64);
/// ```
///
/// Two variants read for an unknown name:
///
/// ```compile_fail
/// #[derive(parso::cbor::ReadCbor)]
/// enum A { #[parso(other)] B, #[parso(other)] C }
/// ```
///
/// A struct written as an array has no keys to flatten:
///
/// ```compile_fail
/// #[derive(parso::msgpack::ReadMsgpack)]
/// #[parso(array)]
/// struct A { #[parso(flatten)] b: B }
/// #[derive(parso::msgpack::ReadMsgpack)]
/// struct B { c: i64 }
/// ```
///
/// MessagePack's extension type is a number of one byte, -128 to 127:
///
/// ```compile_fail
/// #[derive(parso::msgpack::ReadMsgpack)]
/// #[msgpack(ext = 200)]
/// struct A(Vec<u8>);
/// ```
///
/// An extension's newtype is its data and nothing else, so `ext` is
/// said alone:
///
/// ```compile_fail
/// #[derive(parso::msgpack::ReadMsgpack)]
/// #[parso(ext = 7, deny_unknown)]
/// struct A(Vec<u8>);
/// ```
///
/// And it is said of a struct of one unnamed field:
///
/// ```compile_fail
/// #[derive(parso::msgpack::ReadMsgpack)]
/// #[msgpack(ext = 7)]
/// struct A { data: Vec<u8> }
/// ```
///
/// DER: an `Option` is OPTIONAL, which a DEFAULT is not:
///
/// ```compile_fail
/// #[derive(parso::der::ReadDer)]
/// struct A { #[der(default)] a: Option<u32> }
/// ```
///
/// One identifier chooses one variant:
///
/// ```compile_fail
/// #[derive(parso::der::ReadDer)]
/// enum A {
///     #[der(oid = "1.2.3")]
///     B,
///     #[der(oid = "1.2.3")]
///     C,
/// }
/// ```
///
/// A variant chosen by its identifier takes no tag:
///
/// ```compile_fail
/// #[derive(parso::der::ReadDer)]
/// enum A {
///     #[der(oid = "1.2.3", explicit = 0)]
///     B,
/// }
/// ```
///
/// An identifier is numbers, the first two in their ranges:
///
/// ```compile_fail
/// #[derive(parso::der::ReadDer)]
/// enum A {
///     #[der(oid = "1.x.3")]
///     B,
/// }
/// ```
///
/// ```compile_fail
/// const BAD: parso::der::Oid<'static> = parso::der::oid!("3.1");
/// ```
///
/// IMPLICIT replaces a tag a CHOICE does not have:
///
/// ```compile_fail
/// #[derive(parso::der::ReadDer)]
/// enum Name { A(u32), B(bool) }
/// #[derive(parso::der::ReadDer)]
/// struct S { #[der(implicit = 0)] name: Name }
/// ```
///
/// A struct of type parameters is held to its flattened keys where it
/// is built with them said, the checks being of its read, which
/// `cargo check` does not build (the refusal pins hold the others):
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
///
/// Protobuf: numbered all or none:
///
/// ```compile_fail
/// #[derive(parso::protobuf::ReadProto)]
/// struct A { #[proto(key = 1)] a: u32, b: u32 }
/// ```
pub mod refused {}
