//! The measuring ground for scan decisions. See `Cargo.toml`.

pub mod accel;
pub mod counters;
pub mod derived;
pub mod docs;
pub mod logs;
pub mod profile;
mod row;
pub use row::row;

use std::path::Path;

pub type Tokens = (Vec<(u32, u32)>, Vec<u8>);

/// One scanning entry point. `count` is what gets timed; `tokens` feeds the
/// profile.
pub struct Surface {
    pub name: &'static str,
    pub count: fn(&str) -> Option<usize>,
    pub tokens: fn(&str) -> Option<Tokens>,
}

pub fn surfaces(grammar: &str) -> Vec<Surface> {
    match grammar {
        "json" => vec![
            Surface {
                name: "structural",
                count: |t| parso_json::grammar::json::token::structural(t).ok().map(|s| s.spans.len()),
                tokens: |t| parso_json::grammar::json::token::structural(t).ok().map(|s| (s.spans, s.kinds)),
            },
            Surface {
                name: "lex",
                count: |t| parso_json::grammar::scan(t).ok().map(|s| s.len()),
                tokens: |t| parso_json::grammar::json::token::structural(t).ok().map(|s| (s.spans, s.kinds)),
            },
        ],
        "xml" => vec![
            Surface {
                name: "structural",
                count: |t| parso_xml::grammar::xml::token::structural(t).ok().map(|s| s.spans.len()),
                tokens: |t| parso_xml::grammar::xml::token::structural(t).ok().map(|s| (s.spans, s.kinds)),
            },
        ],
        other => panic!("no surfaces for grammar {other}"),
    }
}

pub struct Doc {
    pub grammar: String,
    pub name: String,
    pub text: String,
}

/// Every manifest document found under `dir` that is valid UTF-8. Skips
/// nothing silently: a missing or non-UTF-8 file is an error.
pub fn corpora(dir: &Path, manifest: &str) -> Vec<Doc> {
    manifest
        .lines()
        .filter(|l| !l.starts_with('#') && !l.is_empty())
        .map(|l| {
            let mut f = l.split_whitespace();
            let (grammar, name) = (f.next().unwrap(), f.next().unwrap());
            let path = dir.join(grammar).join(name);
            let text = std::fs::read_to_string(&path).unwrap_or_else(|e| {
                panic!("{}: {e}; run fetch-corpora.sh", path.display())
            });
            Doc { grammar: grammar.into(), name: name.into(), text }
        })
        .collect()
}

/// A JSON document as MessagePack, every object a map by its keys: what
/// `rmp-serde` writes for `serde_json`'s tree of it. The MessagePack corpus is
/// the JSON one through this, in memory.
pub fn msgpack_of(json: &str) -> Vec<u8> {
    let tree: serde_json::Value = serde_json::from_str(json).expect("a JSON document");
    rmp_serde::to_vec_named(&tree).expect("writes")
}

/// A JSON document as CBOR, every object a map by its keys: what `ciborium`
/// writes for `serde_json`'s tree of it, which is the format's shortest form.
pub fn cbor_of(json: &str) -> Vec<u8> {
    let tree: serde_json::Value = serde_json::from_str(json).expect("a JSON document");
    let mut out = Vec::new();
    ciborium::into_writer(&tree, &mut out).expect("writes");
    out
}

/// A JSON document that is an object as BSON, as the `bson` crate writes
/// `serde_json`'s tree of it: every whole number in 64 bits, that tree having
/// one width for them.
pub fn bson_of(json: &str) -> Vec<u8> {
    let tree: serde_json::Value = serde_json::from_str(json).expect("a JSON document");
    bson::serialize_to_vec(&tree).expect("an object writes as a document")
}

/// A JSON document that is an object as TOML, as the `toml` crate writes
/// `serde_json`'s tree of it, tables under headers. The format has no null:
/// an object's key that holds one is left out, as a field that is `None` is.
pub fn toml_of(json: &str) -> String {
    fn without_nulls(tree: &mut serde_json::Value) {
        match tree {
            serde_json::Value::Object(map) => {
                map.retain(|_, value| !value.is_null());
                map.values_mut().for_each(without_nulls);
            }
            serde_json::Value::Array(items) => {
                items.retain(|value| !value.is_null());
                items.iter_mut().for_each(without_nulls);
            }
            _ => {}
        }
    }
    let mut tree: serde_json::Value = serde_json::from_str(json).expect("a JSON document");
    without_nulls(&mut tree);
    toml::to_string(&tree).expect("an object writes as a document")
}

pub const MANIFEST: &str = include_str!("../corpora.txt");

pub fn median(mut v: Vec<f64>) -> f64 {
    v.sort_by(f64::total_cmp);
    v[v.len() / 2]
}

/// The text placed at `offset` bytes past a 4 KiB boundary, so input alignment
/// can be varied. The buffer owns the copy; the `&str` borrows it.
pub struct Placed {
    buf: Vec<u8>,
    start: usize,
    len: usize,
}

impl Placed {
    pub fn new(text: &str, offset: usize) -> Placed {
        let mut buf = vec![b' '; text.len() + 2 * 4096 + offset];
        let base = buf.as_ptr() as usize;
        let start = (4096 - base % 4096) % 4096 + offset;
        buf[start..start + text.len()].copy_from_slice(text.as_bytes());
        Placed { buf, start, len: text.len() }
    }

    pub fn text(&self) -> &str {
        std::str::from_utf8(&self.buf[self.start..self.start + self.len]).unwrap()
    }
}

/// Floats a relative 1e-9 apart count as equal: `serde_json` by default doesn't
/// round them exactly. Everything else has to match to the byte.
pub fn same_debug<T: std::fmt::Debug>(a: &T, b: &T) -> bool {
    fn tokens(s: String) -> Vec<String> {
        s.split_inclusive(|c: char| !(c.is_ascii_digit() || c == '.' || c == 'e' || c == '-')).map(str::to_string).collect()
    }
    let (x, y) = (tokens(format!("{a:?}")), tokens(format!("{b:?}")));
    x.len() == y.len() && x.iter().zip(&y).all(|(p, q)| {
        p == q || {
            let (u, v) = (p.trim_end_matches(|c: char| !c.is_ascii_digit()), q.trim_end_matches(|c: char| !c.is_ascii_digit()));
            matches!((u.parse::<f64>(), v.parse::<f64>()), (Ok(m), Ok(n)) if (m - n).abs() <= 1e-9 * m.abs().max(n.abs()))
        }
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn placement_keeps_the_text_at_the_asked_offset() {
        for off in [0, 1, 7, 63, 100] {
            let p = Placed::new("héllo", off);
            assert_eq!(p.text(), "héllo");
            assert_eq!(p.text().as_ptr() as usize % 4096, off);
        }
    }

    #[test]
    fn the_manifest_names_known_grammars() {
        for l in MANIFEST.lines().filter(|l| !l.starts_with('#')) {
            let f: Vec<&str> = l.split_whitespace().collect();
            assert_eq!(f.len(), 4, "{l}");
            assert_eq!(f[2].len(), 64, "{l}");
            assert!(!surfaces(f[0]).is_empty());
        }
    }
}
