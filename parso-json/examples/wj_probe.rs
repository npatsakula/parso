#[derive(parso_json::WriteJson, Clone, Debug)]
struct Round {
    id: u64,
    name: String,
    tags: Vec<String>,
    active: bool,
    score: f64,
    note: Option<String>,
    opt_list: Vec<Option<u8>>,
}
fn main() {
    let v = Round { id: 7, name: "a\"b\\c\nd".into(), tags: vec![], active: true, score: 1.5, note: Some("n".into()), opt_list: vec![] };
    let doc = parso_json::write(&v).unwrap();
    println!("{doc}");
}
