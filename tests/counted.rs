//! MessagePack whole, through the counted lexer and an ordinary
//! grammar: lengths and counts are followed by the lexer, which closes
//! each container with an end token, and the grammar over those kinds
//! is LR(1) and decided by one token. Held to `rmpv` on generated
//! values in every width a count can be written in, and on damage.

use parso::cfg::{Ast, Grammar, Sym, Tok};
use parso::counted::{
    Count, CountedCtorError, CountedEngine, CountedError, CountedLexer, Form, Then,
};
use parso::lex::{LexError, Spanned};
use parso::nu::Certificate;
use parso::re::Re;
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
    assert_eq!(lexer.lex(&deep), Err(CountedError::TooDeep { offset: 512 }));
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
    assert_eq!(lexer.lex(&deep), Err(CountedError::TooDeep { offset: 512 }));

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
        match (msgpack::lexer().lex(bytes), msgpack().lex(bytes)) {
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

    // A lexer a first byte doesn't settle is the automaton, built once.
    parso::lexer! {
        bytes Pairs {
            Ab = b"ab";
            Ac = b"ac";
            Run = 0x00 bytes(u8);
        }
    }

    #[test]
    fn a_lexer_a_first_byte_does_not_settle_scans_by_automaton() {
        let _: &parso::counted::CountedEngine = pairs::scanner();
        let lexed = pairs::lex(b"abac\x00\x02abab").unwrap();
        assert_eq!(lexed.kinds, [pairs::K_Ab, pairs::K_Ac, pairs::K_Run, pairs::K_Ab]);
        assert_eq!(lexed.spans, [(0, 2), (2, 4), (4, 8), (8, 10)]);
        assert_eq!(pairs::lex(b"ad").unwrap_err().offset(), 0);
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

    use mp::{Pair, Value as Tree};

    fn scalar(mut token: &[u8]) -> Value {
        rmpv::decode::read_value(&mut token).expect("a token is a value")
    }

    fn value_of(tree: &Tree<'_>) -> Value {
        match tree {
            Tree::Nil => Value::Nil,
            Tree::False => Value::Boolean(false),
            Tree::True => Value::Boolean(true),
            Tree::Int(t) | Tree::Float(t) | Tree::Str(t) | Tree::Bin(t) | Tree::Ext(t) => scalar(t),
            Tree::Array(_, items) => Value::Array(items.iter().map(value_of).collect()),
            Tree::Map(_, pairs) => Value::Map(
                pairs.iter().map(|Pair::Pair(k, v)| (value_of(k), value_of(v))).collect(),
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
        assert_eq!(say(&[]), "syntax error at byte 0: expected Nil, False, True, Array, Bin, Ext, ..., found end of input");
        // The lexer's own: a string cut short, the reserved byte, an array owed an item.
        assert_eq!(
            say(&[0x92, 0xd9, 0x05, b'a']),
            "syntax error at byte 1: the input ends 4 bytes short of this token's length"
        );
        assert_eq!(
            say(&[0x91, 0xc1]),
            "syntax error at byte 1: expected '\\x00'..='\\xc0' or '\\xc2'..='\\xff', found `\\xc1`"
        );
        assert_eq!(
            say(&[0x92, 0x01]),
            "syntax error at byte 0: the input ends 1 items short of this container's count"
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
