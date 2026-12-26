//! A value as deep as the default lets one be, on a small thread.

use parso_test_support::{holds, small};

/// The default's depth on a thread of 2 MiB, in a debug build too: a
/// test run in one says the default holds there.
#[test]
fn a_value_at_the_default_depth_holds_on_a_small_thread() {
    let depth = parso_json::Limits::DEFAULT.depth;
    assert!(holds(2 << 20, move || {
        let doc = format!("{}{}", "[".repeat(depth), "]".repeat(depth));
        let v: parso_json::Value = parso_json::read(&doc).unwrap();
        assert_eq!(parso_json::write(&v).unwrap(), doc);
        let _ = format!("{v:?}");
        let w = v.clone();
        assert!(v == w);
        drop((v, w));
    }));
}

/// A type that holds itself.
#[derive(Debug, PartialEq, parso_json::ReadJson, parso_json::WriteJson)]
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
        let limit = <parso_json::Json as parso_json::Format>::LIMITS.depth;
        let nested = |depth: usize| (1..depth).fold(N { next: None, v: 1 }, |n, _| N { next: Some(Box::new(n)), v: 1 });
        let at = nested(limit);
        let written = parso_json::write(&at).unwrap();
        assert_eq!(parso_json::read::<N>(&written).unwrap(), at);
        for depth in [limit + 1, 100_000] {
            let n = nested(depth);
            let e = parso_json::write(&n).unwrap_err();
            assert!(matches!(e.kind(), parso_json::ErrorKind::Limit { limit: l, .. } if *l == limit), "{e}");
            // Its drop is the derived one, which recurses: Rust's own.
            std::mem::forget(n);
        }
    });
}

#[test]
fn a_value_built_past_the_depth_is_refused_by_the_write() {
    small(|| {
        let limit = <parso_json::Json as parso_json::Format>::LIMITS.depth;
        let nested = |depth: usize| (0..depth).fold(parso_json::Value::Null, |v, _| parso_json::Value::Array(vec![v]));
        let at = nested(limit);
        let written = parso_json::write(&at).unwrap();
        assert_eq!(parso_json::read::<parso_json::Value>(&written).unwrap(), at);
        for depth in [limit + 1, 100_000] {
            let v = nested(depth);
            let e = parso_json::write(&v).unwrap_err();
            assert!(matches!(e.kind(), parso_json::ErrorKind::Limit { what: "nesting", limit: l } if *l == limit), "{e}");
            std::mem::forget(v);
        }
    });
}

#[derive(Debug, PartialEq, parso_json::ReadJson, parso_json::WriteJson)]
struct A {
    b: Option<Box<B>>,
}

#[derive(Debug, PartialEq, parso_json::ReadJson, parso_json::WriteJson)]
struct B {
    a: Option<Box<A>>,
}

#[test]
fn mutually_recursive_types_built_past_the_depth_are_refused_by_the_write() {
    small(|| {
        let limit = <parso_json::Json as parso_json::Format>::LIMITS.depth;
        let mut a = A { b: None };
        for _ in 0..50_000 {
            let b = B { a: Some(Box::new(a)) };
            a = A { b: Some(Box::new(b)) };
        }
        let e = parso_json::write(&a).unwrap_err();
        assert!(matches!(e.kind(), parso_json::ErrorKind::Limit { what: "nesting", limit: l } if *l == limit), "{e}");
        std::mem::forget(a);
    });
}
