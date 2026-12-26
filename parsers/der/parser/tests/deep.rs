//! A value as deep as the default lets one be, and one built deeper.

use parso_der::{Format, Tag, Value};
use std::borrow::Cow;

/// `run` on a thread of 1 MiB.
fn small(run: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new().stack_size(1 << 20).spawn(run).unwrap().join().unwrap();
}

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
