//! The E1 ceiling probe for the reader merge (docs pending): a
//! THROWAWAY hand-fused scan+walk — one pass, no spans/kinds batch,
//! tokens in registers — measuring what the merge can possibly buy
//! against the current best (the lowered derive over the materialized
//! structural batch).
//!
//! Not shipped code; a measurement. The hardcoded byte sets below
//! would be grammar re-description if this were a library path — the
//! real rung lowers this shape from the facts/DSL instead.

use std::borrow::Cow;
use std::time::Instant;

#[derive(parso_json::ReadJson)]
struct Entry<'i> {
    id: u64,
    name: Cow<'i, str>,
    tags: Vec<Cow<'i, str>>,
    active: bool,
    score: f64,
}

fn big_doc(entries: usize) -> String {
    use std::fmt::Write;
    let mut out = String::from("[");
    for i in 0..entries {
        if i > 0 {
            out.push(',');
        }
        write!(
            &mut out,
            r#"{{"id": {i}, "name": "user{i}", "tags": ["a{i}", "b", "c"], "active": true, "score": {i}.25}}"#
        )
        .unwrap();
    }
    out.push(']');
    out
}

#[inline]
fn skip_ws(b: &[u8], mut i: usize) -> usize {
    while i < b.len() && matches!(b[i], b' ' | b'\t' | b'\n' | b'\r') {
        i += 1;
    }
    i
}

/// Scans a string token from `i` (at the open quote); returns
/// (end_index_after_close, content, escaped).
#[inline]
fn scan_string(b: &[u8], i: usize) -> (usize, Cow<'_, str>, bool) {
    let mut j = i + 1;
    let mut escaped = false;
    while j < b.len() {
        match b[j] {
            b'\\' => {
                escaped = true;
                j += 2;
            }
            b'"' => {
                let content = if escaped {
                    // probe: the bench doc has no escapes — this
                    // branch never runs; a real path would unescape
                    Cow::Owned(String::from_utf8_lossy(&b[i + 1..j]).into_owned())
                } else {
                    Cow::Borrowed(std::str::from_utf8(&b[i + 1..j]).unwrap())
                };
                return (j + 1, content, escaped);
            }
            _ => j += 1,
        }
    }
    unreachable!("probe doc is well-formed");
}

/// Scans a number token from `i`; returns (end_index, slice).
#[inline]
fn scan_number(b: &[u8], mut i: usize) -> (usize, &[u8]) {
    let start = i;
    if b[i] == b'-' {
        i += 1;
    }
    while i < b.len() && b[i].is_ascii_digit() {
        i += 1;
    }
    if i < b.len() && b[i] == b'.' {
        i += 1;
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
    }
    if i < b.len() && (b[i] | 0x20) == b'e' {
        i += 1;
        if i < b.len() && (b[i] == b'+' || b[i] == b'-') {
            i += 1;
        }
        while i < b.len() && b[i].is_ascii_digit() {
            i += 1;
        }
    }
    (i, &b[start..i])
}

fn fused(doc: &str) -> usize {
    let b = doc.as_bytes();
    let n = b.len();
    let mut i = skip_ws(b, 0);
    let mut count = 0usize;
    let mut id_sum = 0u64;
    debug_assert_eq!(b[i], b'[');
    i += 1;
    loop {
        i = skip_ws(b, i);
        if b[i] == b']' {
            break;
        }
        if b[i] == b',' {
            i += 1;
            continue;
        }
        // one entry object
        debug_assert_eq!(b[i], b'{');
        i += 1;
        let mut id = 0u64;
        let mut name = Cow::Borrowed("");
        let mut tags: Vec<Cow<'_, str>> = Vec::new();
        let mut active = false;
        let mut score = 0.0;
        loop {
            i = skip_ws(b, i);
            if b[i] == b'}' {
                i += 1;
                break;
            }
            if b[i] == b',' {
                i += 1;
                continue;
            }
            // key
            let (kend, key, _) = scan_string(b, i);
            i = skip_ws(b, kend);
            debug_assert_eq!(b[i], b':');
            i = skip_ws(b, i + 1);
            match key.as_bytes() {
                b"id" => {
                    let (end, s) = scan_number(b, i);
                    id = std::str::from_utf8(s).unwrap().parse().unwrap();
                    i = end;
                }
                b"name" => {
                    let (end, s, _) = scan_string(b, i);
                    name = s;
                    i = end;
                }
                b"tags" => {
                    debug_assert_eq!(b[i], b'[');
                    i = skip_ws(b, i + 1);
                    while b[i] != b']' {
                        if b[i] == b',' {
                            i += 1;
                            continue;
                        }
                        let (end, s, _) = scan_string(b, i);
                        tags.push(s);
                        i = skip_ws(b, end);
                    }
                    i += 1;
                }
                b"active" => {
                    if b[i] == b't' {
                        active = true;
                        i += 4;
                    } else {
                        i += 5;
                    }
                }
                b"score" => {
                    let (end, s) = scan_number(b, i);
                    score =
                        std::str::from_utf8(s).unwrap().parse().unwrap();
                    i = end;
                }
                _ => unreachable!("probe doc has fixed keys"),
            }
            let _ = (&name, &tags, active, score);
        }
        count += 1;
        id_sum += id;
    }
    let _ = (count, id_sum, n);
    count
}

fn main() {
    let doc = big_doc(6000);
    let n = doc.len();
    println!("doc: {n} bytes");

    // baseline: the current best — lowered derive over the batch
    let base = (0..30)
        .map(|_| {
            let t = Instant::now();
            let c =
                parso_json::read::<Vec<Entry>>(&doc).unwrap().len();
            let _ = c;
            t.elapsed()
        })
        .min()
        .unwrap();

    // fused: one pass, no batch (warm the icache once first)
    let _ = fused(&doc);
    let fused_t = (0..30)
        .map(|_| {
            let t = Instant::now();
            let c = fused(&doc);
            let _ = c;
            t.elapsed()
        })
        .min()
        .unwrap();

    let ms = |d: std::time::Duration| d.as_secs_f64() * 1e3;
    let mbps = |d: std::time::Duration| {
        n as f64 / d.as_secs_f64() / (1024.0 * 1024.0)
    };
    println!(
        "batch derive: {:.3} ms ({:.0} MiB/s)",
        ms(base),
        mbps(base)
    );
    println!(
        "fused probe: {:.3} ms ({:.0} MiB/s)  → ceiling {:.0}%",
        ms(fused_t),
        mbps(fused_t),
        (ms(base) / ms(fused_t) - 1.0) * 100.0
    );
}
