//! Profiling entry point: loops the typed parse over the bench document
//! so `cargo flamegraph --example profile --features serde --release`
//! attributes cycles without criterion in the way.
fn main() {
    use serde::Deserialize;

    #[derive(Deserialize)]
    #[allow(dead_code)] // the point is the parse, not the fields
    struct Entry {
        id: u64,
        name: String,
        tags: Vec<String>,
        active: bool,
        score: f64,
    }

    let mut doc = String::from("[");
    for i in 0..10_000 {
        if i > 0 {
            doc.push(',');
        }
        doc.push_str(&format!(
            r#"{{"id": {i}, "name": "user{i}", "tags": ["a{i}", "b", "c"], "active": true, "score": {i}.25}}"#
        ));
    }
    doc.push(']');

    let json = parso_json::Json::new().unwrap();
    for _ in 0..300 {
        let entries: Vec<Entry> = json.parse(&doc).unwrap();
        std::hint::black_box(entries.len());
    }
}
