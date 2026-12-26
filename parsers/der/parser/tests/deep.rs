//! A value as deep as the default lets one be, and one built deeper.

use parso_der::{Format, Tag, Value};
use parso_test_support::small;
use std::borrow::Cow;

/// A value built by hand one past the depth the reader reads, or
/// 100,000 deep, is refused by the write, on a thread of 1 MiB; one at
/// the depth is written and read back. A deeper one took the stack down
/// before.
#[test]
fn a_value_built_past_the_depth_is_refused_by_the_write() {
    small(|| {
        let limit = parso_der::Der::LIMITS.depth;
        let nested = |depth: usize| (0..depth).fold(Value::Primitive(Tag::NULL, Cow::Borrowed(&[])), |v, _| Value::Constructed(Tag::SEQUENCE, vec![v]));
        let at = nested(limit);
        assert_eq!(parso_der::read::<Value>(&parso_der::write(&at).unwrap()).unwrap(), at);
        for depth in [limit + 1, 100_000] {
            let v = nested(depth);
            let e = parso_der::write(&v).unwrap_err();
            assert!(matches!(e.kind(), parso_der::ErrorKind::Limit { limit: l, .. } if *l == limit), "{e}");
            // Its drop recurses as deep, which is not this test's.
            std::mem::forget(v);
        }
    });
}

/// `depth` constructed values, one in the next.
fn chain(w: &mut parso_der::Writer, depth: usize) -> Result<(), parso_der::Error> {
    match depth {
        0 => Ok(()),
        _ => w.constructed(Tag::SEQUENCE, |w| chain(w, depth - 1)),
    }
}

/// A body that fails leaves the writer's depth as it was: the limit
/// still writes after a failure one level in. Before, the failed
/// body's level stayed counted, and the limit was one short of it.
#[test]
fn a_failed_constructed_leaves_the_depth_it_had() {
    small(|| {
        let limit = parso_der::Der::LIMITS.depth;
        let mut w = parso_der::Writer::new();
        assert!(w.constructed(Tag::SEQUENCE, |_| Err(parso_der::Error::custom("stop"))).is_err());
        chain(&mut w, limit).expect("the limit still writes after a failure");
    });
}

#[test]
fn nested_set_of_enforces_depth_limit() {
    use parso_der::SetOf;
    #[derive(parso_der::WriteDer)]
    enum Node {
        Leaf(u8),
        Set(SetOf<Node>),
    }
    small(|| {
        let limit = parso_der::Der::LIMITS.depth;
        let mut n = Node::Leaf(0);
        for _ in 0..=limit {
            n = Node::Set(SetOf(vec![n, Node::Leaf(1)]));
        }
        let e = parso_der::write(&n).unwrap_err();
        assert!(matches!(e.kind(), parso_der::ErrorKind::Limit { what: "nesting", limit: l } if *l == limit), "{e}");
        std::mem::forget(n);
    });
}
