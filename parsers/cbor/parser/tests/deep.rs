//! A value as deep as the default lets one be, on a small thread.

/// Read, written, formatted, compared, cloned and dropped on a thread of
/// `stack` bytes; whether it held. A stack it overflows aborts the test.
fn holds(depth: usize, stack: usize) -> bool {
    std::thread::Builder::new()
        .stack_size(stack)
        .spawn(move || {
            let mut doc = vec![0x81u8; depth - 1];
            doc.push(0x80);
            let v: parso_cbor::Value = parso_cbor::read(&doc).unwrap();
            assert_eq!(parso_cbor::write(&v).unwrap(), doc);
            let _ = format!("{v:?}");
            let w = v.clone();
            assert!(v == w);
            drop((v, w));
        })
        .unwrap()
        .join()
        .is_ok()
}

/// The default's depth on a thread of 2 MiB, in a debug build too: a
/// test run in one says the default holds there.
#[test]
fn a_value_at_the_default_depth_holds_on_a_small_thread() {
    assert!(holds(parso_cbor::Limits::COUNTED.depth, 2 << 20));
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
}
