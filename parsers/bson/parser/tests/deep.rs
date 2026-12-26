//! A value as deep as the default lets one be, on a small thread.

use parso_test_support::holds;

/// The default's depth on a thread of 2 MiB, in a debug build too: a
/// test run in one says the default holds there.
#[test]
fn a_value_at_the_default_depth_holds_on_a_small_thread() {
    let depth = <parso_bson::Bson as parso_bson::Format>::LIMITS.depth;
    assert!(holds(2 << 20, move || {
        let mut doc = vec![5u8, 0, 0, 0, 0];
        for _ in 1..depth {
            let len = (4 + 3 + doc.len() + 1) as u32;
            doc = [&len.to_le_bytes()[..], &[0x03, b'a', 0], &doc, &[0]].concat();
        }
        let v: parso_bson::Value = parso_bson::read(&doc).unwrap();
        assert_eq!(parso_bson::write(&v).unwrap(), doc);
        let _ = format!("{v:?}");
        let w = v.clone();
        assert!(v == w);
        drop((v, w));
    }));
}

/// `{"s": code_w_scope("", {"s": …})}` `n` deep, the innermost scope `{}`.
#[cfg(feature = "extjson")]
fn scoped(n: usize) -> Vec<u8> {
    let size = |k: usize| 5 + 17 * k;
    let mut out = Vec::with_capacity(size(n));
    for k in (1..=n).rev() {
        out.extend((size(k) as u32).to_le_bytes());
        out.extend([0x0F, b's', 0]);
        out.extend(((4 + 5 + size(k - 1)) as u32).to_le_bytes());
        out.extend(1u32.to_le_bytes());
        out.push(0);
    }
    out.extend(5u32.to_le_bytes());
    out.extend(std::iter::repeat_n(0, n + 1));
    out
}

/// A scope is read where it is met, its depth counted on from the
/// document around it: past the limit the Extended JSON is refused, not
/// a stack overflow.
#[cfg(feature = "extjson")]
#[test]
fn extended_json_counts_the_depth_through_scopes() {
    let text = |n: usize| {
        std::thread::Builder::new()
            .stack_size(1 << 20)
            .spawn(move || {
                let doc = scoped(n);
                let v: parso_bson::Value = parso_bson::read(&doc).unwrap();
                v.to_extjson_string(parso_bson::extjson::Mode::Relaxed)
            })
            .unwrap()
            .join()
            .expect("does not overflow")
    };
    let want = format!("{}{{}}{}", r#"{"s":{"$code":"","$scope":"#.repeat(100), "}}".repeat(100));
    assert_eq!(text(100).unwrap(), want);
    let error = text(2_000).expect_err("past the depth");
    assert!(matches!(error.kind(), parso_bson::ErrorKind::Limit { what: "nesting", .. }), "{error}");
}

#[derive(Debug, PartialEq, parso_bson::WriteBson)]
struct BsonNode {
    next: Option<Box<BsonNode>>,
}

#[test]
fn value_and_derived_write_past_depth_are_refused() {
    parso_test_support::small(|| {
        let limit = <parso_bson::Bson as parso_bson::Format>::LIMITS.depth;
        let nested_val = |depth: usize| {
            let mut v = parso_bson::Value::Document(vec![]);
            for _ in 1..depth {
                v = parso_bson::Value::Document(vec![(std::borrow::Cow::Borrowed("a"), v)]);
            }
            v
        };
        let nested_node = |depth: usize| {
            let mut n = BsonNode { next: None };
            for _ in 1..depth {
                n = BsonNode { next: Some(Box::new(n)) };
            }
            n
        };
        assert!(parso_bson::write(&nested_val(limit)).is_ok());
        assert!(parso_bson::write(&nested_node(limit)).is_ok());
        for depth in [limit + 1, 100_000] {
            let v = nested_val(depth);
            let e = parso_bson::write(&v).unwrap_err();
            assert!(matches!(e.kind(), parso_bson::ErrorKind::Limit { what: "nesting", limit: l } if *l == limit), "{e}");
            std::mem::forget(v);

            let n = nested_node(depth);
            let e = parso_bson::write(&n).unwrap_err();
            assert!(matches!(e.kind(), parso_bson::ErrorKind::Limit { what: "nesting", limit: l } if *l == limit), "{e}");
            std::mem::forget(n);
        }
    });
}
