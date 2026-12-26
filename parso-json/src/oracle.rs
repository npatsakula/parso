//! The read tier's oracle (bench shape, off the facade): the hand
//! reader the derived tiers race against — still ahead; see
//! BENCHMARKS.md. Hidden from docs; the differential pins and the
//! bench live on it.

// The oracle names kinds for itself and asks the grammar nothing: it is
// what the grammar's readers are compared with.
use crate::jsontoken as k;
const K_STRING: usize = k::K_Str as usize;
const K_NUMBER: usize = k::K_Num as usize;
const K_LBRACE: usize = k::K_LBrace as usize;
const K_RBRACE: usize = k::K_RBrace as usize;
const K_LBRACKET: usize = k::K_LBracket as usize;
const K_RBRACKET: usize = k::K_RBracket as usize;
const K_COMMA: usize = k::K_Comma as usize;
const K_COLON: usize = k::K_Colon as usize;
const K_TRUE: usize = k::K_True as usize;
const K_FALSE: usize = k::K_False as usize;
const K_NULL: usize = k::K_Null as usize;
use crate::{scan_structural, unescape, Error, Result};
/// The bench document's record, as a plain public type.
#[derive(Debug, Clone, PartialEq)]
pub struct Entry {
    pub id: u64,
    pub name: String,
    pub tags: Vec<String>,
    pub active: bool,
    pub score: f64,
}

/// Reads `[Entry, …]` straight off the structural index. The same
/// error format as the streaming path; unknown fields are skipped
/// (the derive default), duplicates last-wins, missing fields error.
pub fn read_entries(input: &str) -> Result<Vec<Entry>> {
    let b = input.as_bytes();
    let structural = scan_structural(input).map_err(Error::from_lex)?;
    let index = structural.spans;
    // Past the last token: a kind that matches nothing, so every
    // expect-path errors with the end-of-input offset.
    const K_EOF: usize = 200;
    let kind = |p: usize| {
        structural.kinds.get(p).map_or(K_EOF, |&k| k as usize)
    };
    let err = |p: usize, what: &str| {
        let offset = index
            .get(p)
            .map(|&(s, _)| s as usize)
            .unwrap_or(b.len());
        Error::syntax(offset, what)
    };
    let mut p = 0usize;
    // '['
    if kind(p) != K_LBRACKET {
        return Err(err(p, "expected '['"));
    }
    p += 1;
    let mut out: Vec<Entry> = Vec::with_capacity(64);
    if kind(p) == K_RBRACKET {
        p += 1;
    } else {
        loop {
            out.push(read_entry(b, &index, &mut p, &kind, &err)?);
            match kind(p) {
                K_COMMA => p += 1,
                K_RBRACKET => {
                    p += 1;
                    break;
                }
                _ => return Err(err(p, "expected ',' or ']'")),
            }
        }
    }
    if p != index.len() {
        return Err(err(p, "trailing characters"));
    }
    Ok(out)
}

#[allow(clippy::too_many_arguments)]
fn read_entry(
    b: &[u8],
    index: &[(u32, u32)],
    p: &mut usize,
    kind: &impl Fn(usize) -> usize,
    err: &impl Fn(usize, &str) -> Error,
) -> Result<Entry> {
    if kind(*p) != K_LBRACE {
        return Err(err(*p, "expected '{'"));
    }
    *p += 1;
    let mut id = None;
    let mut name = None;
    let mut tags = None;
    let mut active = None;
    let mut score = None;
    if kind(*p) == K_RBRACE {
        *p += 1;
    } else {
        loop {
            if kind(*p) != K_STRING {
                return Err(err(*p, "expected a string key"));
            }
            let (ks, ke) = index[*p];
            let (ks, ke) = (ks as usize, ke as usize);
            *p += 1;
            if kind(*p) != K_COLON {
                return Err(err(*p, "expected ':'"));
            }
            *p += 1;
            // Dispatch on (first content byte, quoted length).
            match (b[ks + 1], ke - ks) {
                (b'i', 4) if &b[ks..ke] == b"\"id\"" => {
                    if id.is_some() {
                        return Err(Error::custom("duplicate field `id`"));
                    }
                    id = Some(read_u64(b, index, p, kind, err)?);
                }
                (b'n', 6) if &b[ks..ke] == b"\"name\"" => {
                    if name.is_some() {
                        return Err(Error::custom("duplicate field `name`"));
                    }
                    name = Some(read_string(b, index, p, kind, err)?);
                }
                (b't', 6) if &b[ks..ke] == b"\"tags\"" => {
                    if tags.is_some() {
                        return Err(Error::custom("duplicate field `tags`"));
                    }
                    tags = Some(read_tags(b, index, p, kind, err)?);
                }
                (b'a', 8) if &b[ks..ke] == b"\"active\"" => {
                    if active.is_some() {
                        return Err(Error::custom("duplicate field `active`"));
                    }
                    active = Some(match kind(*p) {
                        K_TRUE => {
                            *p += 1;
                            true
                        }
                        K_FALSE => {
                            *p += 1;
                            false
                        }
                        _ => return Err(err(*p, "expected a boolean")),
                    });
                }
                (b's', 7) if &b[ks..ke] == b"\"score\"" => {
                    if kind(*p) != K_NUMBER {
                        return Err(err(*p, "expected a number"));
                    }
                    let (vs, ve) = index[*p];
                    *p += 1;
                    if score.is_some() {
                        return Err(Error::custom("duplicate field `score`"));
                    }
                    score = Some(
                        std::str::from_utf8(&b[vs as usize..ve as usize])
                            .ok()
                            .and_then(|t| t.parse::<f64>().ok())
                            .ok_or_else(|| {
                                Error::custom("invalid number")
                            })?,
                    );
                }
                _ => skip_value(index, p, kind, err)?,
            }
            match kind(*p) {
                K_COMMA => *p += 1,
                K_RBRACE => {
                    *p += 1;
                    break;
                }
                _ => return Err(err(*p, "expected ',' or '}'")),
            }
        }
    }
    Ok(Entry {
        id: id.ok_or_else(|| Error::custom("missing field `id`"))?,
        name: name.ok_or_else(|| Error::custom("missing field `name`"))?,
        tags: tags.ok_or_else(|| Error::custom("missing field `tags`"))?,
        active: active
            .ok_or_else(|| Error::custom("missing field `active`"))?,
        score: score
            .ok_or_else(|| Error::custom("missing field `score`"))?,
    })
}

fn read_u64(
    b: &[u8],
    index: &[(u32, u32)],
    p: &mut usize,
    kind: &impl Fn(usize) -> usize,
    err: &impl Fn(usize, &str) -> Error,
) -> Result<u64> {
    if kind(*p) != K_NUMBER {
        return Err(err(*p, "expected a number"));
    }
    let (vs, ve) = index[*p];
    *p += 1;
    let span = &b[vs as usize..ve as usize];
    // Fast path: short digit runs parse in place.
    if !span.starts_with(b"-") && span.len() <= 18 {
        let mut acc: u64 = 0;
        for &d in span {
            acc = acc * 10 + (d - b'0') as u64;
        }
        return Ok(acc);
    }
    std::str::from_utf8(span)
        .ok()
        .and_then(|t| t.parse().ok())
        .ok_or_else(|| Error::custom("invalid number"))
}

fn read_string(
    b: &[u8],
    index: &[(u32, u32)],
    p: &mut usize,
    kind: &impl Fn(usize) -> usize,
    err: &impl Fn(usize, &str) -> Error,
) -> Result<String> {
    if kind(*p) != K_STRING {
        return Err(err(*p, "expected a string"));
    }
    let (vs, ve) = index[*p];
    *p += 1;
    let body = &b[vs as usize + 1..ve as usize - 1];
    if !body.contains(&b'\\') {
        // Escape-free: one allocation, no copy through Cow.
        return Ok(unsafe_from_utf8(body));
    }
    let text = std::str::from_utf8(body)
        .map_err(|_| Error::custom("invalid utf-8 in string"))?;
    Ok(unescape(text)?.into_owned())
}

/// Escape-free JSON string bodies are valid UTF-8 (every multi-byte
/// sequence survives; escapes are the only non-ASCII-introduced
/// hazards and there are none here).
fn unsafe_from_utf8(bytes: &[u8]) -> String {
    std::string::String::from_utf8_lossy(bytes).into_owned()
}

fn read_tags(
    b: &[u8],
    index: &[(u32, u32)],
    p: &mut usize,
    kind: &impl Fn(usize) -> usize,
    err: &impl Fn(usize, &str) -> Error,
) -> Result<Vec<String>> {
    if kind(*p) != K_LBRACKET {
        return Err(err(*p, "expected '['"));
    }
    *p += 1;
    let mut out = Vec::new();
    if kind(*p) == K_RBRACKET {
        *p += 1;
        return Ok(out);
    }
    loop {
        out.push(read_string(b, index, p, kind, err)?);
        match kind(*p) {
            K_COMMA => *p += 1,
            K_RBRACKET => {
                *p += 1;
                break;
            }
            _ => return Err(err(*p, "expected ',' or ']'")),
        }
    }
    Ok(out)
}

/// Skips one value of any shape — the index makes this a token walk
/// with depth counting, no re-scanning.
fn skip_value(
    index: &[(u32, u32)],
    p: &mut usize,
    kind: &impl Fn(usize) -> usize,
    err: &impl Fn(usize, &str) -> Error,
) -> Result<()> {
    match kind(*p) {
        K_LBRACKET | K_LBRACE => {
            let mut depth = 0usize;
            loop {
                match kind(*p) {
                    K_LBRACKET | K_LBRACE => depth += 1,
                    K_RBRACKET | K_RBRACE => {
                        depth -= 1;
                        if depth == 0 {
                            *p += 1;
                            return Ok(());
                        }
                    }
                    _ => {}
                }
                *p += 1;
                if *p >= index.len() {
                    return Err(err(*p, "unterminated container"));
                }
            }
        }
        K_STRING | K_NUMBER | K_TRUE | K_FALSE | K_NULL => {
            *p += 1;
            Ok(())
        }
        _ => return Err(err(*p, "expected a value")),
    }
}
