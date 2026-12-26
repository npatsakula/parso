//! Smoke tests for optional facade features: `ariadne`, `miette`,
//! `bson-extjson`, `tokio`, and `jit`.

use parso::bson::{extjson::Mode, doc, Value};
use parso::diagnostic::{to_ariadne, to_miette};
use parso::Error;

#[test]
fn ariadne_and_miette_render_error() {
    let err = Error::syntax(1, "a number", "x");
    let _report = to_ariadne(&err, "input.json");
    let miette = to_miette(&err, "[x]", "input.json");
    assert!(miette.to_string().contains("expected a number"));
}

#[test]
fn bson_extjson_roundtrips_through_facade() {
    let d = doc! { "n": 42 };
    let text = d.to_extjson_string(Mode::Canonical).expect("extjson encodes");
    assert_eq!(text, r#"{"n":{"$numberInt":"42"}}"#);
    let back = Value::parse_extjson(&text).expect("extjson parses");
    assert_eq!(back, d);
}

#[test]
fn tokio_next_async_is_exported() {
    struct OneShot<'a> {
        bytes: &'a [u8],
        sent: bool,
    }
    impl tokio::io::AsyncRead for OneShot<'_> {
        fn poll_read(
            mut self: std::pin::Pin<&mut Self>,
            _cx: &mut std::task::Context<'_>,
            buf: &mut tokio::io::ReadBuf<'_>,
        ) -> std::task::Poll<std::io::Result<()>> {
            if !self.sent {
                buf.put_slice(self.bytes);
                self.sent = true;
            }
            std::task::Poll::Ready(Ok(()))
        }
    }
    let src = OneShot { bytes: b"\x01", sent: false };
    let mut b = parso::stream::Buffered::new(src);
    let fut = b.next_async(|data| match data.first() {
        Some(&v) => Ok(parso::stream::Prefix::Value(v, 1)),
        None => Ok(parso::stream::Prefix::Needed(1)),
    });
    let mut fut = std::pin::pin!(fut);
    let waker = std::task::Waker::noop();
    let mut cx = std::task::Context::from_waker(waker);
    match std::future::Future::poll(fut.as_mut(), &mut cx) {
        std::task::Poll::Ready(Ok(Some(1))) => {}
        other => panic!("unexpected next_async poll result: {other:?}"),
    }
}

#[test]
fn jit_backend_is_reachable_through_facade() {
    let backend = parso::jit::Cranelift::new();
    let _ = backend;
}
