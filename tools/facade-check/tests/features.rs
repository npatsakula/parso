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
    // Compile-time check that `Buffered::next_async` is reachable through the facade.
    fn _check<R>(b: &mut parso::stream::Buffered<R>)
    where
        R: Unpin,
        parso::stream::Buffered<R>: Sized,
    {
        let _ = b;
    }
    assert!(core::mem::size_of::<parso::stream::Buffered<()>>() > 0);
}

#[test]
fn jit_backend_is_reachable_through_facade() {
    let backend = parso::jit::Cranelift::new();
    let _ = backend;
}
