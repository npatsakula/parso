//! Deterministic encoding, RFC 8949 §4.2.1 ("core deterministic encoding
//! requirements"): [`write_canonical`], [`canonical`] and
//! [`read_canonical`].
//!
//! The rules: every argument (an integer, a length, a count, a tag's
//! number) in the fewest bytes that hold it (§4.2.1, "preferred
//! serialization", §4.1); no string or container that says no length
//! (indefinite-length items "MUST NOT appear"); a float in the
//! narrowest of the three widths that holds its value exactly (§4.2.1,
//! "the shortest form that preserves the value"), a NaN's payload
//! included; and a map's keys sorted by the bytes of their own
//! deterministic encodings, bytewise (§4.2.1, "the bytewise
//! lexicographic order of their deterministic encodings"), no two
//! alike (§5.6: a map with a key twice is not valid). Not the
//! length-first order of RFC 7049 §3.9, which RFC 8949 keeps as §4.2.3
//! for the protocols that ask for it, and which differs from this one
//! where keys of two major types have encodings of two lengths:
//! `{24: …, -1: …}` is `24` first here, `-1` first there.
//!
//! [`write`](crate::write) already writes what it writes this way, but
//! for the order of the pairs of a map whose order is its own (a
//! `HashMap`'s; a `BTreeMap`'s, which is the keys' `Ord`; a
//! [`Value`](crate::Value)'s, as read) and for a [`Raw`](parso_format::Raw)'s
//! bytes, written as they stood; a derived struct writes its fields in
//! this order already, sorted when it is expanded, but where it
//! `flatten`s another or keeps the `rest`. [`write_canonical`] writes
//! the value and then makes the bytes deterministic: a separate entry,
//! so `write` costs what it cost.

use crate::grammar::cbor::grammar::Prod;
use crate::grammar::{argument, put};
use crate::read::{float, integer};
use crate::{Cbor, Error, ErrorKind, Read, Reader, Write};
use std::ops::Range;

/// Writes `value` in CBOR's core deterministic encoding, RFC 8949
/// §4.2.1: [`write`](crate::write), and then the bytes made
/// deterministic, as [`canonical`] makes them. An error where a map
/// has a key twice.
///
/// ```
/// use std::collections::HashMap;
///
/// let m = HashMap::from([("b", 1u8), ("aa", 2), ("c", 3)]);
/// // Keys by their encodings' bytes: `61 62` < `61 63` < `62 61 61`.
/// assert_eq!(parso_cbor::write_canonical(&m)?, b"\xa3\x61b\x01\x61c\x03\x62aa\x02");
/// # Ok::<(), parso_cbor::Error>(())
/// ```
pub fn write_canonical<T: Write<Cbor> + ?Sized>(value: &T) -> Result<Vec<u8>, Error> {
    let written = crate::write(value)?;
    canonical(&written)
}

/// The one CBOR item `input` holds, in the core deterministic encoding
/// (RFC 8949 §4.2.1): arguments in their fewest bytes, strings and
/// containers that say no length joined and counted, floats in the
/// narrowest width that holds them, the keys of every map sorted by
/// their encodings' bytes. An error where the input is not one item,
/// or where a map has a key twice (§5.6).
pub fn canonical(input: &[u8]) -> Result<Vec<u8>, Error> {
    let mut cur = Reader::new(input);
    let mut out = Vec::with_capacity(input.len());
    encode(&mut cur, &mut out)?;
    if !cur.is_done()? {
        return Err(cur.error_here("the end of the input", "more bytes"));
    }
    Ok(out)
}

/// One item from `cur`, deterministic, onto `out`.
fn encode(cur: &mut Reader<'_>, out: &mut Vec<u8>) -> Result<(), Error> {
    match cur.peek_value() {
        Some(Prod::tag) => {
            let number = cur.tag().expect("a tag is ahead");
            put::tag(out, number);
            return encode(cur, out);
        }
        Some(Prod::text | Prod::text_chunks) => return put::str(out, &cur.text()?),
        Some(Prod::bytes | Prod::bytes_chunks) => return put::bytes(out, &cur.bytes()?),
        Some(Prod::array | Prod::array_open) => {
            let mut left = cur.begin_array()?;
            if let Some(n) = left.count() {
                put::array(out, n)?;
                while cur.more(&mut left)? {
                    encode(cur, out)?;
                }
                return Ok(());
            }
            // The items where they go, their count put before them after.
            let (start, mut n) = (out.len(), 0);
            while cur.more(&mut left)? {
                encode(cur, out)?;
                n += 1;
            }
            return head(out, start, |h| put::array(h, n));
        }
        Some(Prod::map | Prod::map_open) => return encode_map(cur, out),
        _ => {}
    }
    let (prod, token) = cur.next_value("a value")?;
    if let Some(n) = integer(cur, &prod, token) {
        return put::integer(out, n);
    }
    if let Some(f) = float(cur, &prod, token) {
        put::f64(out, f);
        return Ok(());
    }
    match prod {
        Prod::simple => put::simple(out, argument(cur.lexer().bytes(token)) as u8),
        // `false`, `true`, `null`, `undefined`: one byte, as they stand.
        _ => {
            out.extend_from_slice(cur.lexer().bytes(token));
            Ok(())
        }
    }
}

/// The header `put` writes, put before what `out` holds from `start`:
/// the bytes after it move once.
fn head(out: &mut Vec<u8>, start: usize, put: impl FnOnce(&mut Vec<u8>) -> Result<(), Error>) -> Result<(), Error> {
    let mut header = Vec::with_capacity(9);
    put(&mut header)?;
    out.splice(start..start, header);
    Ok(())
}

/// A map's pairs, encoded where they go and put in the order of their
/// keys' bytes where they were not in it: the map in canonical order,
/// as most are, is not copied.
fn encode_map(cur: &mut Reader<'_>, out: &mut Vec<u8>) -> Result<(), Error> {
    let mut left = cur.begin_map()?;
    let counted = left.count();
    if let Some(n) = counted {
        put::map(out, n)?;
    }
    // The range of each pair's key, of its value, and where the key stood
    // in the input.
    let start = out.len();
    let mut pairs: Vec<(Range<usize>, Range<usize>, usize)> = Vec::new();
    while cur.more(&mut left)? {
        let at = cur.pos();
        let k = out.len();
        encode(cur, out)?;
        let v = out.len();
        encode(cur, out)?;
        pairs.push((k..v, v..out.len(), at));
    }
    let sorted = pairs.windows(2).all(|w| out[w[0].0.clone()] < out[w[1].0.clone()]);
    if !sorted {
        pairs.sort_by(|a, b| out[a.0.clone()].cmp(&out[b.0.clone()]));
        if let Some(w) = pairs.windows(2).find(|w| out[w[0].0.clone()] == out[w[1].0.clone()]) {
            let (first, again) = (w[0].2.min(w[1].2), w[0].2.max(w[1].2));
            return Err(twice(&out[w[0].0.clone()], first, again));
        }
        let held = out.split_off(start);
        for (k, v, _) in &pairs {
            out.extend_from_slice(&held[k.start - start..k.end - start]);
            out.extend_from_slice(&held[v.start - start..v.end - start]);
        }
    }
    match counted {
        Some(_) => Ok(()),
        None => head(out, start, |h| put::map(h, pairs.len())),
    }
}

/// A key a map has twice, its deterministic bytes `key`: named by its
/// text where it is a string, and by its bytes in hex else.
#[cold]
fn twice(key: &[u8], first: usize, again: usize) -> Error {
    let name = match crate::read::<&str>(key) {
        Ok(text) if key[0] >> 5 == 3 => format!("\"{text}\""),
        _ => key.iter().map(|b| format!("{b:02x}")).collect(),
    };
    Error::at(again, ErrorKind::Duplicate { what: "map key", name, first: Some(first..first) })
}

/// Reads one value of `T` from `input` only where `input` is in CBOR's
/// core deterministic encoding (RFC 8949 §4.2.1), and refuses it where
/// it is not, at the first byte that is not: an argument wider than it
/// need be, a string or a container that says no length, a float wider
/// than its value, a map's key not after the one before it in the order
/// of their bytes, or a key twice. A strict reading, for a signature
/// over the bytes or a hash of them (COSE, RFC 9052 §9); the input is
/// gone through once to be held to these and once to be read, so
/// [`read`](crate::read), which takes any form, costs what it cost.
///
/// ```
/// assert_eq!(parso_cbor::read_canonical::<u32>(b"\x18\x18")?, 24);
/// // 23 in two bytes, where one holds it.
/// let e = parso_cbor::read_canonical::<u32>(b"\x18\x17").unwrap_err();
/// assert_eq!(e.offset(), Some(0));
/// # Ok::<(), parso_cbor::Error>(())
/// ```
pub fn read_canonical<'i, T: Read<'i, Cbor>>(input: &'i [u8]) -> Result<T, Error> {
    let mut cur = Reader::new(input);
    check(&mut cur, input)?;
    if !cur.is_done()? {
        return Err(cur.error_here("the end of the input", "more bytes"));
    }
    crate::read(input)
}

/// Whether the header `h` of a token says its argument in its fewest
/// bytes.
fn shortest(h: &[u8]) -> bool {
    let n = argument(h);
    match h.len() {
        2 => n > 0x17,
        3 => n > 0xFF,
        5 => n > 0xFFFF,
        9 => n > 0xFFFF_FFFF,
        _ => true,
    }
}

#[cold]
fn wider(at: usize) -> Error {
    Error::syntax(at, "an argument in its fewest bytes (RFC 8949 §4.2.1)", "a wider one")
}

/// One item from `cur` held to the deterministic encoding.
fn check(cur: &mut Reader<'_>, input: &[u8]) -> Result<(), Error> {
    let at = cur.pos();
    match cur.peek_value() {
        Some(Prod::text_chunks | Prod::bytes_chunks | Prod::array_open | Prod::map_open) => {
            return Err(Error::syntax(at, "a length or a count (RFC 8949 §4.2.1)", "an item that says none"));
        }
        Some(prod @ (Prod::tag | Prod::array | Prod::map)) => {
            let token = cur.peek().expect("a token is ahead");
            if !shortest(&cur.lexer().bytes(token)[..token.header()]) {
                return Err(wider(at));
            }
            match prod {
                Prod::tag => {
                    cur.tag();
                    return check(cur, input);
                }
                Prod::array => {
                    let mut left = cur.begin_array()?;
                    while cur.more(&mut left)? {
                        check(cur, input)?;
                    }
                }
                _ => {
                    let mut left = cur.begin_map()?;
                    let mut before: Option<Range<usize>> = None;
                    while cur.more(&mut left)? {
                        let k = cur.pos();
                        check(cur, input)?;
                        let key = k..cur.pos();
                        if let Some(b) = before {
                            match input[b.clone()].cmp(&input[key.clone()]) {
                                std::cmp::Ordering::Less => {}
                                std::cmp::Ordering::Equal => {
                                    return Err(twice(&input[key.clone()], b.start, key.start));
                                }
                                std::cmp::Ordering::Greater => {
                                    return Err(Error::syntax(
                                        key.start,
                                        "a key after the one before it, by their bytes (RFC 8949 §4.2.1)",
                                        "one before it",
                                    ));
                                }
                            }
                        }
                        before = Some(key);
                        check(cur, input)?;
                    }
                }
            }
            return Ok(());
        }
        _ => {}
    }
    let (prod, token) = cur.next_value("a value")?;
    let bytes = cur.lexer().bytes(token);
    match prod {
        Prod::f16 | Prod::f32 | Prod::f64 => {
            if prod == Prod::f32 {
                let raw = u32::from_be_bytes(cur.lexer().after_tag(token).try_into().expect("four bytes by the lexer"));
                if (raw & 0x7F80_0000) == 0x7F80_0000 && (raw & 0x007F_FFFF) != 0 && (raw & 0x0040_0000) == 0 {
                    return Err(Error::syntax(at, "a quiet NaN (RFC 8949 §4.2.1)", "a signaling NaN"));
                }
            }
            if put::f64_len(float(cur, &prod, token).expect("a float")) != bytes.len() {
                return Err(Error::syntax(at, "a float in the narrowest width that holds it (RFC 8949 §4.2.1)", "a wider one"));
            }
        }
        Prod::text => {
            if !shortest(&bytes[..token.header()]) {
                return Err(wider(at));
            }
            crate::reader::utf8(cur.lexer().body(token), token)?;
        }
        _ => {
            if !shortest(&bytes[..token.header()]) {
                return Err(wider(at));
            }
        }
    }
    Ok(())
}
