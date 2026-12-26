//! The editor: what an edit makes, held to `toml_edit` making the same
//! edit (the two documents read by the `toml` crate to the same values),
//! and the bytes it keeps, held to the text before it.

use parso_toml::{Editor, Overlay, Source};
use std::collections::BTreeMap;

fn edited(text: &str, f: impl FnOnce(&mut Editor) -> Result<(), parso_toml::Error>) -> String {
    let mut doc = Editor::parse(text).unwrap();
    f(&mut doc).unwrap();
    doc.into_string()
}

#[test]
fn a_value_set_keeps_its_line() {
    let text = "a = 1 # one\n\n[server] # the server\nport = 80   # http\n  host = 'x'\n";
    assert_eq!(
        edited(text, |d| d.set("server.port", &8080)),
        "a = 1 # one\n\n[server] # the server\nport = 8080   # http\n  host = 'x'\n"
    );
    assert_eq!(edited(text, |d| d.set("a", "two\n")), "a = \"two\\n\" # one\n\n[server] # the server\nport = 80   # http\n  host = 'x'\n");
    // A value of many lines is written over whole.
    let text = "list = [\n  1, # one\n  2,\n]\nnext = 0\n";
    assert_eq!(edited(text, |d| d.set("list", &vec![3, 4])), "list = [3, 4]\nnext = 0\n");
    // In an inline table, and through quoted keys.
    let text = "point = { x = 1, \"y.z\" = 2 }\n";
    assert_eq!(edited(text, |d| d.set("point.\"y.z\"", &5)), "point = { x = 1, \"y.z\" = 5 }\n");
    assert_eq!(edited(text, |d| d.set("point.x", &0.5)), "point = { x = 0.5, \"y.z\" = 2 }\n");
    // A dotted key.
    assert_eq!(edited("a.b.c = 1\n", |d| d.set("a.b.c", &true)), "a.b.c = true\n");
}

#[test]
fn a_key_that_is_not_there_is_put_in() {
    // After the table's last key.
    let text = "[server]\nport = 80\n\n# logs\n[log]\nlevel = 'info'";
    assert_eq!(
        edited(text, |d| d.set("server.host", "h")),
        "[server]\nport = 80\nhost = \"h\"\n\n# logs\n[log]\nlevel = 'info'"
    );
    // At the end of a document with no newline there.
    assert_eq!(edited(text, |d| d.set("log.file", "f")), "[server]\nport = 80\n\n# logs\n[log]\nlevel = 'info'\nfile = \"f\"");
    // The document's own table, before its first header and the comment over it.
    assert_eq!(
        edited("# top\n\n# srv\n[server]\nport = 80\n", |d| d.set("name", "n")),
        "# top\n\nname = \"n\"\n\n# srv\n[server]\nport = 80\n"
    );
    assert_eq!(edited("x = 1\n[s]\n", |d| d.set("y", &2)), "x = 1\ny = 2\n[s]\n");
    // A table no header has made: a header of its own.
    assert_eq!(edited("x = 1\n", |d| d.set("db.pool.size", &4)), "x = 1\n\n[db.pool]\nsize = 4\n");
    assert_eq!(edited("", |d| d.set("db.url", "u")), "[db]\nurl = \"u\"\n");
    // A table a header passed through, `a` of `[a.b]`.
    assert_eq!(edited("[a.b]\nc = 1\n", |d| d.set("a.d", &2)), "[a.b]\nc = 1\n\n[a]\nd = 2\n");
    // Dotted keys: in the table they are in, under its header or at the top.
    assert_eq!(edited("[s]\nlimits.max = 3\n", |d| d.set("s.limits.min", &1)), "[s]\nlimits.max = 3\nlimits.min = 1\n");
    assert_eq!(edited("a.b.c = 1\n[t]\n", |d| d.set("a.b.d", &2)), "a.b.c = 1\na.b.d = 2\n[t]\n");
    // In an inline table, before its `}`.
    assert_eq!(edited("p = { x = 1 }\n", |d| d.set("p.y", &2)), "p = { x = 1, y = 2 }\n");
    assert_eq!(edited("p = {}\n", |d| d.set("p.y", &2)), "p = { y = 2 }\n");
    assert_eq!(edited("p = { } # none\n", |d| d.set("p.y", &2)), "p = { y = 2 } # none\n");
    // A table as a value is an inline one.
    let mut table = BTreeMap::new();
    table.insert("k", vec!["a", "b"]);
    assert_eq!(edited("", |d| d.set("t", &table)), "t = { k = [\"a\", \"b\"] }\n");
    // `insert` is `set` of what is not there.
    assert_eq!(edited("[s]\na = 1\n", |d| d.insert("s", "b", &2)), "[s]\na = 1\nb = 2\n");
    assert_eq!(edited("[s]\na = 1\n", |d| d.insert("", "top", &0)), "top = 0\n\n[s]\na = 1\n");
}

#[test]
fn what_is_taken_out() {
    let text = "a = 1\nb = 2 # two\nc = 3\n";
    assert_eq!(edited(text, |d| d.remove("b").map(|r| assert!(r))), "a = 1\nc = 3\n");
    assert_eq!(edited("a = 1\nb = 2", |d| d.remove("b").map(|r| assert!(r))), "a = 1\n");
    // In an inline table: the key, its value and a comma.
    let text = "p = { x = 1, y = 2, z = 3 }\n";
    assert_eq!(edited(text, |d| d.remove("p.x").map(drop)), "p = { y = 2, z = 3 }\n");
    assert_eq!(edited(text, |d| d.remove("p.y").map(drop)), "p = { x = 1, z = 3 }\n");
    assert_eq!(edited(text, |d| d.remove("p.z").map(drop)), "p = { x = 1, y = 2 }\n");
    assert_eq!(edited("p = { x = 1 }\n", |d| d.remove("p.x").map(drop)), "p = {  }\n");
    // A table, its header, its keys and the tables in it, wherever they stand.
    let text = "[a]\nx = 1\n\n[b]\ny = 2\n\n[a.c]\nz = 3\n[[a.d]]\n[e]\n";
    assert_eq!(edited(text, |d| d.remove("a").map(drop)), "[b]\ny = 2\n\n[e]\n");
    // Dotted keys of a table.
    assert_eq!(edited("s.a = 1\ns.b = 2\nt = 3\n", |d| d.remove("s").map(drop)), "t = 3\n");
    // Nothing there.
    let mut doc = Editor::parse("a = 1").unwrap();
    assert_eq!(doc.remove("b").unwrap(), false);
    assert_eq!(doc.remove("a.b").unwrap(), false);
    assert_eq!(doc.as_str(), "a = 1");
}

#[test]
fn what_an_edit_refuses() {
    let mut doc = Editor::parse("a = 1\n[t]\nk = 1\n[[arr]]\nn = 1\n").unwrap();
    let before = doc.clone();
    // A key inside what is no table.
    assert!(doc.set("a.b", &1).is_err());
    // A table by its header is no value.
    assert!(doc.set("t", &1).is_err());
    // An array of tables' tables are not named by a path.
    assert!(doc.set("arr.n", &2).is_err());
    assert!(doc.insert("t", "k", &2).is_err());
    assert!(doc.set("", &1).is_err());
    assert!(doc.set("a b", &1).is_err());
    assert!(doc.set("a.", &1).is_err());
    assert!(doc.set("x", &None::<u8>).is_err());
    // A key a later header defines: the edit is read again and refused.
    let mut doc2 = Editor::parse("x = 1\n[s.t]\nk = 1\n").unwrap();
    assert!(doc2.set("s.t", &1).is_err());
    assert_eq!(doc, before);
    assert!(Editor::parse("a = ").is_err());
}

#[test]
fn a_value_says_where_it_stands() {
    let doc = Editor::parse("[s]\nport = 80 # x\np = { x = [1, 2] }\n").unwrap();
    assert_eq!(doc.span("s.port").unwrap(), Some(11..13));
    assert_eq!(doc.span("s.p").unwrap(), Some(22..36));
    assert_eq!(doc.span("s.p.x").unwrap(), Some(28..34));
    assert_eq!(doc.span("s").unwrap(), None);
}

#[test]
fn the_environment_over_a_file() {
    let file = "name = 'svc'\n[server]\nport = 80\n";
    let env = [
        ("APP_SERVER__PORT", "8080"),
        ("APP_SERVER__HOST", "0.0.0.0"),
        ("APP_DEBUG", "true"),
        ("APP_LOG__LEVEL", "\"warn\""),
        ("OTHER", "x"),
    ];
    let c = Overlay::new(file).unwrap().env("APP_", env).unwrap();
    assert_eq!(c.source("server.port").unwrap(), Some(Source::Env { var: "APP_SERVER__PORT".into() }));
    assert_eq!(c.source("name").unwrap(), Some(Source::File { span: 7..12, line: 1, column: 8 }));
    assert_eq!(c.source("log.level").unwrap(), Some(Source::Env { var: "APP_LOG__LEVEL".into() }));
    assert_eq!(
        c.as_str(),
        "name = 'svc'\ndebug = true\n[server]\nport = 8080\nhost = \"0.0.0.0\"\n\n[log]\nlevel = \"warn\"\n"
    );
    let doc = parso_toml::Document::parse(c.as_str()).unwrap();
    let parso_toml::Value::Table(t) = doc.read::<parso_toml::Value>().unwrap() else { panic!() };
    assert_eq!(t.len(), 4);
    // A variable that names a table is an error that names it.
    let e = Overlay::new(file).unwrap().env("APP_", [("APP_SERVER", "1")]).unwrap_err();
    assert!(e.to_string().contains("APP_SERVER"), "{e}");
}

// --- held to toml_edit -------------------------------------------------

/// A value of the `toml` crate as text with its tables' keys in order,
/// for two documents to be compared whatever order they have them in.
fn canon(v: &toml::Value) -> String {
    match v {
        toml::Value::Table(t) => {
            let sorted: BTreeMap<_, _> = t.iter().map(|(k, v)| (k.clone(), canon(v))).collect();
            format!("{sorted:?}")
        }
        toml::Value::Array(items) => format!("{:?}", items.iter().map(canon).collect::<Vec<_>>()),
        other => format!("{other:?}"),
    }
}

fn read_canon(text: &str) -> Result<String, String> {
    toml::from_str::<toml::Value>(text).map(|v| canon(&v)).map_err(|e| e.to_string())
}

/// A key as a path writes it.
fn part(k: &str) -> String {
    match !k.is_empty() && k.bytes().all(|b| b.is_ascii_alphanumeric() || b == b'_' || b == b'-') {
        true => k.to_string(),
        false => {
            let mut out = String::from('"');
            for c in k.chars() {
                match c {
                    '"' | '\\' => {
                        out.push('\\');
                        out.push(c);
                    }
                    c if c.is_ascii_control() => out.push_str(&format!("\\u{:04X}", c as u32)),
                    c => out.push(c),
                }
            }
            out.push('"');
            out
        }
    }
}

/// The paths of `toml_edit`'s document: its values outside arrays, and
/// its tables outside arrays of them.
fn paths(t: &dyn toml_edit::TableLike, at: &[String], values: &mut Vec<Vec<String>>, tables: &mut Vec<Vec<String>>) {
    for (k, item) in t.iter() {
        let p: Vec<String> = at.iter().cloned().chain([k.to_string()]).collect();
        match item {
            toml_edit::Item::Table(inner) => {
                tables.push(p.clone());
                paths(inner, &p, values, tables);
            }
            toml_edit::Item::Value(toml_edit::Value::InlineTable(inner)) => {
                // A table its dotted keys make is none to set, as one by a header.
                if !inner.is_dotted() {
                    values.push(p.clone());
                }
                tables.push(p.clone());
                paths(inner, &p, values, tables);
            }
            toml_edit::Item::Value(_) => values.push(p),
            _ => {}
        }
    }
}

fn theirs_at<'d>(doc: &'d mut toml_edit::DocumentMut, path: &[String]) -> &'d mut toml_edit::Item {
    let mut item = doc.as_item_mut();
    for k in path {
        item = item.get_mut(k.as_str()).expect("the path is the document's");
    }
    item
}

/// The bytes `after` has that `before` has not, as one range of each: what
/// an edit wrote over.
fn changed(before: &str, after: &str) -> (std::ops::Range<usize>, std::ops::Range<usize>) {
    let (b, a) = (before.as_bytes(), after.as_bytes());
    let head = b.iter().zip(a).take_while(|(x, y)| x == y).count();
    let tail = b[head..].iter().rev().zip(a[head..].iter().rev()).take_while(|(x, y)| x == y).count();
    (head..b.len() - tail, head..a.len() - tail)
}

#[derive(Default, Debug)]
struct Tally {
    docs: usize,
    round_trips: usize,
    sets: usize,
    sets_same_bytes: usize,
    removes: usize,
    inserts: usize,
    differ: Vec<String>,
}

fn hold(name: &str, text: &str, tally: &mut Tally) {
    let Ok(theirs) = text.parse::<toml_edit::DocumentMut>() else { return };
    let Ok(ours) = Editor::parse(text) else { return };
    tally.docs += 1;
    // Untouched, a document is written back as it was.
    assert_eq!(ours.as_str(), text);
    tally.round_trips += usize::from(theirs.to_string() == text);
    let (mut values, mut tables) = (Vec::new(), Vec::new());
    paths(theirs.as_table(), &[], &mut values, &mut tables);
    let said = |p: &[String]| p.iter().map(|k| part(k)).collect::<Vec<_>>().join(".");
    for path in &values {
        let key = said(path);
        // Set.
        let mut o = ours.clone();
        let span = o.span(&key).unwrap();
        let mut t = theirs.clone();
        *theirs_at(&mut t, path) = toml_edit::value(12345);
        match (o.set(&key, &12345), span) {
            (Ok(()), Some(span)) => {
                tally.sets += 1;
                let want = format!("{}12345{}", &text[..span.start], &text[span.end..]);
                if o.as_str() != want {
                    tally.differ.push(format!("{name}: set {key} wrote outside its value"));
                }
                if read_canon(o.as_str()) != read_canon(&t.to_string()) {
                    tally.differ.push(format!("{name}: set {key}:\n{}\n--- toml_edit\n{}", o.as_str(), t));
                }
                tally.sets_same_bytes += usize::from(o.as_str() == t.to_string());
            }
            (r, span) => tally.differ.push(format!("{name}: set {key} {r:?} at {span:?}")),
        }
        // Remove.
        let mut o = ours.clone();
        let mut t = theirs.clone();
        let (parent, last) = path.split_at(path.len() - 1);
        theirs_at(&mut t, parent).as_table_like_mut().unwrap().remove(&last[0]);
        match o.remove(&key) {
            Ok(true) => {
                tally.removes += 1;
                if read_canon(o.as_str()) != read_canon(&t.to_string()) {
                    tally.differ.push(format!("{name}: remove {key}:\n{}\n--- toml_edit\n{}", o.as_str(), t));
                }
                // One piece of the text taken out and nothing written.
                let (_, put) = changed(text, o.as_str());
                if !put.is_empty() {
                    tally.differ.push(format!("{name}: remove {key} wrote"));
                }
            }
            r => tally.differ.push(format!("{name}: remove {key} {r:?}")),
        }
    }
    for path in tables.iter().chain([&Vec::new()]) {
        let key = said(path);
        let mut o = ours.clone();
        let mut t = theirs.clone();
        let Some(table) = theirs_at(&mut t, path).as_table_like_mut() else { continue };
        if table.contains_key("zz_new") {
            continue;
        }
        table.insert("zz_new", toml_edit::value(7));
        match o.insert(&key, "zz_new", &7) {
            Ok(()) => {
                tally.inserts += 1;
                if read_canon(o.as_str()) != read_canon(&t.to_string()) {
                    tally.differ.push(format!("{name}: insert into {key:?}:\n{}\n--- toml_edit\n{}", o.as_str(), t));
                }
                // What was there is there still, in its order: what changed
                // is one place written into.
                let (cut, _) = changed(text, o.as_str());
                if !cut.is_empty() {
                    tally.differ.push(format!("{name}: insert into {key:?} wrote over"));
                }
            }
            Err(e) => tally.differ.push(format!("{name}: insert into {key:?}: {e}")),
        }
    }
}

const CONFIGS: &[&str] = &[
    "# A service\nname = \"svc\" # its name\nversion = '1.2'\n\n[server]\nhost = \"localhost\"\nport = 8080 # http\nlimits = { conns = 100, \"per-ip\" = 4 }\n\n# where logs go\n[log]\nlevel = \"info\"\nfile.path = \"/var/log/svc\"\nfile.rotate = true\n\n[[bin]]\nname = \"a\"\n",
    "a.b.c = 1\na.b.d = [1, 2,\n  3]\n[x.y]\nz = { p = { q = 1 } }\n",
    "[package]\nname = \"parso\"\nedition = \"2024\"\n\n[dependencies]\nserde = { version = \"1\", features = [\"derive\"] }\nproptest = \"1\"\n\n[profile.release]\ndebug = 1\n",
    "",
    "# only a comment",
    "k = 'v'",
];

#[test]
fn edits_are_what_toml_edit_makes() {
    let mut tally = Tally::default();
    for (n, text) in CONFIGS.iter().enumerate() {
        hold(&format!("config {n}"), text, &mut tally);
    }
    let version: Vec<_> = toml_test_data::version("1.1.0").collect();
    for case in toml_test_data::valid().filter(|case| version.contains(&case.name())) {
        let Ok(text) = std::str::from_utf8(case.fixture()) else { continue };
        hold(&case.name().display().to_string(), text, &mut tally);
    }
    println!(
        "{} documents ({} written back by toml_edit as they were), {} sets ({} to toml_edit's bytes), {} removes, {} inserts",
        tally.docs, tally.round_trips, tally.sets, tally.sets_same_bytes, tally.removes, tally.inserts
    );
    assert!(tally.differ.is_empty(), "{} differ:\n{}", tally.differ.len(), tally.differ.iter().take(12).cloned().collect::<Vec<_>>().join("\n\n"));
}
