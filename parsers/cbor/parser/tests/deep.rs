//! A value as deep as the default lets one be, on a small thread.

use parso_test_support::{holds, small};

/// The default's depth on a thread of 2 MiB, in a debug build too: a
/// test run in one says the default holds there.
#[test]
fn a_value_at_the_default_depth_holds_on_a_small_thread() {
    let depth = parso_cbor::Limits::COUNTED.depth;
    assert!(holds(2 << 20, move || {
        let mut doc = vec![0x81u8; depth - 1];
        doc.push(0x80);
        let v: parso_cbor::Value = parso_cbor::read(&doc).unwrap();
        assert_eq!(parso_cbor::write(&v).unwrap(), doc);
        let _ = format!("{v:?}");
        let w = v.clone();
        assert!(v == w);
        drop((v, w));
    }));
}

/// A type that holds itself through an embedded item, tag 24.
#[derive(parso_cbor::ReadCbor, Debug)]
#[allow(dead_code)]
struct Emb {
    e: Option<parso_cbor::Embedded<Box<Emb>>>,
}

/// `{"e": 24(h'…')}` `n` deep, the innermost `{}`.
fn embedded(n: usize) -> Vec<u8> {
    let mut doc = vec![0xa0];
    for _ in 0..n {
        let mut outer = vec![0xa1, 0x61, b'e', 0xd8, 0x18, 0x5a];
        outer.extend((doc.len() as u32).to_be_bytes());
        outer.extend(doc);
        doc = outer;
    }
    doc
}

/// An embedded item is read under the depth left of the one around it,
/// not from a fresh count: past the limit it is refused, not a stack
/// overflow.
#[test]
fn an_embedded_item_counts_the_depth_around_it() {
    let read = |n: usize| {
        std::thread::Builder::new()
            .stack_size(1 << 20)
            .spawn(move || parso_cbor::read::<Emb>(&embedded(n)).map(drop))
            .unwrap()
            .join()
            .expect("does not overflow")
    };
    assert!(read(100).is_ok());
    let error = read(2_000).expect_err("past the depth");
    assert!(matches!(error.kind(), parso_cbor::ErrorKind::Limit { what: "nesting", .. }), "{error}");
    // 500 arrays wrapping tag(24) wrapping 500 arrays must be refused (total depth 1002 > 512).
    let mut inner = vec![0x80u8];
    for _ in 0..500 {
        let mut next = vec![0x81u8];
        next.extend_from_slice(&inner);
        inner = next;
    }
    let mut doc = vec![0xd8, 0x18, 0x5a];
    doc.extend((inner.len() as u32).to_be_bytes());
    doc.extend(inner);
    for _ in 0..500 {
        let mut next = vec![0x81u8];
        next.extend_from_slice(&doc);
        doc = next;
    }
    let bypass = std::thread::Builder::new()
        .stack_size(2 << 20)
        .spawn(move || parso_cbor::read::<parso_cbor::Value>(&doc).map(drop))
        .unwrap()
        .join()
        .expect("does not overflow");
    // Value does not enter tag 24, so test through Embedded<Value>.
    let mut inner = vec![0x80u8];
    for _ in 0..500 {
        let mut next = vec![0x81u8];
        next.extend_from_slice(&inner);
        inner = next;
    }
    let mut emb = vec![0xd8, 0x18, 0x5a];
    emb.extend((inner.len() as u32).to_be_bytes());
    emb.extend(inner);
    assert!(bypass.is_ok());
    let mut outer = emb;
    for _ in 0..500 {
        let mut next = vec![0x81u8];
        next.extend_from_slice(&outer);
        outer = next;
    }
    let mut cur = parso_cbor::Reader::new(&outer);
    for _ in 0..500 {
        let _ = cur.begin_array().unwrap();
    }
    let err = <parso_cbor::Embedded<parso_cbor::Value> as parso_cbor::Read<parso_cbor::Cbor>>::read(&mut cur).unwrap_err();
    assert!(matches!(err.kind(), parso_cbor::ErrorKind::Limit { what: "nesting", .. }), "{err}");
}

/// A value built by hand one past the depth the reader reads, or
/// 100,000 deep, is refused by the write, on a thread of 1 MiB; one at
/// the depth is written. A deeper one took the stack down before.
#[test]
fn a_value_built_past_the_depth_is_refused_by_the_write() {
    small(|| {
        let limit = parso_cbor::Limits::COUNTED.depth;
        let nested = |depth: usize| (0..depth).fold(parso_cbor::Value::Null, |v, _| parso_cbor::Value::Array(vec![v]));
        assert!(parso_cbor::write(&nested(limit)).is_ok());
        for depth in [limit + 1, 100_000] {
            let v = nested(depth);
            let e = parso_cbor::write(&v).unwrap_err();
            assert!(matches!(e.kind(), parso_cbor::ErrorKind::Limit { limit: l, .. } if *l == limit), "{e}");
            drop(v);
        }
    });
}

/// A type that holds itself.
#[derive(Debug, PartialEq, parso_cbor::ReadCbor, parso_cbor::WriteCbor)]
struct N {
    next: Option<Box<N>>,
    v: u8,
}

/// A type that holds itself, built by hand one past the depth the
/// reader reads, or 100,000 deep, is refused by its derived write on a
/// thread of 1 MiB; at the depth it is written and read back. A deeper
/// one took the stack down before.
#[test]
fn a_type_that_holds_itself_built_past_the_depth_is_refused_by_the_write() {
    small(|| {
        let limit = parso_cbor::Limits::COUNTED.depth;
        let nested = |depth: usize| (1..depth).fold(N { next: None, v: 1 }, |n, _| N { next: Some(Box::new(n)), v: 1 });
        let at = nested(limit);
        let written = parso_cbor::write(&at).unwrap();
        assert_eq!(parso_cbor::read::<N>(&written).unwrap(), at);
        for depth in [limit + 1, 100_000] {
            let n = nested(depth);
            let e = parso_cbor::write(&n).unwrap_err();
            assert!(matches!(e.kind(), parso_cbor::ErrorKind::Limit { limit: l, .. } if *l == limit), "{e}");
            // Its drop is the derived one, which recurses: Rust's own.
            std::mem::forget(n);
        }
    });
}
