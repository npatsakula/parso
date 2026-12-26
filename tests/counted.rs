//! MessagePack whole, through the counted lexer and an ordinary
//! grammar: lengths and counts are followed by the lexer, which closes
//! each container with an end token, and the grammar over those kinds
//! is LR(1) and decided by one token. Held to `rmpv` on generated
//! values in every width a count can be written in, and on damage.

use parso_core::cfg::{Ast, Grammar, Sym, Tok};
use parso::counted::{
    Count, CountedCtorError, CountedEngine, CountedError, CountedLexer, Form, Then,
};
use parso::lex::{LexError, Spanned};
use parso_core::nu::Certificate;
use parso_core::re::Re;
use proptest::prelude::*;
use rmpv::Value;
use std::sync::LazyLock;

const NIL: usize = 0;
const BOOL: usize = 1;
const INT: usize = 2;
const FLOAT: usize = 3;
const STR: usize = 4;
const BIN: usize = 5;
const EXT: usize = 6;
const ARRAY: usize = 7;
const MAP: usize = 8;
const KINDS: usize = 9;
const END: usize = KINDS;

/// A tag, then `n` bytes of any value.
fn fixed(tag: u8, n: usize) -> Re<u8> {
    Re::sym(tag).concat(Re::any().repeat(n, n))
}

fn msgpack() -> &'static CountedLexer {
    static LEXER: LazyLock<CountedLexer> = LazyLock::new(|| lexer_of(false));
    &LEXER
}

/// `rmpv` reads the byte the format reserves, `0xc1`, as nil. To hold
/// damage to it the lexer is given the same reading.
fn msgpack_as_rmpv_reads() -> &'static CountedLexer {
    static LEXER: LazyLock<CountedLexer> = LazyLock::new(|| lexer_of(true));
    &LEXER
}

fn engine() -> &'static CountedEngine {
    static ENGINE: LazyLock<CountedEngine> =
        LazyLock::new(|| msgpack().compile().expect("the headers fit the tables"));
    &ENGINE
}

fn lexer_of(reserved_is_nil: bool) -> CountedLexer {
    let plain = |kind, header| Form { kind, header, then: Then::Plain };
    let bytes = |kind, header, count| Form { kind, header, then: Then::Bytes(count) };
    let items = |kind, header, count| Form { kind, header, then: Then::Items(count) };
    let mut forms = vec![
        plain(NIL, Re::sym(0xc0)),
        plain(BOOL, Re::set([0xc2, 0xc3])),
        plain(INT, Re::set(0x00..=0x7f)),
        plain(INT, Re::set(0xe0..=0xff)),
        plain(FLOAT, fixed(0xca, 4)),
        plain(FLOAT, fixed(0xcb, 8)),
        bytes(STR, Re::set(0xa0..=0xbf), Count::tag(0x1f)),
        items(ARRAY, Re::set(0x90..=0x9f), Count::tag(0x0f)),
        items(MAP, Re::set(0x80..=0x8f), Count::tag(0x0f).times(2)),
    ];
    // uint 8–64 and int 8–64.
    for (tag, n) in [(0xcc, 1), (0xcd, 2), (0xce, 4), (0xcf, 8)] {
        forms.push(plain(INT, fixed(tag, n)));
        forms.push(plain(INT, fixed(tag + 4, n)));
    }
    // fixext 1–16: a type byte and the data.
    for (tag, n) in [(0xd4, 1), (0xd5, 2), (0xd6, 4), (0xd7, 8), (0xd8, 16)] {
        forms.push(plain(EXT, fixed(tag, 1 + n)));
    }
    for (i, width) in [1u8, 2, 4].into_iter().enumerate() {
        let i = i as u8;
        let n = usize::from(width);
        forms.push(bytes(STR, fixed(0xd9 + i, n), Count::field(width)));
        forms.push(bytes(BIN, fixed(0xc4 + i, n), Count::field(width)));
        forms.push(bytes(EXT, fixed(0xc7 + i, n), Count::field(width).plus(1)));
    }
    for (i, width) in [2u8, 4].into_iter().enumerate() {
        let i = i as u8;
        let n = usize::from(width);
        forms.push(items(ARRAY, fixed(0xdc + i, n), Count::field(width)));
        forms.push(items(MAP, fixed(0xde + i, n), Count::field(width).times(2)));
    }
    if reserved_is_nil {
        forms.push(plain(NIL, Re::sym(0xc1)));
    }
    CountedLexer::new(KINDS, forms).expect("MessagePack is a prefix code")
}

type G = Grammar<usize, usize, &'static str, &'static str, &'static str>;

/// `value`, with a container as its opener, its items and the end.
fn grammar() -> G {
    use Sym::{Exact as E, NonTerm as N, Payload as P};
    let rows = [
        ("value", "nil", vec![P(NIL)]),
        ("value", "bool", vec![P(BOOL)]),
        ("value", "int", vec![P(INT)]),
        ("value", "float", vec![P(FLOAT)]),
        ("value", "str", vec![P(STR)]),
        ("value", "bin", vec![P(BIN)]),
        ("value", "ext", vec![P(EXT)]),
        ("value", "array", vec![E(ARRAY), N("items"), E(END)]),
        ("value", "map", vec![E(MAP), N("pairs"), E(END)]),
        ("items", "none", vec![]),
        ("items", "more", vec![N("value"), N("items")]),
        ("pairs", "none", vec![]),
        ("pairs", "more", vec![N("value"), N("value"), N("pairs")]),
    ];
    G::from_prods(rows.into_iter().map(|(nt, prod, syms)| (nt, nt, Some(prod), syms)))
        .expect("the rows are a grammar")
}

type Leaf<'i> = (usize, &'i [u8]);
type Tree<'i> = Ast<Leaf<'i>, &'static str, &'static str>;

fn tokens<'i>(input: &'i [u8], spans: &[Spanned]) -> Vec<Tok<usize, Leaf<'i>>> {
    spans
        .iter()
        .map(|s| match s.kind {
            ARRAY | MAP | END => Tok::Exact(s.kind),
            kind => Tok::Payload((kind, &input[s.start..s.start + s.len])),
        })
        .collect()
}

/// The value a tree spells. A leaf is one token, which `rmpv` decodes;
/// the shape is the tree's.
fn value_of(tree: &Tree<'_>) -> Value {
    let Ast::NonTerminal { prod, children, .. } = tree else {
        unreachable!("a value is a node")
    };
    match *prod {
        "array" => Value::Array(listed(&children[0]).iter().map(|v| value_of(v)).collect()),
        "map" => {
            let flat = listed(&children[0]);
            Value::Map(flat.chunks(2).map(|kv| (value_of(kv[0]), value_of(kv[1]))).collect())
        }
        _ => {
            let Ast::Terminal((_, mut text)) = children[0] else {
                unreachable!("a scalar holds its token")
            };
            rmpv::decode::read_value(&mut text).expect("a token is a value")
        }
    }
}

/// The values of `items` or `pairs`, in order.
fn listed<'t, 'i>(mut list: &'t Tree<'i>) -> Vec<&'t Tree<'i>> {
    let mut out = Vec::new();
    while let Ast::NonTerminal { prod: "more", children, .. } = list {
        let (rest, values) = children.split_last().expect("a list ends in its rest");
        out.extend(values);
        list = rest;
    }
    out
}

/// Lexes and parses: the value, or `None` where either refuses.
fn read(lexer: &CountedLexer, g: &G, input: &[u8]) -> Option<Value> {
    let spans = lexer.lex(input).ok()?;
    let parser = g.compile(&"value").expect("valid");
    let trees = parser.parse(|leaf: &Leaf<'_>| leaf.0, &tokens(input, &spans));
    assert!(trees.len() <= 1, "LR(1) gives one tree");
    trees.first().map(value_of)
}

/// What `rmpv` reads, if it reads all of the input.
fn oracle(mut input: &[u8]) -> Option<Value> {
    let value = rmpv::decode::read_value(&mut input).ok()?;
    input.is_empty().then_some(value)
}

/// Writes a count in the narrowest form it fits, or one of the wider
/// ones `wider` steps up, where the format has them.
fn head(out: &mut Vec<u8>, n: usize, wider: u8, fix: Option<(u8, usize)>, tags: &[(u8, u8)]) {
    let fits = |width: u8| width >= 4 || n < 1 << (8 * u32::from(width));
    let mut forms: Vec<Option<(u8, u8)>> = Vec::new();
    if fix.is_some_and(|(_, max)| n <= max) {
        forms.push(None);
    }
    forms.extend(tags.iter().filter(|(_, width)| fits(*width)).map(|&f| Some(f)));
    match forms[usize::from(wider).min(forms.len() - 1)] {
        None => out.push(fix.expect("offered").0 + n as u8),
        Some((tag, width)) => {
            out.push(tag);
            out.extend(&(n as u32).to_be_bytes()[4 - usize::from(width)..]);
        }
    }
}

/// Encodes with every count `wider` forms above the narrowest.
fn encode(value: &Value, wider: u8, out: &mut Vec<u8>) {
    match value {
        Value::String(s) => {
            let b = s.as_bytes();
            head(out, b.len(), wider, Some((0xa0, 31)), &[(0xd9, 1), (0xda, 2), (0xdb, 4)]);
            out.extend(b);
        }
        Value::Binary(b) => {
            head(out, b.len(), wider, None, &[(0xc4, 1), (0xc5, 2), (0xc6, 4)]);
            out.extend(b);
        }
        Value::Array(items) => {
            head(out, items.len(), wider, Some((0x90, 15)), &[(0xdc, 2), (0xdd, 4)]);
            items.iter().for_each(|v| encode(v, wider, out));
        }
        Value::Map(pairs) => {
            head(out, pairs.len(), wider, Some((0x80, 15)), &[(0xde, 2), (0xdf, 4)]);
            for (k, v) in pairs {
                encode(k, wider, out);
                encode(v, wider, out);
            }
        }
        Value::Ext(ty, data) if wider > 0 || ![1, 2, 4, 8, 16].contains(&data.len()) => {
            head(out, data.len(), wider - wider.min(1), None, &[(0xc7, 1), (0xc8, 2), (0xc9, 4)]);
            out.push(*ty as u8);
            out.extend(data);
        }
        scalar => rmpv::encode::write_value(out, scalar).expect("writes to a Vec"),
    }
}

fn value() -> impl Strategy<Value = Value> {
    let bytes = || proptest::collection::vec(any::<u8>(), 0..40);
    let leaf = prop_oneof![
        Just(Value::Nil),
        any::<bool>().prop_map(Value::from),
        any::<i64>().prop_map(Value::from),
        any::<u64>().prop_map(Value::from),
        (-40i64..140).prop_map(Value::from),
        any::<f32>().prop_filter("NaN is not itself", |f| !f.is_nan()).prop_map(Value::F32),
        any::<f64>().prop_filter("NaN is not itself", |f| !f.is_nan()).prop_map(Value::F64),
        ".{0,40}".prop_map(Value::from),
        bytes().prop_map(Value::Binary),
        (any::<i8>(), bytes()).prop_map(|(ty, data)| Value::Ext(ty, data)),
        (any::<i8>(), prop_oneof![Just(1usize), Just(2), Just(4), Just(8), Just(16)])
            .prop_map(|(ty, n)| Value::Ext(ty, vec![0xc1; n])),
    ];
    leaf.prop_recursive(5, 96, 20, |inner| {
        prop_oneof![
            proptest::collection::vec(inner.clone(), 0..20).prop_map(Value::Array),
            proptest::collection::vec((inner.clone(), inner), 0..20).prop_map(Value::Map),
        ]
    })
}

/// A value as it prints: damage can make a float a NaN, which is the
/// same reading on both sides and not equal to itself.
fn shown(value: &Option<Value>) -> String {
    format!("{value:?}")
}

fn cases() -> u32 {
    std::env::var("PROPTEST_CASES").ok().and_then(|v| v.parse().ok()).unwrap_or(20_000)
}

#[test]
fn one_token_decides_the_grammar_and_the_tables_build() {
    let g = grammar();
    assert!(matches!(g.certify(&"value"), Certificate::Lr1));
    let plan = g.parse_plan(&"value");
    assert!(plan.is_ll1(), "{:?}", plan.conflicts());
    assert!(g.compile(&"value").expect("valid").uses_lr());
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(cases()))]

    #[test]
    fn a_value_reads_as_rmpv_reads_it(v in value(), wider in 0u8..3) {
        let (lexer, g) = (msgpack(), grammar());
        let mut bytes = Vec::new();
        encode(&v, wider, &mut bytes);
        let v = Some(v);
        prop_assert_eq!(&oracle(&bytes), &v, "the test's own encoder");
        prop_assert_eq!(read(lexer, &g, &bytes), v);
    }

    #[test]
    fn damage_is_refused_where_rmpv_refuses_it(
        v in value(),
        wider in 0u8..3,
        hits in proptest::collection::vec((any::<prop::sample::Index>(), any::<u8>(), 0u8..3), 1..4),
    ) {
        let (lexer, g) = (msgpack_as_rmpv_reads(), grammar());
        let mut bytes = Vec::new();
        encode(&v, wider, &mut bytes);
        for (at, byte, how) in hits {
            let at = at.index(bytes.len());
            match how {
                0 => bytes[at] = byte,
                1 => bytes.insert(at, byte),
                _ => bytes.truncate(at),
            }
            if bytes.is_empty() {
                break;
            }
        }
        prop_assert_eq!(shown(&read(lexer, &g, &bytes)), shown(&oracle(&bytes)));
    }

    #[test]
    fn tokens_print_back_to_their_bytes(v in value(), wider in 0u8..3) {
        let lexer = msgpack();
        let mut bytes = Vec::new();
        encode(&v, wider, &mut bytes);
        let spans = lexer.lex(&bytes).expect("lexes");
        let texts: Vec<(usize, Vec<u8>)> =
            spans.iter().map(|s| (s.kind, bytes[s.start..s.start + s.len].to_vec())).collect();
        prop_assert_eq!(lexer.print(&texts), Some(bytes));
    }
}

/// The same headers with each found by the automaton, a first byte
/// settling every one of MessagePack's.
fn automaton() -> &'static CountedEngine {
    static ENGINE: LazyLock<CountedEngine> =
        LazyLock::new(|| msgpack().compile().expect("fits").by_automaton());
    &ENGINE
}

/// The tables against the derivatives: the same tokens, or the same
/// error at the same place, the tables saying more only about which
/// bytes a header could have gone on with; and the two tables, by first
/// byte and by automaton, against each other in full.
fn engines_agree(bytes: &[u8]) -> Result<(), TestCaseError> {
    let by_first = engine().lex(bytes);
    prop_assert_eq!(&by_first, &automaton().lex(bytes));
    match (by_first, msgpack().lex(bytes)) {
        (Err(CountedError::Stuck(by_table)), Err(CountedError::Stuck(by_derivative))) => {
            prop_assert_eq!(by_table.offset, by_derivative.offset)
        }
        (by_table, by_derivative) => prop_assert_eq!(by_table, by_derivative),
    }
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(cases()))]

    #[test]
    fn the_tables_lex_as_the_derivatives_do(
        v in value(),
        wider in 0u8..3,
        hits in proptest::collection::vec((any::<prop::sample::Index>(), any::<u8>(), 0u8..3), 0..4),
    ) {
        let mut bytes = Vec::new();
        encode(&v, wider, &mut bytes);
        engines_agree(&bytes)?;
        for (at, byte, how) in hits {
            if bytes.is_empty() {
                break;
            }
            let at = at.index(bytes.len());
            match how {
                0 => bytes[at] = byte,
                1 => bytes.insert(at, byte),
                _ => bytes.truncate(at),
            }
            engines_agree(&bytes)?;
        }
    }

    #[test]
    fn the_tables_lex_any_bytes_as_the_derivatives_do(
        bytes in proptest::collection::vec(any::<u8>(), 0..64),
    ) {
        engines_agree(&bytes)?;
    }
}

/// The tokens up to the end or the error, with each container's end
/// waived where `waive` says so, by the opening's number. `plain` takes
/// what [`parso::counted::Cursor::next_plain`] takes that way.
fn pulled(bytes: &[u8], waive: &dyn Fn(usize) -> bool, plain: bool) -> (Vec<Spanned>, Option<CountedError>) {
    let mut cursor = engine().cursor(bytes);
    let (mut tokens, mut openings) = (Vec::new(), 0);
    loop {
        let token = match plain.then(|| cursor.next_plain()).flatten() {
            Some(token) => token,
            None => match cursor.next_token() {
                Ok(Some(token)) => token,
                Ok(None) => return (tokens, None),
                Err(e) => return (tokens, Some(e)),
            },
        };
        tokens.push(token);
        if !matches!(token.kind, ARRAY | MAP) {
            assert!(!cursor.waive_end(), "what opens nothing has no end to waive");
            continue;
        }
        openings += 1;
        if !waive(openings - 1) {
            continue;
        }
        if cursor.counted() == 0 {
            // Its end is the next token, and taking it is the waiving.
            assert!(!cursor.waive_end(), "an empty container's end is a token already");
            assert_eq!(cursor.next_token().map(|end| end.map(|end| (end.kind, end.len))), Ok(Some((END, 0))));
        } else {
            assert!(cursor.waive_end(), "an opening's end is there to waive");
            assert!(!cursor.waive_end(), "and is waived once");
        }
    }
}

/// A waived end is the one token that is not handed out: the rest,
/// and the error, are what they were.
fn waiving_takes_only_the_ends(bytes: &[u8], mask: &[bool]) -> Result<(), TestCaseError> {
    let waive = |opening: usize| mask[opening % mask.len()];
    let (all, error) = pulled(bytes, &|_| false, false);
    let (mut kept, mut open, mut openings) = (Vec::new(), Vec::new(), 0);
    for token in all {
        match token.kind {
            ARRAY | MAP => {
                open.push(waive(openings));
                openings += 1;
            }
            END if open.pop().expect("an end closes an opening") => continue,
            _ => {}
        }
        kept.push(token);
    }
    for plain in [false, true] {
        let (tokens, failed) = pulled(bytes, &waive, plain);
        prop_assert_eq!(&tokens, &kept, "plain: {}", plain);
        prop_assert_eq!(&failed, &error, "plain: {}", plain);
    }
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(cases()))]

    #[test]
    fn a_waived_end_is_the_only_token_not_handed_out(
        v in value(),
        wider in 0u8..3,
        mask in proptest::collection::vec(any::<bool>(), 1..6),
        hits in proptest::collection::vec((any::<prop::sample::Index>(), any::<u8>(), 0u8..3), 0..4),
    ) {
        let mut bytes = Vec::new();
        encode(&v, wider, &mut bytes);
        waiving_takes_only_the_ends(&bytes, &mask)?;
        waiving_takes_only_the_ends(&bytes, &[true])?;
        for (at, byte, how) in hits {
            if bytes.is_empty() {
                break;
            }
            let at = at.index(bytes.len());
            match how {
                0 => bytes[at] = byte,
                1 => bytes.insert(at, byte),
                _ => bytes.truncate(at),
            }
            waiving_takes_only_the_ends(&bytes, &mask)?;
        }
    }

    #[test]
    fn waiving_in_any_bytes_takes_only_the_ends(
        bytes in proptest::collection::vec(any::<u8>(), 0..64),
        mask in proptest::collection::vec(any::<bool>(), 1..6),
    ) {
        waiving_takes_only_the_ends(&bytes, &mask)?;
    }
}

#[test]
fn the_tables_say_what_a_cut_header_was_owed() {
    // uint16 with one of its two bytes.
    let error = engine().lex(&[0xc0, 0xcd, 0x01]).unwrap_err();
    assert_eq!(error.offset(), 1);
    assert_eq!(error.to_string(), "syntax error at byte 1: expected any byte, found end of input");
    let error = engine().lex(&[0xc1]).unwrap_err();
    assert_eq!(
        error.to_string(),
        "syntax error at byte 0: expected '\\x00'..='\\xc0' or '\\xc2'..='\\xff', found `\\xc1`"
    );
}

#[test]
fn a_first_byte_settles_a_header_or_the_table_is_not_offered() {
    let first = msgpack().first_bytes().expect("a tag and bytes of any value, every form");
    assert_eq!(first[0xc1].header, 0);
    assert_eq!(first[0xd8].header, 18, "fixext16: tag, type, sixteen");
    assert_eq!(first[0xdb].header, 5, "str32: tag and four of length");
    assert_eq!(first.iter().filter(|row| row.header != 0).count(), 255);
    let plain = |kind, header| Form { kind, header, then: Then::Plain };
    // The second byte tells the two apart.
    let two = vec![plain(0, Re::string([1, 2])), plain(1, Re::string([1, 3]))];
    assert!(CountedLexer::new(2, two).unwrap().first_bytes().is_none());
    // The second byte is not any byte.
    let narrow = vec![plain(0, Re::string([1, 2]))];
    assert!(CountedLexer::new(1, narrow).unwrap().first_bytes().is_none());
    // One length after `1`, another after `2`: settled.
    let lengths = vec![plain(0, fixed(1, 2)), plain(0, fixed(2, 5))];
    let first = CountedLexer::new(1, lengths).unwrap().first_bytes().unwrap();
    assert_eq!((first[1].header, first[2].header, first[3].header), (3, 6, 0));
}

#[test]
fn the_cursor_keeps_only_the_open_containers() {
    // [[1, 2], 3]
    let bytes = [0x92, 0x92, 0x01, 0x02, 0x03];
    let mut cursor = engine().cursor(&bytes);
    let mut seen = Vec::new();
    while let Some(token) = cursor.next_token().unwrap() {
        seen.push((token.kind, cursor.depth()));
    }
    assert_eq!(
        seen,
        [(ARRAY, 1), (ARRAY, 2), (INT, 2), (INT, 1), (END, 1), (INT, 0), (END, 0)]
    );
    assert_eq!(cursor.pos(), 5);
}

#[test]
fn an_end_closes_each_container_where_its_last_item_stops() {
    let lexer = msgpack();
    // [1, [], {2: "a"}]
    let bytes = [0x93, 0x01, 0x90, 0x81, 0x02, 0xa1, b'a'];
    let kinds: Vec<(usize, usize, usize)> =
        lexer.lex(&bytes).unwrap().iter().map(|s| (s.kind, s.start, s.len)).collect();
    assert_eq!(
        kinds,
        [
            (ARRAY, 0, 1),
            (INT, 1, 1),
            (ARRAY, 2, 1),
            (END, 3, 0),
            (MAP, 3, 1),
            (INT, 4, 1),
            (STR, 5, 2),
            (END, 7, 0),
            (END, 7, 0),
        ]
    );
}

#[test]
fn a_count_the_input_cannot_hold_is_refused_at_its_token() {
    let lexer = msgpack();
    // array32 of four thousand million, and nothing.
    assert_eq!(
        lexer.lex(&[0xdd, 0xee, 0x6b, 0x28, 0x00]),
        Err(CountedError::TruncatedItems { offset: 0, missing: 4_000_000_000 })
    );
    // str8 of five with three.
    assert_eq!(
        lexer.lex(&[0x01, 0xd9, 0x05, b'a', b'b', b'c']),
        Err(CountedError::TruncatedBytes { offset: 1, missing: 2 })
    );
    // An array of two with one, at the array.
    assert_eq!(
        lexer.lex(&[0xc0, 0x92, 0x01]),
        Err(CountedError::TruncatedItems { offset: 1, missing: 1 })
    );
    // The reserved byte, which `rmpv` reads as nil.
    assert_eq!(lexer.lex(&[0x01, 0xc1]), Err(CountedError::Stuck(LexError::at(1))));
    assert_eq!(oracle(&[0xc1]), Some(Value::Nil));
    let deep = vec![0x91; 600];
    assert_eq!(lexer.lex(&deep), Err(CountedError::TooDeep { offset: 512, limit: 512 }));
    assert_eq!(
        lexer.lex(&[0xc1]).unwrap_err().to_string(),
        "syntax error at byte 0: invalid token"
    );
}

#[test]
fn a_print_whose_count_is_not_its_items_is_refused() {
    let lexer = msgpack();
    let int = |n: u8| (INT, vec![n]);
    let good = [(ARRAY, vec![0x92]), int(1), int(2), (END, vec![])];
    assert_eq!(lexer.print(&good), Some(vec![0x92, 1, 2]));
    let short = [(ARRAY, vec![0x92]), int(1), (END, vec![])];
    assert_eq!(lexer.print(&short), None);
    let long = [(ARRAY, vec![0x91]), int(1), int(2), (END, vec![])];
    assert_eq!(lexer.print(&long), None);
    let wrong_kind = [(STR, vec![0x01])];
    assert_eq!(lexer.print(&wrong_kind), None);
}

/// Three tokens of CBOR's shape: a number, an array that counts in its
/// tag, in eight bytes or not at all, and a tag of the one value after it.
fn uncounted() -> CountedLexer {
    let form = |kind, header, then| Form { kind, header, then };
    CountedLexer::new(
        3,
        vec![
            form(0, Re::set(0x00..=0x17), Then::Plain),
            form(1, Re::set(0x80..=0x97), Then::Items(Count::tag(0x1F))),
            form(1, fixed(0x9B, 8), Then::Items(Count::field(8))),
            form(1, Re::sym(0x9F), Then::OPEN),
            form(2, Re::sym(0xC0), Then::Items(Count::tag(0).plus(1))),
            form(3, Re::sym(0xFF), Then::CLOSE),
        ],
    )
    .unwrap()
}

#[test]
fn a_container_of_no_count_runs_to_its_closing_token() {
    let lexer = uncounted();
    let lexed = |bytes: &[u8]| -> Result<Vec<(usize, usize, usize)>, CountedError> {
        Ok(lexer.lex(bytes)?.iter().map(|s| (s.kind, s.start, s.len)).collect())
    };
    // [_ 1, [2], [_ ], tag([_ 3])], 4: the break is the end token, a byte long.
    let bytes = [0x9F, 1, 0x81, 2, 0x9F, 0xFF, 0xC0, 0x9F, 3, 0xFF, 0xFF, 4];
    let tokens = [
        (1, 0, 1),
        (0, 1, 1),
        (1, 2, 1),
        (0, 3, 1),
        (3, 4, 0),
        (1, 4, 1),
        (3, 5, 1),
        (2, 6, 1),
        (1, 7, 1),
        (0, 8, 1),
        (3, 9, 1),
        (3, 10, 0),
        (3, 10, 1),
        (0, 11, 1),
    ];
    assert_eq!(lexed(&bytes).unwrap(), tokens);
    // The tables and the automaton read it the same, pulled a token at a time.
    let engine = lexer.compile().unwrap();
    assert_eq!(engine.lex(&bytes), lexer.lex(&bytes));
    assert_eq!(engine.by_automaton().lex(&bytes), lexer.lex(&bytes));
    // It prints back, the end tokens as the bytes they were.
    let texts: Vec<(usize, Vec<u8>)> =
        tokens.iter().map(|&(kind, start, len)| (kind, bytes[start..start + len].to_vec())).collect();
    assert_eq!(lexer.print(&texts), Some(bytes.to_vec()));

    // A count in eight bytes, and one no input holds.
    assert_eq!(lexed(&[0x9B, 0, 0, 0, 0, 0, 0, 0, 1, 5]).unwrap(), [(1, 0, 9), (0, 9, 1), (3, 10, 0)]);
    assert_eq!(
        lexed(&[0x9B, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF]),
        Err(CountedError::TruncatedItems { offset: 0, missing: u64::MAX >> 9 })
    );

    // A break where a count is running, and where nothing is open.
    assert_eq!(lexed(&[0x82, 1, 0xFF]), Err(CountedError::StrayClose { offset: 2 }));
    assert_eq!(lexed(&[1, 0xFF]), Err(CountedError::StrayClose { offset: 1 }));
    assert_eq!(lexed(&[0x9F, 0x81, 0xFF]), Err(CountedError::StrayClose { offset: 2 }));
    // The input ends first: said at the innermost one open.
    assert_eq!(lexed(&[0x9F, 1, 0x9F, 2]), Err(CountedError::Unclosed { offset: 2 }));
    assert_eq!(lexed(&[0x9F, 0x82, 1]), Err(CountedError::TruncatedItems { offset: 1, missing: 1 }));
    assert_eq!(
        lexer.lex(&[0x9F]).unwrap_err().to_string(),
        "syntax error at byte 0: the input ends before this container is closed"
    );
    let deep = vec![0x9F; 600];
    assert_eq!(lexer.lex(&deep), Err(CountedError::TooDeep { offset: 512, limit: 512 }));

    // A form that opens with none that closes, and a close of a kind that is no end.
    let form = |kind, header, then| Form { kind, header, then };
    assert_eq!(
        CountedLexer::new(1, vec![form(0, Re::sym(0x9F), Then::OPEN)]).unwrap_err(),
        CountedCtorError::NothingCloses(0)
    );
    assert_eq!(
        CountedLexer::new(1, vec![form(0, Re::sym(0xFF), Then::CLOSE)]).unwrap_err(),
        CountedCtorError::UnknownKind(0)
    );
    assert_eq!(
        CountedLexer::new(1, vec![form(1, Re::sym(0xFF), Then::Plain)]).unwrap_err(),
        CountedCtorError::UnknownKind(0)
    );
}

#[test]
fn what_is_not_a_prefix_code_is_refused() {
    let plain = |kind, header| Form { kind, header, then: Then::Plain };
    let new = |forms| CountedLexer::new(2, forms).unwrap_err();
    assert_eq!(new(vec![plain(0, Re::sym(1).opt())]), CountedCtorError::Nullable(0));
    assert_eq!(new(vec![plain(2, Re::sym(1))]), CountedCtorError::UnknownKind(0));
    assert_eq!(
        new(vec![plain(0, Re::set(1..=5)), plain(1, Re::set(5..=9))]),
        CountedCtorError::Overlapping(0, 1)
    );
    // `1` and `1 2`: after a `1`, is a `2` its own token?
    assert_eq!(
        new(vec![plain(0, Re::sym(1)), plain(1, Re::string([1, 2]))]),
        CountedCtorError::NotPrefixFree(0, 1)
    );
    // A run is the start of a longer run of itself.
    assert_eq!(new(vec![plain(0, Re::sym(1).plus())]), CountedCtorError::NotPrefixFree(0, 0));
    let counted = |count| vec![Form { kind: 0, header: Re::sym(7), then: Then::Bytes(count) }];
    assert_eq!(new(counted(Count::field(2))), CountedCtorError::FieldOutsideHeader(0));
    assert_eq!(new(counted(Count::field(3))), CountedCtorError::FieldOutsideHeader(0));
    assert_eq!(new(counted(Count::tag(0x0f).times(0))), CountedCtorError::ZeroTimes(0));
}

/// The same format by `lexer!`: the emitted tables against the
/// reference built from the same rules, and against the forms above.
#[cfg(feature = "macros")]
mod emitted {
    use super::*;

    parso::lexer! {
        pub bytes Msgpack {
            Nil   = 0xC0;
            Bool  = [0xC2 0xC3];
            Int   = [0x00..=0x7F] | [0xE0..=0xFF]
                  | 0xCC any | 0xCD any{2} | 0xCE any{4} | 0xCF any{8}
                  | 0xD0 any | 0xD1 any{2} | 0xD2 any{4} | 0xD3 any{8};
            Float = 0xCA any{4} | 0xCB any{8};
            Str   = [0xA0..=0xBF] bytes(tag & 0x1F) | 0xD9 bytes(u8) | 0xDA bytes(u16) | 0xDB bytes(u32);
            Bin   = 0xC4 bytes(u8) | 0xC5 bytes(u16) | 0xC6 bytes(u32);
            Ext   = 0xD4 any{2} | 0xD5 any{3} | 0xD6 any{5} | 0xD7 any{9} | 0xD8 any{17}
                  | 0xC7 bytes(u8 + 1) | 0xC8 bytes(u16 + 1) | 0xC9 bytes(u32 + 1);
            Array = [0x90..=0x9F] items(tag & 0x0F) | 0xDC items(u16) | 0xDD items(u32);
            Map   = [0x80..=0x8F] items(2 * (tag & 0x0F)) | 0xDE items(2 * u16) | 0xDF items(2 * u32);
            end End;
        }
    }

    #[test]
    fn the_names_are_the_kinds_in_order() {
        use msgpack::Msgpack;
        assert_eq!(
            [msgpack::K_Nil, msgpack::K_Bool, msgpack::K_Int, msgpack::K_Float, msgpack::K_Str]
                .map(usize::from),
            [NIL, BOOL, INT, FLOAT, STR]
        );
        assert_eq!([msgpack::K_Bin, msgpack::K_Ext, msgpack::K_Array].map(usize::from), [BIN, EXT, ARRAY]);
        assert_eq!([msgpack::K_Map, msgpack::K_End].map(usize::from), [MAP, END]);
        assert_eq!(msgpack::KIND_COUNT, KINDS + 1);
        assert_eq!(msgpack::kind_of(END), Msgpack::End);
        assert_eq!(Msgpack::Map.kind_index(), msgpack::K_Map);
        assert_eq!(msgpack::S_Nil, [0xc0]);
        // A table and no engine: the scanner is a `Tabled`.
        let _: &parso::counted::Tabled = msgpack::scanner();
        assert_eq!(msgpack::lexer().end_kind(), END);
    }

    fn same(bytes: &[u8]) -> Result<(), TestCaseError> {
        let emitted = msgpack::scanner().lex(bytes);
        // The emitted tables are the engine's own, errors and all.
        prop_assert_eq!(&emitted, &engine().lex(bytes));
        // And the rules the macro read are the forms written by hand.
        // Built once: `lexer()` builds and checks its lexer on each call.
        static WRITTEN: LazyLock<CountedLexer> = LazyLock::new(msgpack::lexer);
        match (WRITTEN.lex(bytes), msgpack().lex(bytes)) {
            (Err(a), Err(b)) => prop_assert_eq!(a.offset(), b.offset()),
            (a, b) => prop_assert_eq!(a, b),
        }
        let whole = msgpack::lex(bytes).map(|s| {
            s.spans.iter().zip(&s.kinds).map(|(&(a, b), &k)| (usize::from(k), a as usize, (b - a) as usize)).collect::<Vec<_>>()
        });
        let spans = emitted.map(|v| v.iter().map(|s| (s.kind, s.start, s.len)).collect::<Vec<_>>());
        prop_assert_eq!(whole, spans);
        Ok(())
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(cases()))]

        #[test]
        fn the_emitted_tables_lex_as_the_engine_does(
            v in value(),
            wider in 0u8..3,
            hits in proptest::collection::vec((any::<prop::sample::Index>(), any::<u8>(), 0u8..3), 0..4),
        ) {
            let mut bytes = Vec::new();
            encode(&v, wider, &mut bytes);
            same(&bytes)?;
            for (at, byte, how) in hits {
                if bytes.is_empty() {
                    break;
                }
                let at = at.index(bytes.len());
                match how {
                    0 => bytes[at] = byte,
                    1 => bytes.insert(at, byte),
                    _ => bytes.truncate(at),
                }
                same(&bytes)?;
            }
        }

        #[test]
        fn the_emitted_tables_lex_any_bytes_as_the_engine_does(
            bytes in proptest::collection::vec(any::<u8>(), 0..64),
        ) {
            same(&bytes)?;
        }
    }

    // A lexer a first byte doesn't settle is the automaton, its tables
    // written out: a scanner of no size, and nothing built at run time.
    parso::lexer! {
        bytes Pairs {
            Ab = b"ab";
            Ac = b"ac";
            Run = 0x00 bytes(u8);
        }
    }

    #[test]
    fn a_lexer_a_first_byte_does_not_settle_scans_by_automaton() {
        assert_eq!(std::mem::size_of_val(pairs::scanner()), 0);
        let lexed = pairs::lex(b"abac\x00\x02abab").unwrap();
        assert_eq!(lexed.kinds, [pairs::K_Ab, pairs::K_Ac, pairs::K_Run, pairs::K_Ab]);
        assert_eq!(lexed.spans, [(0, 2), (2, 4), (4, 8), (8, 10)]);
        // Stuck where the engine built from the same rules is, with the same bytes owed.
        for input in [&b"ad"[..], b"a", b"abx", b"\x00", b"\x00\x05ab"] {
            let engine = pairs::lexer().compile().unwrap().by_automaton();
            assert_eq!(pairs::cursor(input).collect::<Result<Vec<_>, _>>(), engine.lex(input), "{input:?}");
        }
        assert_eq!(pairs::lex(b"ad").unwrap_err().offset(), 0);
    }

    // More forms than the tables the macro writes out as code have room
    // for: the headers' IR, a constant, and nothing built at run time.
    parso::lexer! {
        bytes Many {
            Two = 0x00 0x02 | 0x01 0x02 | 0x02 0x02 | 0x03 0x02 | 0x04 0x02 | 0x05 0x02 | 0x06 0x02 | 0x07 0x02 | 0x08 0x02 | 0x09 0x02 | 0x0A 0x02 | 0x0B 0x02 | 0x0C 0x02 | 0x0D 0x02 | 0x0E 0x02 | 0x0F 0x02 | 0x10 0x02 | 0x11 0x02 | 0x12 0x02 | 0x13 0x02 | 0x14 0x02 | 0x15 0x02 | 0x16 0x02 | 0x17 0x02 | 0x18 0x02 | 0x19 0x02 | 0x1A 0x02 | 0x1B 0x02 | 0x1C 0x02 | 0x1D 0x02 | 0x1E 0x02 | 0x1F 0x02 | 0x20 0x02 | 0x21 0x02 | 0x22 0x02 | 0x23 0x02 | 0x24 0x02 | 0x25 0x02 | 0x26 0x02 | 0x27 0x02 | 0x28 0x02 | 0x29 0x02 | 0x2A 0x02 | 0x2B 0x02 | 0x2C 0x02 | 0x2D 0x02 | 0x2E 0x02 | 0x2F 0x02 | 0x30 0x02 | 0x31 0x02 | 0x32 0x02 | 0x33 0x02 | 0x34 0x02 | 0x35 0x02 | 0x36 0x02 | 0x37 0x02 | 0x38 0x02 | 0x39 0x02 | 0x3A 0x02 | 0x3B 0x02 | 0x3C 0x02 | 0x3D 0x02 | 0x3E 0x02 | 0x3F 0x02 | 0x40 0x02 | 0x41 0x02 | 0x42 0x02 | 0x43 0x02 | 0x44 0x02 | 0x45 0x02 | 0x46 0x02 | 0x47 0x02 | 0x48 0x02 | 0x49 0x02 | 0x4A 0x02 | 0x4B 0x02 | 0x4C 0x02 | 0x4D 0x02 | 0x4E 0x02 | 0x4F 0x02 | 0x50 0x02 | 0x51 0x02 | 0x52 0x02 | 0x53 0x02 | 0x54 0x02 | 0x55 0x02 | 0x56 0x02 | 0x57 0x02 | 0x58 0x02 | 0x59 0x02 | 0x5A 0x02 | 0x5B 0x02 | 0x5C 0x02 | 0x5D 0x02 | 0x5E 0x02 | 0x5F 0x02 | 0x60 0x02 | 0x61 0x02 | 0x62 0x02 | 0x63 0x02 | 0x64 0x02 | 0x65 0x02 | 0x66 0x02 | 0x67 0x02 | 0x68 0x02 | 0x69 0x02 | 0x6A 0x02 | 0x6B 0x02 | 0x6C 0x02 | 0x6D 0x02 | 0x6E 0x02 | 0x6F 0x02 | 0x70 0x02 | 0x71 0x02 | 0x72 0x02 | 0x73 0x02 | 0x74 0x02 | 0x75 0x02 | 0x76 0x02 | 0x77 0x02 | 0x78 0x02 | 0x79 0x02 | 0x7A 0x02 | 0x7B 0x02 | 0x7C 0x02 | 0x7D 0x02 | 0x7E 0x02 | 0x7F 0x02;
            Three = 0x00 0x03 0x04 | 0x01 0x03 0x04 | 0x02 0x03 0x04 | 0x03 0x03 0x04 | 0x04 0x03 0x04 | 0x05 0x03 0x04 | 0x06 0x03 0x04 | 0x07 0x03 0x04 | 0x08 0x03 0x04 | 0x09 0x03 0x04 | 0x0A 0x03 0x04 | 0x0B 0x03 0x04 | 0x0C 0x03 0x04 | 0x0D 0x03 0x04 | 0x0E 0x03 0x04 | 0x0F 0x03 0x04 | 0x10 0x03 0x04 | 0x11 0x03 0x04 | 0x12 0x03 0x04 | 0x13 0x03 0x04 | 0x14 0x03 0x04 | 0x15 0x03 0x04 | 0x16 0x03 0x04 | 0x17 0x03 0x04 | 0x18 0x03 0x04 | 0x19 0x03 0x04 | 0x1A 0x03 0x04 | 0x1B 0x03 0x04 | 0x1C 0x03 0x04 | 0x1D 0x03 0x04 | 0x1E 0x03 0x04 | 0x1F 0x03 0x04 | 0x20 0x03 0x04 | 0x21 0x03 0x04 | 0x22 0x03 0x04 | 0x23 0x03 0x04 | 0x24 0x03 0x04 | 0x25 0x03 0x04 | 0x26 0x03 0x04 | 0x27 0x03 0x04 | 0x28 0x03 0x04 | 0x29 0x03 0x04 | 0x2A 0x03 0x04 | 0x2B 0x03 0x04 | 0x2C 0x03 0x04 | 0x2D 0x03 0x04 | 0x2E 0x03 0x04 | 0x2F 0x03 0x04 | 0x30 0x03 0x04 | 0x31 0x03 0x04 | 0x32 0x03 0x04 | 0x33 0x03 0x04 | 0x34 0x03 0x04 | 0x35 0x03 0x04 | 0x36 0x03 0x04 | 0x37 0x03 0x04 | 0x38 0x03 0x04 | 0x39 0x03 0x04 | 0x3A 0x03 0x04 | 0x3B 0x03 0x04 | 0x3C 0x03 0x04 | 0x3D 0x03 0x04 | 0x3E 0x03 0x04 | 0x3F 0x03 0x04 | 0x40 0x03 0x04 | 0x41 0x03 0x04 | 0x42 0x03 0x04 | 0x43 0x03 0x04 | 0x44 0x03 0x04 | 0x45 0x03 0x04 | 0x46 0x03 0x04 | 0x47 0x03 0x04 | 0x48 0x03 0x04 | 0x49 0x03 0x04 | 0x4A 0x03 0x04 | 0x4B 0x03 0x04 | 0x4C 0x03 0x04 | 0x4D 0x03 0x04 | 0x4E 0x03 0x04 | 0x4F 0x03 0x04 | 0x50 0x03 0x04 | 0x51 0x03 0x04 | 0x52 0x03 0x04 | 0x53 0x03 0x04 | 0x54 0x03 0x04 | 0x55 0x03 0x04 | 0x56 0x03 0x04 | 0x57 0x03 0x04 | 0x58 0x03 0x04 | 0x59 0x03 0x04 | 0x5A 0x03 0x04 | 0x5B 0x03 0x04 | 0x5C 0x03 0x04 | 0x5D 0x03 0x04 | 0x5E 0x03 0x04 | 0x5F 0x03 0x04 | 0x60 0x03 0x04 | 0x61 0x03 0x04 | 0x62 0x03 0x04 | 0x63 0x03 0x04 | 0x64 0x03 0x04 | 0x65 0x03 0x04 | 0x66 0x03 0x04 | 0x67 0x03 0x04 | 0x68 0x03 0x04 | 0x69 0x03 0x04 | 0x6A 0x03 0x04 | 0x6B 0x03 0x04 | 0x6C 0x03 0x04 | 0x6D 0x03 0x04 | 0x6E 0x03 0x04 | 0x6F 0x03 0x04 | 0x70 0x03 0x04 | 0x71 0x03 0x04 | 0x72 0x03 0x04 | 0x73 0x03 0x04 | 0x74 0x03 0x04 | 0x75 0x03 0x04 | 0x76 0x03 0x04 | 0x77 0x03 0x04 | 0x78 0x03 0x04 | 0x79 0x03 0x04 | 0x7A 0x03 0x04 | 0x7B 0x03 0x04 | 0x7C 0x03 0x04 | 0x7D 0x03 0x04 | 0x7E 0x03 0x04 | 0x7F 0x03 0x04;
            Run = 0xFF bytes(u8);
        }
    }

    #[test]
    fn a_lexer_of_many_forms_scans_by_its_headers_ir() {
        let _: &parso::counted::ByIr = many::scanner();
        let lexed = many::lex(b"\x00\x02\x7F\x03\x04\xFF\x01a\x05\x02").unwrap();
        assert_eq!(lexed.kinds, [many::K_Two, many::K_Three, many::K_Run, many::K_Two]);
        assert_eq!(lexed.spans, [(0, 2), (2, 5), (5, 8), (8, 10)]);
        let engine = many::lexer().compile().unwrap().by_automaton();
        // Every two bytes of a few, then three: stuck where the engine
        // built from the same rules is, with the same bytes owed.
        let alphabet = [0x00, 0x02, 0x03, 0x04, 0x7F, 0x80, 0xFF, 0x01];
        let mut inputs: Vec<Vec<u8>> = vec![vec![]];
        for _ in 0..4 {
            let longer: Vec<Vec<u8>> = inputs.iter().flat_map(|seq| alphabet.iter().map(|b| [&seq[..], &[*b]].concat())).collect();
            inputs.extend(longer);
        }
        let mut lexed = 0;
        for input in &inputs {
            let ours = many::cursor(input).collect::<Result<Vec<_>, _>>();
            assert_eq!(ours, engine.lex(input), "{input:?}");
            lexed += usize::from(ours.is_ok());
        }
        assert!(lexed > 20 && lexed < inputs.len() / 2, "{lexed} of {}", inputs.len());
    }
}

/// The format as one `parser!`: tokens and rules in one place, the
/// tree in types, `parse` from bytes.
#[cfg(feature = "macros")]
mod parsed {
    use super::*;

    parso::parser! {
        pub bytes mp {
            Nil   = 0xC0;
            False = 0xC2;
            True  = 0xC3;
            Int   = [0x00..=0x7F] | [0xE0..=0xFF]
                  | 0xCC any | 0xCD any{2} | 0xCE any{4} | 0xCF any{8}
                  | 0xD0 any | 0xD1 any{2} | 0xD2 any{4} | 0xD3 any{8};
            Float = 0xCA any{4} | 0xCB any{8};
            Str   = [0xA0..=0xBF] bytes(tag & 0x1F) | 0xD9 bytes(u8) | 0xDA bytes(u16) | 0xDB bytes(u32);
            Bin   = 0xC4 bytes(u8) | 0xC5 bytes(u16) | 0xC6 bytes(u32);
            Ext   = 0xD4 any{2} | 0xD5 any{3} | 0xD6 any{5} | 0xD7 any{9} | 0xD8 any{17}
                  | 0xC7 bytes(u8 + 1) | 0xC8 bytes(u16 + 1) | 0xC9 bytes(u32 + 1);
            Array = [0x90..=0x9F] items(tag & 0x0F) | 0xDC items(u16) | 0xDD items(u32);
            Map   = [0x80..=0x8F] items(2 * (tag & 0x0F)) | 0xDE items(2 * u16) | 0xDF items(2 * u32);
            end End;

            start value;
            skip value;
            steps;
            rule value {
                Nil              = "nil",
                False            = "false",
                True             = "true",
                Int              = "int",
                Float            = "float",
                Str              = "str",
                Bin              = "bin",
                Ext              = "ext",
                Array value* End = "array",
                Map pair* End    = "map",
            }
            rule pair {
                value value = "pair",
            }
        }
    }

    use mp::{PairKind, ValueKind as Tree};

    fn scalar(mut token: &[u8]) -> Value {
        rmpv::decode::read_value(&mut token).expect("a token is a value")
    }

    fn value_of(tree: &mp::Value<'_>) -> Value {
        match &tree.kind {
            Tree::Nil => Value::Nil,
            Tree::False => Value::Boolean(false),
            Tree::True => Value::Boolean(true),
            Tree::Int(t) | Tree::Float(t) | Tree::Str(t) | Tree::Bin(t) | Tree::Ext(t) => scalar(t),
            Tree::Array(_, items) => Value::Array(items.iter().map(value_of).collect()),
            Tree::Map(_, pairs) => Value::Map(
                pairs.iter().map(|p| { let PairKind::Pair(k, v) = &p.kind; (value_of(k), value_of(v)) }).collect(),
            ),
        }
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(cases()))]

        #[test]
        fn the_typed_tree_is_the_value(v in value(), wider in 0u8..3) {
            let mut bytes = Vec::new();
            encode(&v, wider, &mut bytes);
            let tree = mp::parse(&bytes).expect("parses");
            prop_assert_eq!(value_of(&tree), v);
            // The leaves are the tokens, the exact ones named: the end
            // of each container is in the sentence, with no bytes.
            let mut leaves = 0;
            mp::leaves(&tree, &mut |_| leaves += 1);
            prop_assert_eq!(leaves, mp::token::lex(&bytes).expect("lexes").kinds.len());
        }

        #[test]
        fn damage_is_an_error_where_the_runtime_grammar_refuses(
            v in value(),
            wider in 0u8..3,
            hits in proptest::collection::vec((any::<prop::sample::Index>(), any::<u8>(), 0u8..3), 1..4),
        ) {
            let g = grammar();
            let mut bytes = Vec::new();
            encode(&v, wider, &mut bytes);
            for (at, byte, how) in hits {
                if bytes.is_empty() {
                    break;
                }
                let at = at.index(bytes.len());
                match how {
                    0 => bytes[at] = byte,
                    1 => bytes.insert(at, byte),
                    _ => bytes.truncate(at),
                }
            }
            let by_macro = mp::parse(&bytes).ok().map(|tree| value_of(&tree));
            prop_assert_eq!(shown(&by_macro), shown(&read(msgpack(), &g, &bytes)));
            // What is skipped is what parses: the recognizer over the
            // same kinds, to the end of them.
            if let Ok(scan) = mp::token::lex(&bytes) {
                let mut kinds = parso::source::KindSlice { kinds: &scan.kinds, at: 0 };
                let skipped = mp::grammar::skip_value(&mut kinds, &mut Vec::new()).is_ok()
                    && kinds.at == scan.kinds.len();
                prop_assert_eq!(skipped, by_macro.is_some());
            }
        }
    }

    #[test]
    fn an_error_says_where_and_what_in_the_grammars_words() {
        let say = |bytes: &[u8]| mp::parse(bytes).unwrap_err().to_string();
        // Two values where one is the whole input.
        assert_eq!(say(&[0xc0, 0xc0]), "syntax error at byte 1: expected end of input, found `0xc0`");
        assert_eq!(say(&[]), "expected `value`, found end of input at byte 0");
        // The lexer's own: a string cut short, the reserved byte, an array owed an item.
        assert_eq!(
            say(&[0x92, 0xd9, 0x05, b'a']),
            "the input ends 4 bytes short of this token's length at byte 1"
        );
        assert_eq!(
            say(&[0x91, 0xc1]),
            "syntax error at byte 1: expected '\\x00'..='\\xc0' or '\\xc2'..='\\xff', found `\\xc1`"
        );
        assert_eq!(
            say(&[0x92, 0x01]),
            "the input ends 1 item short of this container's count at byte 0"
        );
    }

    #[test]
    fn a_tree_nested_two_hundred_thousand_deep_is_built_off_the_call_stack() {
        let depth = 200_000;
        let mut bytes = vec![0x91; depth];
        bytes.push(0xc0);
        let scan = mp::token::scanner();
        let tokens: Vec<_> = parso::counted::Cursor::new(scan, &bytes, usize::MAX)
            .collect::<Result<_, _>>()
            .expect("lexes");
        let spans: Vec<(u32, u32)> =
            tokens.iter().map(|s: &Spanned| (s.start as u32, (s.start + s.len) as u32)).collect();
        let kinds: Vec<u8> = tokens.iter().map(|s| s.kind as u8).collect();
        let tree = mp::parse_tokens(&bytes, &spans, &kinds).expect("parses");
        // Dropping it recurses; let it go.
        std::mem::forget(tree);
    }
}

/// A container that says its length in bytes, three ways, beside one
/// that counts its items and two strings: a byte of length, four
/// little-endian that count themselves, and a varint.
fn extents() -> &'static CountedLexer {
    static LEXER: LazyLock<CountedLexer> = LazyLock::new(|| {
        let form = |kind, header, then| Form { kind, header, then };
        let varint = |tag: u8| {
            Re::sym(tag).concat(Re::set(0x80..=0xFF).repeat(0, 9)).concat(Re::set(0x00..=0x7F))
        };
        CountedLexer::new(
            4,
            vec![
                form(0, fixed(0x01, 1), Then::Bytes(Count::field(1))),
                form(1, fixed(0x02, 1), Then::extent(Count::field(1))),
                form(1, fixed(0x03, 4), Then::extent(Count::little(4).plus(-4))),
                form(1, varint(0x06), Then::extent(Count::varint())),
                form(2, varint(0x04), Then::Bytes(Count::varint())),
                form(3, fixed(0x05, 1), Then::Items(Count::field(1))),
            ],
        )
        .unwrap()
    });
    &LEXER
}

fn extent_engine() -> &'static CountedEngine {
    static ENGINE: LazyLock<CountedEngine> = LazyLock::new(|| extents().compile().expect("fits"));
    &ENGINE
}

#[derive(Clone, Debug)]
enum Nested {
    Leaf(Vec<u8>),
    Var(Vec<u8>),
    /// By which of the three forms, if what is in it fits a byte.
    Node(u8, Vec<Nested>),
    List(Vec<Nested>),
}

fn put_varint(mut n: usize, out: &mut Vec<u8>) {
    while n >= 0x80 {
        out.push(n as u8 | 0x80);
        n >>= 7;
    }
    out.push(n as u8);
}

/// Writes `nested` and says the tokens it is: kind, start and length.
fn nest(nested: &Nested, out: &mut Vec<u8>, tokens: &mut Vec<(usize, usize, usize)>) {
    let start = out.len();
    let inside = |items: &[Nested]| {
        let (mut bytes, mut tokens) = (Vec::new(), Vec::new());
        for item in items {
            nest(item, &mut bytes, &mut tokens);
        }
        (bytes, tokens)
    };
    match nested {
        Nested::Leaf(bytes) => {
            out.extend([0x01, bytes.len() as u8]);
            out.extend(bytes);
            tokens.push((0, start, 2 + bytes.len()));
        }
        Nested::Var(bytes) => {
            out.push(0x04);
            put_varint(bytes.len(), out);
            out.extend(bytes);
            tokens.push((2, start, out.len() - start));
        }
        Nested::Node(form, items) => {
            let (bytes, within) = inside(items);
            match form {
                0 if bytes.len() < 256 => out.extend([0x02, bytes.len() as u8]),
                1 => {
                    out.push(0x03);
                    out.extend((bytes.len() as u32 + 4).to_le_bytes());
                }
                _ => {
                    out.push(0x06);
                    put_varint(bytes.len(), out);
                }
            }
            let header = out.len() - start;
            tokens.push((1, start, header));
            tokens.extend(within.iter().map(|&(kind, at, len)| (kind, at + start + header, len)));
            out.extend(bytes);
            tokens.push((4, out.len(), 0));
        }
        Nested::List(items) => {
            let (bytes, within) = inside(items);
            out.extend([0x05, items.len() as u8]);
            tokens.push((3, start, 2));
            tokens.extend(within.iter().map(|&(kind, at, len)| (kind, at + start + 2, len)));
            out.extend(bytes);
            tokens.push((4, out.len(), 0));
        }
    }
}

fn nested() -> impl Strategy<Value = Nested> {
    let bytes = || proptest::collection::vec(any::<u8>(), 0..6);
    let leaf = prop_oneof![
        bytes().prop_map(Nested::Leaf),
        bytes().prop_map(Nested::Var),
        proptest::collection::vec(any::<u8>(), 120..140).prop_map(Nested::Var),
    ];
    leaf.prop_recursive(5, 40, 4, |inner| {
        prop_oneof![
            (0u8..3, proptest::collection::vec(inner.clone(), 0..4)).prop_map(|(form, items)| Nested::Node(form, items)),
            proptest::collection::vec(inner, 0..4).prop_map(Nested::List),
        ]
    })
}

// The same forms as `lexer!` says them. A varint is no fixed number of
// bytes, so no first byte settles a header and the scanner is the
// headers' automaton, written out as tables.
#[cfg(feature = "macros")]
parso::lexer! {
    pub bytes Nest {
        Leaf = 0x01 bytes(u8);
        Node = 0x02 extent(u8) | 0x03 extent(u32le - 4) | 0x06 extent(varint);
        Var  = 0x04 bytes(varint);
        List = 0x05 items(u8);
        end Close;
    }
}

/// The tables against the derivatives on these forms, in full but for
/// which bytes a header could have gone on with; and what `lexer!`
/// emits against both, in full against the tables.
fn extent_engines_agree(bytes: &[u8]) -> Result<(), TestCaseError> {
    let by_table = extent_engine().lex(bytes);
    #[cfg(feature = "macros")]
    {
        let emitted = nest::lex(bytes).map(|lexed| {
            let spans = lexed.spans.iter().zip(&lexed.kinds);
            spans.map(|(&(start, end), &kind)| (usize::from(kind), start as usize, (end - start) as usize)).collect::<Vec<_>>()
        });
        let tabled = by_table.clone().map(|spans| spans.iter().map(|s| (s.kind, s.start, s.len)).collect::<Vec<_>>());
        prop_assert_eq!(emitted, tabled);
        static WRITTEN: LazyLock<CountedLexer> = LazyLock::new(nest::lexer);
        prop_assert_eq!(WRITTEN.lex(bytes).map_err(|e| e.offset()), by_table.clone().map_err(|e| e.offset()));
    }
    match (by_table, extents().lex(bytes)) {
        (Err(CountedError::Stuck(by_table)), Err(CountedError::Stuck(by_derivative))) => {
            prop_assert_eq!(by_table.offset, by_derivative.offset)
        }
        (by_table, by_derivative) => prop_assert_eq!(by_table, by_derivative),
    }
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(cases()))]

    #[test]
    fn a_container_of_bytes_closes_where_they_stop(
        top in proptest::collection::vec(nested(), 0..3),
        hits in proptest::collection::vec((any::<prop::sample::Index>(), any::<u8>(), 0u8..3), 0..4),
    ) {
        let (mut bytes, mut tokens) = (Vec::new(), Vec::new());
        for item in &top {
            nest(item, &mut bytes, &mut tokens);
        }
        let lexed: Vec<(usize, usize, usize)> =
            extents().lex(&bytes).unwrap().iter().map(|s| (s.kind, s.start, s.len)).collect();
        prop_assert_eq!(&lexed, &tokens);
        extent_engines_agree(&bytes)?;
        // Printed back from its tokens, the ends no bytes.
        let texts: Vec<(usize, Vec<u8>)> =
            tokens.iter().map(|&(kind, start, len)| (kind, bytes[start..start + len].to_vec())).collect();
        prop_assert_eq!(extents().print(&texts), Some(bytes.clone()));
        for (at, byte, how) in hits {
            if bytes.is_empty() {
                break;
            }
            let at = at.index(bytes.len());
            match how {
                0 => bytes[at] = byte,
                1 => bytes.insert(at, byte),
                _ => bytes.truncate(at),
            }
            extent_engines_agree(&bytes)?;
        }
    }

    #[test]
    fn any_bytes_lex_alike_where_containers_say_their_bytes(
        bytes in proptest::collection::vec(prop_oneof![0u8..8, any::<u8>()], 0..48),
    ) {
        extent_engines_agree(&bytes)?;
    }
}

#[test]
fn what_a_container_of_bytes_cannot_hold_is_refused_where_it_stands() {
    let lexed = |bytes: &[u8]| -> Result<Vec<(usize, usize, usize)>, CountedError> {
        let by_derivative = extents().lex(bytes);
        extent_engines_agree(bytes).unwrap();
        Ok(by_derivative?.iter().map(|s| (s.kind, s.start, s.len)).collect())
    };
    // Two leaves in four bytes, one after; a container of nothing; the
    // four-byte form, whose length counts itself.
    assert_eq!(
        lexed(&[0x02, 4, 0x01, 0, 0x01, 0, 0x01, 0]).unwrap(),
        [(1, 0, 2), (0, 2, 2), (0, 4, 2), (4, 6, 0), (0, 6, 2)]
    );
    assert_eq!(lexed(&[0x02, 0, 0x02, 0]).unwrap(), [(1, 0, 2), (4, 2, 0), (1, 2, 2), (4, 4, 0)]);
    assert_eq!(lexed(&[0x03, 6, 0, 0, 0, 0x01, 0]).unwrap(), [(1, 0, 5), (0, 5, 2), (4, 7, 0)]);
    // One inside a counted one is one item of it, and a counted one inside
    // one of bytes is closed by its count.
    assert_eq!(
        lexed(&[0x05, 2, 0x02, 2, 0x01, 0, 0x01, 0]).unwrap(),
        [(3, 0, 2), (1, 2, 2), (0, 4, 2), (4, 6, 0), (0, 6, 2), (4, 8, 0)]
    );
    assert_eq!(
        lexed(&[0x02, 4, 0x05, 1, 0x01, 0]).unwrap(),
        [(1, 0, 2), (3, 2, 2), (0, 4, 2), (4, 6, 0), (4, 6, 0)]
    );

    // A token that runs past its container: by its bytes, by a header cut short.
    assert_eq!(lexed(&[0x02, 3, 0x01, 2, 7, 7]), Err(CountedError::Overrun { offset: 2 }));
    assert_eq!(lexed(&[0x02, 1, 0x01, 0]), Err(CountedError::Overrun { offset: 2 }));
    assert_eq!(lexed(&[0x02, 2, 0x02, 1, 0x01]), Err(CountedError::Overrun { offset: 2 }));
    // A byte that starts nothing is that, in a container or out.
    assert!(matches!(lexed(&[0x02, 1, 0xEE]), Err(CountedError::Stuck(LexError { offset: 2, .. }))));
    // A counted container still owed an item where the one around it stops.
    assert_eq!(lexed(&[0x02, 4, 0x05, 2, 0x01, 0, 0x01, 0]), Err(CountedError::Overrun { offset: 2 }));
    // More bytes than the input has: the input's fault and said so.
    assert_eq!(lexed(&[0x02, 3, 0x01, 0]), Err(CountedError::TruncatedBytes { offset: 0, missing: 1 }));
    assert_eq!(
        extents().lex(&[0x02, 3, 0x01, 0]).unwrap_err().to_string(),
        "syntax error at byte 0: the input ends 1 byte short of this token's length"
    );
    // A length that counts its own four bytes and says fewer.
    assert_eq!(lexed(&[0x03, 3, 0, 0, 0]), Err(CountedError::TooShort { offset: 0 }));
    assert_eq!(
        extents().lex(&[0x03, 3, 0, 0, 0]).unwrap_err().to_string(),
        "syntax error at byte 0: says a length less than the bytes that say it"
    );
    // A varint of ten bytes says more than any input holds.
    let mut huge = vec![0x06];
    huge.extend([0xFF; 9]);
    huge.push(0x01);
    assert!(matches!(lexed(&huge), Err(CountedError::TruncatedBytes { offset: 0, .. })));
    // Nesting has the limit it has for counted containers.
    let mut deep = Vec::new();
    for _ in 0..600 {
        let mut around = vec![0x06];
        put_varint(deep.len(), &mut around);
        around.extend(deep);
        deep = around;
    }
    let Err(CountedError::TooDeep { offset, .. }) = extents().lex(&deep) else { panic!("600 deep was lexed") };
    assert_eq!(extents().lex(&deep[offset..]).unwrap().len(), 2 * (600 - 512));

    // A field wider than eight bytes, and a varint a header need not end.
    let counted = |header, count| CountedLexer::new(1, vec![Form { kind: 0, header, then: Then::Bytes(count) }]);
    assert_eq!(counted(fixed(7, 9), Count::little(9)).unwrap_err(), CountedCtorError::FieldOutsideHeader(0));
    assert_eq!(counted(fixed(7, 1), Count::varint()).unwrap_err(), CountedCtorError::FieldOutsideHeader(0));
    assert!(counted(fixed(7, 3), Count::little(3)).is_ok());
}

/// A document that is a length and then its elements, the length under
/// no tag: the top form, which stands outside every container where the
/// other forms stand inside one.
#[cfg(feature = "macros")]
mod topped {
    use super::*;

    parso::lexer! {
        pub bytes Docs {
            top Doc = extent(u32le - 4);
            Int  = 0x10 [^0x00]* 0x00 any{4};
            Str  = 0x02 [^0x00]* 0x00 bytes(u32le);
            Sub  = 0x03 [^0x00]* 0x00 extent(u32le - 4);
            Stop = 0x00;
            end Close;
        }
    }

    type Lexed = Result<Vec<(usize, usize, usize)>, CountedError>;

    /// By the tables `lexer!` wrote, held to the engine in full and to
    /// the derivatives in everything but which bytes a header was owed.
    fn lexed(bytes: &[u8]) -> Lexed {
        let emitted: Result<Vec<Spanned>, CountedError> = docs::cursor(bytes).collect();
        static WRITTEN: LazyLock<CountedLexer> = LazyLock::new(docs::lexer);
        static ENGINE: LazyLock<CountedEngine> = LazyLock::new(|| WRITTEN.compile().unwrap());
        let engine = &*ENGINE;
        assert_eq!(emitted, engine.lex(bytes), "{bytes:?}");
        match (&emitted, WRITTEN.lex(bytes)) {
            (Err(CountedError::Stuck(a)), Err(CountedError::Stuck(b))) => assert_eq!(a.offset, b.offset),
            (a, b) => assert_eq!(a, &b, "{bytes:?}"),
        }
        Ok(emitted?.iter().map(|s| (s.kind, s.start, s.len)).collect())
    }

    fn doc(elements: &[u8]) -> Vec<u8> {
        let mut out = (elements.len() as u32 + 5).to_le_bytes().to_vec();
        out.extend(elements);
        out.push(0);
        out
    }

    #[test]
    fn a_top_form_stands_outside_every_container_and_the_forms_inside() {
        // {a: 1, b: {c: "hi"}}, and after it {}.
        let inner = doc(b"\x02c\x00\x03\x00\x00\x00hi\x00");
        let mut elements = b"\x10a\x00\x01\x00\x00\x00\x03b\x00".to_vec();
        elements.extend(&inner);
        let mut bytes = doc(&elements);
        let first = bytes.len();
        bytes.extend(doc(b""));
        assert_eq!(
            lexed(&bytes).unwrap(),
            [
                (0, 0, 4),
                (1, 4, 7),
                (3, 11, 7),
                (2, 18, 10),
                (4, 28, 1),
                (5, 29, 0),
                (4, 29, 1),
                (5, 30, 0),
                (0, first, 4),
                (4, first + 4, 1),
                (5, first + 5, 0),
            ]
        );
        assert_eq!(lexed(b"").unwrap(), []);
        assert_eq!(std::mem::size_of_val(docs::scanner()), 0);

        // An element where a document is owed is read as a length, one no input holds.
        assert!(matches!(lexed(b"\x10a\x00\x01\x00\x00\x00"), Err(CountedError::TruncatedBytes { offset: 0, .. })));
        // A length that says fewer than its own four bytes, and one cut short.
        assert_eq!(lexed(&[3, 0, 0, 0]), Err(CountedError::TooShort { offset: 0 }));
        assert!(matches!(lexed(&[5, 0]), Err(CountedError::Stuck(LexError { offset: 0, .. }))));
        assert_eq!(lexed(&[9, 0, 0, 0, 0]), Err(CountedError::TruncatedBytes { offset: 0, missing: 4 }));
        // Bytes after a document that are no document.
        let mut after = doc(b"");
        after.extend([1, 2]);
        assert!(matches!(lexed(&after), Err(CountedError::Stuck(LexError { offset: 5, .. }))));
        // An element that runs past the document it is in.
        let mut over = doc(b"\x10a\x00\x01\x00");
        over.extend(doc(b""));
        assert_eq!(lexed(&over), Err(CountedError::Overrun { offset: 4 }));

        // A top form is a container of bytes, and a prefix code by itself.
        let untopped = || {
            let forms = docs::lexer().forms().to_vec();
            CountedLexer::new(5, forms).unwrap()
        };
        let top = |header, then| untopped().with_top(Form { kind: 0, header, then }).unwrap_err();
        assert_eq!(top(fixed(9, 1), Then::Bytes(Count::field(1))), CountedCtorError::TopIsNoContainer);
        assert_eq!(top(Re::any().plus(), Then::extent(Count::little(1))), CountedCtorError::NotPrefixFree(4, 4));
    }

    proptest! {
        #![proptest_config(ProptestConfig::with_cases(cases()))]

        #[test]
        fn under_a_top_form_any_bytes_lex_alike(
            bytes in proptest::collection::vec(prop_oneof![0u8..6, Just(0x10), any::<u8>()], 0..40),
        ) {
            let _ = lexed(&bytes);
        }
    }
}

/// Two lexers of the same headers: in one a container says its bytes,
/// in the other it is a string of them, which whoever pulls the tokens
/// enters and, where they end, leaves. `Cursor::enter` is held to the
/// first.
fn entered_and_said() -> &'static (CountedLexer, CountedLexer) {
    static LEXERS: LazyLock<(CountedLexer, CountedLexer)> = LazyLock::new(|| {
        let varint = |tag: u8| {
            Re::sym(tag).concat(Re::set(0x80..=0xFF).repeat(0, 9)).concat(Re::set(0x00..=0x7F))
        };
        let lexer = |container: fn(Count) -> Then| {
            let form = |kind, header, then| Form { kind, header, then };
            CountedLexer::new(
                3,
                vec![
                    form(0, fixed(0x01, 1), Then::Bytes(Count::field(1))),
                    form(1, fixed(0x02, 1), container(Count::field(1))),
                    form(1, varint(0x06), container(Count::varint())),
                    form(2, Re::sym(0x07), Then::Plain),
                ],
            )
            .unwrap()
        };
        (lexer(Then::Bytes), lexer(Then::extent))
    });
    &LEXERS
}

/// Kinds and starts, and the error if one stopped them.
type Pulled = (Vec<(usize, usize)>, Option<CountedError>);

fn entering(bytes: &[u8], depth: usize) -> Pulled {
    let (strings, _) = entered_and_said();
    let mut cursor = parso::counted::Cursor::new(strings, bytes, depth);
    let mut tokens = Vec::new();
    loop {
        match cursor.next_token() {
            Ok(Some(token)) => {
                tokens.push((token.kind, token.start));
                if token.kind == 1 {
                    if let Err(deep) = cursor.enter() {
                        return (tokens, Some(deep));
                    }
                }
            }
            // The end of bytes entered, where the other lexer hands out an end.
            Ok(None) if cursor.leave() => tokens.push((3, cursor.pos())),
            Ok(None) => return (tokens, None),
            Err(e) => return (tokens, Some(e)),
        }
    }
}

fn said(bytes: &[u8], depth: usize) -> Pulled {
    let (_, containers) = entered_and_said();
    let mut cursor = parso::counted::Cursor::new(containers, bytes, depth);
    let mut tokens = Vec::new();
    loop {
        match cursor.next_token() {
            Ok(Some(token)) => tokens.push((token.kind, token.start)),
            Ok(None) => return (tokens, None),
            Err(e) => return (tokens, Some(e)),
        }
    }
}

#[test]
fn a_string_entered_is_the_container_it_would_be_said_as() {
    let both = |bytes: &[u8]| {
        let entered = entering(bytes, 512);
        assert_eq!(entered, said(bytes, 512), "{bytes:02x?}");
        entered
    };
    // A leaf and a mark in five bytes, a mark after; nothing in one; one in one.
    assert_eq!(both(&[0x02, 4, 0x01, 1, 9, 0x07, 0x07]), (vec![(1, 0), (0, 2), (2, 5), (3, 6), (2, 6)], None));
    assert_eq!(both(&[0x02, 0, 0x07]), (vec![(1, 0), (3, 2), (2, 2)], None));
    assert_eq!(both(&[0x06, 3, 0x02, 1, 0x07]), (vec![(1, 0), (1, 2), (2, 4), (3, 5), (3, 5)], None));
    // What is in it runs past it, by its bytes and by a header cut short.
    assert_eq!(both(&[0x02, 3, 0x01, 2, 7, 7]).1, Some(CountedError::Overrun { offset: 2 }));
    assert_eq!(both(&[0x02, 1, 0x01, 0]).1, Some(CountedError::Overrun { offset: 2 }));
    assert!(matches!(both(&[0x02, 1, 0xEE]).1, Some(CountedError::Stuck(LexError { offset: 2, .. }))));
    assert_eq!(both(&[0x02, 3, 0x07]).1, Some(CountedError::TruncatedBytes { offset: 0, missing: 2 }));
    // Nesting is the cursor's to limit either way.
    let mut deep = Vec::new();
    for left in (0..20u8).rev() {
        deep.extend([0x02, 2 * left]);
    }
    assert_eq!(both(&deep).1, None);
    // The string was a token before it was one container too many.
    assert_eq!(entering(&deep, 7).1, Some(CountedError::TooDeep { offset: 14, limit: 7 }));
    assert_eq!(said(&deep, 7).1, Some(CountedError::TooDeep { offset: 14, limit: 7 }));
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(cases()))]

    #[test]
    fn any_bytes_entered_are_what_they_are_said_as(
        bytes in proptest::collection::vec(prop_oneof![0u8..8, any::<u8>()], 0..48),
    ) {
        prop_assert_eq!(entering(&bytes, 512), said(&bytes, 512));
    }
}
