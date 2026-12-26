//! Elements as deep as the default lets them be, and deeper.

use parso_xml::{Any, Limits};

/// `run` on a thread of 1 MiB.
fn small(run: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new().stack_size(1 << 20).spawn(run).unwrap().join().unwrap();
}

/// Elements built by hand one past the depth the reader reads, or
/// 100,000 deep, the document element among them, are refused by the
/// write, on a thread of 1 MiB; at the depth they are written and read
/// back. Deeper took the stack down before.
#[test]
fn elements_built_past_the_depth_are_refused_by_the_write() {
    small(|| {
        let limit = Limits::DEFAULT.depth;
        // `depth` elements, the outermost the document element.
        let nested = |depth: usize| (0..depth).fold(Any::Text { text: "x".into(), at: 0 }, |v, _| Any::Element { name: "a".into(), at: 0, children: vec![v] });
        let text = parso_xml::write(&nested(limit), "r").unwrap();
        assert!(parso_xml::dom(&text).is_ok());
        assert!(parso_xml::dom(&format!("<a>{text}</a>")).is_err());
        for depth in [limit + 1, 100_000] {
            let v = nested(depth);
            let e = parso_xml::write(&v, "r").unwrap_err();
            assert!(matches!(e.kind(), parso_xml::ErrorKind::Limit { limit: l, .. } if *l == limit), "{e}");
            // Its drop recurses as deep, which is not this test's.
            std::mem::forget(v);
        }
    });
}

/// A start refused past the depth leaves the writer as it was: the
/// innermost element is still open and takes an attribute, and the
/// document closes. Before, the refusal closed the open tag and pushed
/// its frame, and the attribute had no start tag to go on.
#[test]
fn a_refused_start_leaves_the_writer_as_it_was() {
    small(|| {
        let limit = Limits::DEFAULT.depth;
        let mut w = parso_xml::Writer::new();
        for _ in 0..limit {
            w.start("a").unwrap();
        }
        assert!(w.start("a").is_err());
        w.attr("x", "1").expect("the innermost start tag is still open");
        for _ in 0..limit {
            w.end("a").unwrap();
        }
        let text = w.into_string();
        assert!(text.ends_with("</a>"), "{text}");
        assert!(text.contains("<a x=\"1\"/>"), "{text}");
    });
}
