//! A value as deep as the default lets one be, on a small thread.

/// Read, written, formatted, compared, cloned and dropped on a thread of
/// `stack` bytes; whether it held. A stack it overflows aborts the test.
fn holds(depth: usize, stack: usize) -> bool {
    std::thread::Builder::new()
        .stack_size(stack)
        .spawn(move || {
            let mut doc = vec![0x91u8; depth - 1];
            doc.push(0x90);
            let v: parso_msgpack::Value = parso_msgpack::read(&doc).unwrap();
            assert_eq!(parso_msgpack::write(&v).unwrap(), doc);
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
    assert!(holds(parso_msgpack::Limits::COUNTED.depth, 2 << 20));
}

/// `run` on a thread of 1 MiB.
fn small(run: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new().stack_size(1 << 20).spawn(run).unwrap().join().unwrap();
}

/// A value built by hand one past the depth the reader reads, or
/// 100,000 deep, is refused by the write, on a thread of 1 MiB; one at
/// the depth is written. A deeper one took the stack down before.
#[test]
fn a_value_built_past_the_depth_is_refused_by_the_write() {
    small(|| {
        let limit = parso_msgpack::Limits::COUNTED.depth;
        let nested = |depth: usize| (0..depth).fold(parso_msgpack::Value::Nil, |v, _| parso_msgpack::Value::Map(vec![(parso_msgpack::Value::Nil, v)]));
        assert!(parso_msgpack::write(&nested(limit)).is_ok());
        for depth in [limit + 1, 100_000] {
            let v = nested(depth);
            let e = parso_msgpack::write(&v).unwrap_err();
            assert!(matches!(e.kind(), parso_msgpack::ErrorKind::Limit { limit: l, .. } if *l == limit), "{e}");
            // Its drop recurses as deep, which is not this test's.
            std::mem::forget(v);
        }
    });
}


/// A type that holds itself.
#[derive(Debug, PartialEq, parso_msgpack::ReadMsgpack, parso_msgpack::WriteMsgpack)]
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
        let limit = parso_msgpack::Limits::COUNTED.depth;
        let nested = |depth: usize| (1..depth).fold(N { next: None, v: 1 }, |n, _| N { next: Some(Box::new(n)), v: 1 });
        let at = nested(limit);
        let written = parso_msgpack::write(&at).unwrap();
        assert_eq!(parso_msgpack::read::<N>(&written).unwrap(), at);
        for depth in [limit + 1, 100_000] {
            let n = nested(depth);
            let e = parso_msgpack::write(&n).unwrap_err();
            assert!(matches!(e.kind(), parso_msgpack::ErrorKind::Limit { limit: l, .. } if *l == limit), "{e}");
            // Its drop is the derived one, which recurses: Rust's own.
            std::mem::forget(n);
        }
    });
}
