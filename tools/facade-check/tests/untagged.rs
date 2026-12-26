//! Untagged enums in the record formats: the variants that may read the
//! kind of value ahead tried in order, each try a level of nesting and
//! what the tries read again bounded, so a hostile input costs time in
//! proportion to its length; a value cut short is no value yet. The
//! order is held by kind — an inline `const` in the read, `E0080` at
//! the later variant where no leaf of a pair tells it apart, a leaf
//! telling it apart where the kinds of value the later variant writes
//! are none the earlier reads — so a pair the kinds cannot decide says
//! `allow_undecided`, in JSON as here. An integer and a float
//! are told apart so: integers write the integer kind, floats the
//! float kind, and the kinds say of each only what it reads. Where
//! the text kind is all a pair shares, the second stage holds it: the
//! language of text each leaf reads — a `Text<P>` adapter's, its `P`
//! a `TextAdapter` whose `LANG` is `lang;` in a `parser!`, and an enum
//! of unit variants alone its names, the trie of them the derive emits
//! — walked against the other's, two disjoint ones telling the pair
//! apart.

use parso::error::ErrorKind;
use parso::format::Text;
use parso::format::lang::Lang;

macro_rules! records {
    ($($item:item)*) => {$(
        #[derive(Debug, Clone, PartialEq)]
        #[derive(parso::msgpack::ReadMsgpack, parso::msgpack::WriteMsgpack)]
        #[derive(parso::cbor::ReadCbor, parso::cbor::WriteCbor)]
        #[derive(parso::bson::ReadBson, parso::bson::WriteBson)]
        #[derive(parso::toml::ReadToml, parso::toml::WriteToml)]
        $item
    )*};
}

records! {
    /// Two variants of one kind, each holding the enum: a `Plain` is
    /// read as a `Named` first, all of its children, before its missing
    /// `name` sends it to `Plain`.
    #[parso(untagged)]
    enum Node {
        Named { children: Vec<Node>, name: String },
        Plain { children: Vec<Node> },
    }

    struct Doc {
        node: Node,
    }
}

/// The kinds do not tell `A` and `B` apart — an array of `Some`'s is
/// read by both — so the enum says so: what `B` writes may read back
/// as `A`, and the reads below never write a `B`.
#[derive(Debug, PartialEq, parso::msgpack::ReadMsgpack, parso::cbor::ReadCbor)]
#[parso(untagged)]
#[parso(allow_undecided)]
enum Nested {
    A(Vec<Nested>),
    B(Option<Vec<Nested>>),
    C(u8),
}

/// A variant that holds the enum where no container opens. `Box`'s
/// `KINDS` is `ANY`, so the kinds cannot tell `Byte`'s number from
/// what `Again` reads: the opt-in takes the pair at the enum's word
/// (the tries below end at the nesting limit, as the test says).
#[derive(Debug, PartialEq, parso::msgpack::ReadMsgpack, parso::cbor::ReadCbor, parso::toml::ReadToml)]
#[parso(untagged)]
#[parso(allow_undecided)]
enum Loop {
    Again(Box<Loop>),
    Byte(u8),
}

records! {
    struct P {
        x: u32,
        y: u32,
    }

    #[parso(untagged)]
    enum Cut {
        Point(P),
        Number(u32),
    }
}

records! {
    /// An integer and a float, the later writing a kind of value the
    /// earlier does not read: `F` writes only the float kind and `I`
    /// reads only the integer kind, so what `F` writes never reads
    /// back as `I` — told apart without `allow_undecided`, which a
    /// check that held the pair by what each reads alone (one NUMBER)
    /// needed.
    #[parso(untagged)]
    enum IF {
        I(u64),
        F(f64),
    }

    /// A generic enum: the kinds of its pair's leaves are `T`'s, so
    /// the `const` that holds its order is evaluated where `T` is
    /// known — under `cargo build` alone, `cargo check` never
    /// monomorphizing — and here `T` is `String`, whose kinds an
    /// array's never meet.
    #[parso(untagged)]
    enum G<T> {
        One(T),
        Many(Vec<T>),
    }

    /// Three payloads of kinds that meet none of them: an array, a
    /// text and an integer.
    #[parso(untagged)]
    enum BSN {
        B(Vec<u8>),
        S(String),
        N(u32),
    }

    /// Two struct variants the structure itself tells apart: `A`
    /// requires `x`, which `B` does not write.
    #[parso(untagged)]
    enum Two {
        A { x: u8 },
        B { y: String },
    }

    /// A pair no leaf tells apart — both write a map of optional keys
    /// — so the enum says so, and the reads below never write a `B`.
    #[parso(untagged)]
    #[parso(allow_undecided)]
    enum Und {
        A { a: Option<u8> },
        B { b: Option<u8> },
    }

    /// A struct that holds itself through an `Option` and a `Box`:
    /// the consts of the struct are its own shape's — a map — and
    /// nothing of the fields' is asked of it.
    struct N {
        next: Option<Box<N>>,
        v: u8,
    }

    /// A document of the formats whose root is one: the values under
    /// one key.
    struct Wrap<T> {
        vs: Vec<T>,
    }

    /// Two text adapters of disjoint languages — a stamp and an IPv4
    /// address, each parsed from its text by a `Text<P>` whose `P`
    /// names the language `lang;` says of its parser — in an untagged
    /// enum with no `allow_undecided`: the text kind is all the pair
    /// shares, so the first stage of the order check alone would
    /// refuse it, and the second tells it apart by what they read.
    /// Round trips below: each variant's text written and read back by
    /// its parse, the earlier variant's parse refusing the later's
    /// text and the read moving on to it.
    #[parso(untagged)]
    enum When {
        At(#[parso(as = Text<StampP>)] Stamp),
        Addr(#[parso(as = Text<V4P>)] V4),
    }

    /// A keyword, read as its name: a unit-variant enum's text is its
    /// names, its `Read::TEXT` the trie of `auto` and `break`, exact.
    #[parso(rename_all = "lowercase")]
    enum Keyword {
        Auto,
        Break,
    }

    /// A keyword beside a length read through its text adapter: the text
    /// kind is all the pair shares, and the names' trie and `Px`'s
    /// language share no text, so the second stage tells the pair apart
    /// by name — where the keyword's text being every text's, the
    /// trait's default, refused the pair.
    #[parso(untagged)]
    enum Value {
        Auto(Keyword),
        Size(#[parso(as = Text<Px>)] u32),
    }
}

// The languages the adapters name, as `lang;` says of each parser: a
// stamp, `0000-00-00T00:00:00Z`-shaped, and an IPv4 address, disjoint
// of it — no text is both.
parso::parser! {
    stamp {
        ws    = [' '];
        Num   = ['0'..='9'];
        Minus = "-";
        T     = "T";
        Colon = ":";
        Z     = "Z";
        lang;
        start stamp;
        rule stamp {
            Num Num Num Num Minus Num Num Minus Num Num
            T Num Num Colon Num Num Colon Num Num Z = "stamp",
        }
    }
}

parso::parser! {
    v4 {
        ws  = [' '];
        Num = ['0'..='9']+;
        Dot = ".";
        lang;
        start v4;
        rule v4 {
            a: Num Dot b: Num Dot c: Num Dot d: Num = "v4",
        }
    }
}

/// A stamp: its text, kept as it is read.
#[derive(Clone, Debug, PartialEq)]
struct Stamp(String);

/// An IPv4 address: its text, kept as it is read.
#[derive(Clone, Debug, PartialEq)]
struct V4(String);

/// The adapter a stamp's field is read through: the parser's language,
/// its parse of the text, the text itself shown back.
struct StampP;

impl parso::format::TextAdapter<Stamp> for StampP {
    const LANG: Lang = stamp::LANG;
    fn parse(text: &str) -> Result<Stamp, parso::error::Error> {
        stamp::parse(text)?;
        Ok(Stamp(text.to_owned()))
    }
    fn show(v: &Stamp) -> impl std::fmt::Display {
        v.0.as_str()
    }
}

/// An IPv4 address's, likewise.
struct V4P;

impl parso::format::TextAdapter<V4> for V4P {
    const LANG: Lang = v4::LANG;
    fn parse(text: &str) -> Result<V4, parso::error::Error> {
        v4::parse(text)?;
        Ok(V4(text.to_owned()))
    }
    fn show(v: &V4) -> impl std::fmt::Display {
        v.0.as_str()
    }
}

/// A number and `px`, and no more — a length's text — as the tables a
/// `Lang` holds, built by hand: five states (one dead), four byte
/// classes, the digit, `p` and `x`.
const PX: Lang = {
    const fn px() -> ([u8; 256], [u16; 20], [bool; 5]) {
        let mut classes = [0u8; 256];
        let mut d = b'0';
        while d <= b'9' {
            classes[d as usize] = 1;
            d += 1;
        }
        classes[b'p' as usize] = 2;
        classes[b'x' as usize] = 3;
        let mut trans = [0u16; 20];
        trans[4 + 1] = 2;
        trans[8 + 1] = 2;
        trans[8 + 2] = 3;
        trans[12 + 3] = 4;
        let mut accept = [false; 5];
        accept[4] = true;
        (classes, trans, accept)
    }
    const T: ([u8; 256], [u16; 20], [bool; 5]) = px();
    Lang { classes: &T.0, trans: &T.1, width: 4, accept: &T.2, exact: true }
};

/// The adapter `Size`'s field is read through: the language by hand, a
/// number taken of its text before `px`, the text written back.
struct Px;

impl parso::format::TextAdapter<u32> for Px {
    const LANG: Lang = PX;
    fn parse(text: &str) -> Result<u32, parso::error::Error> {
        text.strip_suffix("px").and_then(|n| n.parse().ok()).ok_or_else(|| parso::error::Error::custom("a number and `px`"))
    }
    fn show(v: &u32) -> impl std::fmt::Display {
        format!("{v}px")
    }
}

fn plain(depth: usize) -> Node {
    (0..depth).fold(Node::Plain { children: vec![] }, |inner, _| Node::Plain { children: vec![inner] })
}

fn is_limit(e: &parso::Error) -> bool {
    matches!(e.kind(), ErrorKind::Limit { .. })
}

#[test]
fn variants_that_hold_one_another_are_read_in_time_bounded_by_the_input() {
    let shallow = Doc { node: plain(3) };
    let deep = Doc { node: plain(40) };
    // Each level read twice is 2^40 reads unbounded.
    let bytes = parso::msgpack::write(&deep).unwrap();
    assert_eq!(parso::msgpack::read::<Doc>(&parso::msgpack::write(&shallow).unwrap()).unwrap(), shallow);
    let e = parso::msgpack::read::<Doc>(&bytes).unwrap_err();
    assert!(is_limit(&e), "{e}");
    let bytes = parso::cbor::write(&deep).unwrap();
    assert_eq!(parso::cbor::read::<Doc>(&parso::cbor::write(&shallow).unwrap()).unwrap(), shallow);
    assert!(is_limit(&parso::cbor::read::<Doc>(&bytes).unwrap_err()));
    let bytes = parso::bson::write(&deep).unwrap();
    assert_eq!(parso::bson::read::<Doc>(&parso::bson::write(&shallow).unwrap()).unwrap(), shallow);
    assert!(is_limit(&parso::bson::read::<Doc>(&bytes).unwrap_err()));
    let text = parso::toml::write(&deep).unwrap();
    assert_eq!(parso::toml::read::<Doc>(&parso::toml::write(&shallow).unwrap()).unwrap(), shallow);
    assert!(is_limit(&parso::toml::read::<Doc>(&text).unwrap_err()));
}

#[test]
fn a_hostile_input_of_forty_bytes_is_refused_at_the_budget() {
    // Forty arrays of one, then a string no variant reads: each level
    // tries `A` and then `B` over all that is below it.
    let mut msgpack = vec![0x91; 40];
    msgpack.extend([0xA1, b'x']);
    let e = parso::msgpack::read::<Nested>(&msgpack).unwrap_err();
    assert!(is_limit(&e), "{e}");
    let mut cbor = vec![0x81; 40];
    cbor.extend([0x61, b'x']);
    assert!(is_limit(&parso::cbor::read::<Nested>(&cbor).unwrap_err()));
    // What reads is read.
    assert_eq!(parso::msgpack::read::<Nested>(&[0x91, 0x91, 0x05]).unwrap(), Nested::A(vec![Nested::A(vec![Nested::C(5)])]));
}

#[test]
fn a_variant_that_holds_the_enum_ends_at_the_depth_limit() {
    // One byte, which `Again` reads as `Loop` again, unbounded a stack overflow.
    let e = parso::msgpack::read::<Loop>(&[0x05]).unwrap_err();
    assert!(matches!(e.kind(), ErrorKind::Limit { what: "nesting", .. }), "{e}");
    assert!(is_limit(&parso::cbor::read::<Loop>(&[0x05]).unwrap_err()));
    assert!(is_limit(&parso::toml::read::<std::collections::BTreeMap<String, Loop>>("a = 5").unwrap_err()));
}

#[test]
fn an_untagged_value_cut_short_is_no_value_yet() {
    let v = Cut::Point(P { x: 1, y: 2 });
    let bytes = parso::msgpack::write(&v).unwrap();
    for cut in 0..bytes.len() {
        assert_eq!(parso::msgpack::read_prefix::<Cut>(&bytes[..cut]).unwrap().value(), None, "MessagePack cut at {cut}");
    }
    assert_eq!(parso::msgpack::read_prefix::<Cut>(&bytes).unwrap().value(), Some((v.clone(), bytes.len())));
    let bytes = parso::cbor::write(&v).unwrap();
    for cut in 0..bytes.len() {
        assert_eq!(parso::cbor::read_prefix::<Cut>(&bytes[..cut]).unwrap().value(), None, "CBOR cut at {cut}");
    }
    assert_eq!(parso::cbor::read_prefix::<Cut>(&bytes).unwrap().value(), Some((v.clone(), bytes.len())));
    let n = Cut::Number(7);
    assert_eq!(parso::msgpack::read::<Cut>(&parso::msgpack::write(&n).unwrap()).unwrap(), n);
}

/// Every record format round trips the values the kinds tell apart,
/// and the recursive struct and the generic enum compile with the
/// consts the order check holds.
#[test]
fn pairs_the_written_kinds_tell_apart_round_trip_in_every_record_format() {
    let ifs = vec![IF::I(7), IF::F(2.5)];
    let gs = vec![G::One("x".to_owned()), G::Many(vec!["y".to_owned()])];
    let bsns = vec![BSN::B(vec![1, 2]), BSN::S("s".to_owned()), BSN::N(3)];
    let twos = vec![Two::A { x: 4 }, Two::B { y: "t".to_owned() }];
    let unds = vec![Und::A { a: Some(5) }, Und::A { a: None }];
    let ns = vec![
        N { next: None, v: 1 },
        N { next: Some(Box::new(N { next: None, v: 2 })), v: 3 },
    ];
    macro_rules! all {
        ($ty:ty, $values:expr) => {
            let made = parso::msgpack::write(&$values).unwrap();
            assert_eq!(parso::msgpack::read::<Vec<$ty>>(&made).unwrap(), $values, "msgpack");
            let made = parso::cbor::write(&$values).unwrap();
            assert_eq!(parso::cbor::read::<Vec<$ty>>(&made).unwrap(), $values, "cbor");
            let made = parso::bson::write(&Wrap { vs: $values.clone() }).unwrap();
            assert_eq!(parso::bson::read::<Wrap<$ty>>(&made).unwrap().vs, $values, "bson");
            let made = parso::toml::write(&Wrap { vs: $values.clone() }).unwrap();
            assert_eq!(parso::toml::read::<Wrap<$ty>>(&made).unwrap().vs, $values, "toml");
        };
    }
    all!(IF, ifs);
    all!(G<String>, gs);
    all!(BSN, bsns);
    all!(Two, twos);
    all!(Und, unds);
    all!(N, ns);
}

/// The two disjoint text adapters are accepted — the second stage of
/// the order check telling the pair apart by the languages of what
/// they read, where the first stage alone would refuse it — and every
/// record format round trips them: a value of either variant written
/// as its text and read back, the earlier variant's parse refusing the
/// later variant's text and the read moving on to it.
#[test]
fn two_disjoint_text_adapters_round_trip_in_every_record_format() {
    let whens = vec![When::At(Stamp("2026-11-22T10:00:00Z".to_owned())), When::Addr(V4("127.0.0.1".to_owned()))];
    let made = parso::msgpack::write(&whens).unwrap();
    assert_eq!(parso::msgpack::read::<Vec<When>>(&made).unwrap(), whens, "msgpack");
    let made = parso::cbor::write(&whens).unwrap();
    assert_eq!(parso::cbor::read::<Vec<When>>(&made).unwrap(), whens, "cbor");
    let made = parso::bson::write(&Wrap { vs: whens.clone() }).unwrap();
    assert_eq!(parso::bson::read::<Wrap<When>>(&made).unwrap().vs, whens, "bson");
    let made = parso::toml::write(&Wrap { vs: whens.clone() }).unwrap();
    assert_eq!(parso::toml::read::<Wrap<When>>(&made).unwrap().vs, whens, "toml");
}

/// A unit-variant enum's text is its names: `Keyword`'s `Read::TEXT`
/// is the trie of `auto` and `break`, exact — none of `12px` in it — so
/// beside a text adapter's language, `Px`'s, the pair is told apart by
/// name with no `allow_undecided`. The parent refused it, `Auto` and
/// `Size` may both read "0px" (the keyword's text being every text's,
/// the trait's default). Every record format round trips both, the earlier
/// variant's read refusing `12px` and the read moving on to `Size`.
#[test]
fn a_unit_variant_enum_s_names_tell_it_apart_from_a_text_adapter() {
    use parso::msgpack::{Msgpack, Read};

    let text = <Keyword as Read<'_, Msgpack>>::TEXT;
    assert!(text.exact && text.has("auto") && text.has("break") && !text.has("12px") && !text.has(""), "the names, and no more: exact {} auto {} break {} 12px {} empty {} states {} width {}", text.exact, text.has("auto"), text.has("break"), text.has("12px"), text.has(""), text.states(), text.width);
    let values = vec![Value::Auto(Keyword::Auto), Value::Size(12)];
    let made = parso::msgpack::write(&values).unwrap();
    assert_eq!(parso::msgpack::read::<Vec<Value>>(&made).unwrap(), values, "msgpack");
    let made = parso::cbor::write(&values).unwrap();
    assert_eq!(parso::cbor::read::<Vec<Value>>(&made).unwrap(), values, "cbor");
    let made = parso::bson::write(&Wrap { vs: values.clone() }).unwrap();
    assert_eq!(parso::bson::read::<Wrap<Value>>(&made).unwrap().vs, values, "bson");
    let made = parso::toml::write(&Wrap { vs: values.clone() }).unwrap();
    assert_eq!(parso::toml::read::<Wrap<Value>>(&made).unwrap().vs, values, "toml");
    // A text neither reads: no name, and no length in pixels.
    let e = parso::msgpack::read::<Value>(b"12em").unwrap_err();
    assert_eq!(e.to_string(), "expected a value of one of `Value`'s variants, found one that none of them reads at byte 0");
}

#[derive(Debug, PartialEq, parso::json::ReadJson, parso::json::WriteJson)]
struct Named {
    children: Vec<JsonNode>,
    name: String,
}

#[derive(Debug, PartialEq, parso::json::ReadJson, parso::json::WriteJson)]
struct Plain {
    children: Vec<JsonNode>,
}

/// Both structs read a map, and `Plain` reads every key `Named`
/// writes: `Named` after `Plain` is shadowed, as the kinds say, and
/// `allow_undecided` lets it through.
#[derive(Debug, PartialEq, parso::json::ReadJson, parso::json::WriteJson)]
#[parso(untagged)]
#[parso(allow_undecided)]
enum JsonNode {
    Named(Named),
    Plain(Plain),
}

#[derive(Debug, PartialEq, parso::json::ReadJson)]
#[parso(untagged)]
#[parso(allow_undecided)]
enum JsonLoop {
    Again(Box<JsonLoop>),
    Byte(u8),
}

#[test]
fn json_untagged_variants_are_bounded_alike() {
    let deep = (0..40).fold(JsonNode::Plain(Plain { children: vec![] }), |inner, _| JsonNode::Plain(Plain { children: vec![inner] }));
    let text = parso::json::write(&deep).unwrap();
    assert!(is_limit(&parso::json::read::<JsonNode>(&text).unwrap_err()));
    let shallow = JsonNode::Plain(Plain { children: vec![JsonNode::Named(Named { children: vec![], name: "n".into() })] });
    assert_eq!(parso::json::read::<JsonNode>(&parso::json::write(&shallow).unwrap()).unwrap(), shallow);
    let e = parso::json::read::<JsonLoop>("5").unwrap_err();
    assert!(matches!(e.kind(), ErrorKind::Limit { what: "nesting", .. }), "{e}");
}
