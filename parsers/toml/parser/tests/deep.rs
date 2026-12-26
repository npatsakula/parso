//! A value as deep as the default lets one be, on a small thread.

use parso_test_support::{holds, small};

/// The default's depth on a thread of 2 MiB, in a debug build too: a
/// test run in one says the default holds there.
#[test]
fn a_value_at_the_default_depth_holds_on_a_small_thread() {
    let depth = parso_toml::Limits::DEFAULT.depth;
    assert!(holds(2 << 20, move || {
        let doc = format!("a = {}1{}", "[".repeat(depth - 1), "]".repeat(depth - 1));
        let d = parso_toml::Document::parse(&doc).unwrap();
        let v: parso_toml::Value = d.get("a").unwrap();
        let _ = parso_toml::write(&std::collections::BTreeMap::from([("a", v.clone())])).unwrap();
        let _ = format!("{v:?}");
        let w = v.clone();
        assert!(v == w);
        drop((v, w));
    }));
}

/// A value built by hand one past the depth the reader reads, or
/// 100,000 deep, is refused by the write, on a thread of 1 MiB; one at
/// the depth is written. A deeper one took the stack down before.
#[test]
fn a_value_built_past_the_depth_is_refused_by_the_write() {
    small(|| {
        let limit = parso_toml::Limits::DEFAULT.depth;
        let nested = |depth: usize| (0..depth).fold(parso_toml::Value::Integer(1), |v, _| parso_toml::Value::Table(vec![("a".into(), v)]));
        assert!(parso_toml::write(&nested(limit)).is_ok());
        for depth in [limit + 1, 100_000] {
            let v = nested(depth);
            let e = parso_toml::write(&v).unwrap_err();
            assert!(matches!(e.kind(), parso_toml::ErrorKind::Limit { limit: l, .. } if *l == limit), "{e}");
            // Its drop recurses as deep, which is not this test's.
            std::mem::forget(v);
        }
    });
}

/// A type that holds itself.
#[derive(Debug, PartialEq, parso_toml::ReadToml, parso_toml::WriteToml)]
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
        let limit = parso_toml::Limits::DEFAULT.depth;
        let nested = |depth: usize| (1..depth).fold(N { next: None, v: 1 }, |n, _| N { next: Some(Box::new(n)), v: 1 });
        let at = nested(limit);
        let written = parso_toml::write(&at).unwrap();
        assert_eq!(parso_toml::read::<N>(&written).unwrap(), at);
        for depth in [limit + 1, 100_000] {
            let n = nested(depth);
            let e = parso_toml::write(&n).unwrap_err();
            assert!(matches!(e.kind(), parso_toml::ErrorKind::Limit { limit: l, .. } if *l == limit), "{e}");
            // Its drop is the derived one, which recurses: Rust's own.
            std::mem::forget(n);
        }
    });
}

#[test]
fn array_of_tables_header_enforces_depth_limit() {
    let limit = parso_toml::Limits::DEFAULT.depth;
    // Nested `[[a]]`, `[[a.a]]`, ... makes each prefix hit `PathStep::ArrayLast`.
    let doc: String = (1..=limit / 2 + 1)
        .map(|k| format!("[[{}]]\n", vec!["a"; k].join(".")))
        .collect();
    let err = parso_toml::Document::parse(&doc).unwrap_err();
    assert!(matches!(err.kind(), parso_toml::ErrorKind::Limit { what: "nesting", .. }), "{err}");
}
