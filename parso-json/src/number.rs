//! Numbers in both directions: a token's text to an `f64`, and integers
//! and floats to their text.

use crate::{Error, Result};

/// A JSON number's text as an `f64`, correctly rounded: `None` for text
/// `str::parse` refuses, which the lexer's `Num` never is, and for a
/// number past `f64::MAX`, which JSON has no text for when written.
///
/// A number of at most seventeen bytes after its sign whose digits are an integer of at
/// most 2^53 and whose power of ten is at most 22 either way is exact in
/// one multiplication or one division, both operands being exact and the
/// operation rounding once (Clinger's case); it is read here in one pass
/// over the digits. Every other number goes to `str::parse`, which is
/// also right and reads the text again from its start.
#[inline]
pub fn parse_f64(text: &str) -> Option<f64> {
    // Seventeen digits are past 2^53 but for the few that begin with
    // zeros, and a text of more than seventeen bytes after its sign has
    // them unless it has an exponent, which is as rare: it isn't looked
    // at, so that a document of such numbers, coordinates written out in
    // full, pays nothing here. The sign is counted out because half of
    // such a document has none: with eighteen bytes let in whatever the
    // first, `canada` read 5.2% slower. It is also why the digits can't
    // wrap in `exact_f64`: seventeen bytes are at most seventeen of them,
    // and nineteen fit.
    let bytes = text.as_bytes();
    let signed = (bytes.first() == Some(&b'-')) as usize;
    if bytes.len() - signed <= 17
        && let Some(v) = exact_f64(bytes)
    {
        return Some(v);
    }
    text.parse::<f64>().ok().filter(|v| v.is_finite())
}

/// Eight ASCII digits as their number, or `None` where one of the eight
/// bytes is no digit: the pairs, the fours and the eight summed in three
/// multiplications, as fast_float and simdjson read them.
#[inline(always)]
fn eight_digits(bytes: &[u8]) -> Option<u64> {
    let v = u64::from_le_bytes(bytes.try_into().ok()?);
    let all_digits = (v & 0xF0F0_F0F0_F0F0_F0F0) | ((v.wrapping_add(0x0606_0606_0606_0606) & 0xF0F0_F0F0_F0F0_F0F0) >> 4);
    if all_digits != 0x3333_3333_3333_3333 {
        return None;
    }
    let v = (v & 0x0F0F_0F0F_0F0F_0F0F).wrapping_mul(2561) >> 8;
    let v = (v & 0x00FF_00FF_00FF_00FF).wrapping_mul(6_553_601) >> 16;
    Some((v & 0x0000_FFFF_0000_FFFF).wrapping_mul(42_949_672_960_001) >> 32)
}

/// Powers of ten an `f64` holds exactly.
const POW10: [f64; 23] = [
    1e0, 1e1, 1e2, 1e3, 1e4, 1e5, 1e6, 1e7, 1e8, 1e9, 1e10, 1e11, 1e12, 1e13, 1e14, 1e15, 1e16,
    1e17, 1e18, 1e19, 1e20, 1e21, 1e22,
];

/// Clinger's case of [`parse_f64`], or `None` for a number outside it and
/// for text that isn't a JSON number. For at most seventeen bytes after
/// a sign, which [`parse_f64`] sees to.
#[inline(never)]
fn exact_f64(b: &[u8]) -> Option<f64> {
    // Where one IEEE operation on doubles is one rounding. 32-bit x86
    // may compute in wider registers and round twice.
    if !cfg!(any(target_arch = "aarch64", target_arch = "x86_64")) {
        return None;
    }
    let negative = b.first() == Some(&b'-');
    let mut i = negative as usize;
    let start = i;
    let mut mantissa = 0u64;
    while let Some(d) = b.get(i).map(|c| c.wrapping_sub(b'0')).filter(|d| *d < 10) {
        mantissa = mantissa.wrapping_mul(10).wrapping_add(d as u64);
        i += 1;
    }
    if i == start {
        return None;
    }
    let mut exponent = 0i64;
    if b.get(i) == Some(&b'.') {
        i += 1;
        let point = i;
        // Eight digits in one multiplication chain where eight stand.
        if let Some(eight) = b.get(i..i + 8).and_then(eight_digits) {
            mantissa = mantissa.wrapping_mul(100_000_000).wrapping_add(eight);
            i += 8;
        }
        while let Some(d) = b.get(i).map(|c| c.wrapping_sub(b'0')).filter(|d| *d < 10) {
            mantissa = mantissa.wrapping_mul(10).wrapping_add(d as u64);
            i += 1;
        }
        if i == point {
            return None;
        }
        exponent = -((i - point) as i64);
    }
    if mantissa > 1 << 53 {
        return None;
    }
    if let Some(b'e' | b'E') = b.get(i) {
        i += 1;
        let minus = match b.get(i) {
            Some(b'-') => {
                i += 1;
                true
            }
            Some(b'+') => {
                i += 1;
                false
            }
            _ => false,
        };
        let from = i;
        let mut written = 0i64;
        while let Some(d) = b.get(i).map(|c| c.wrapping_sub(b'0')).filter(|d| *d < 10) {
            // Past any exponent this case takes, and far from wrapping.
            if written > 1_000 {
                return None;
            }
            written = written * 10 + d as i64;
            i += 1;
        }
        if i == from {
            return None;
        }
        exponent += if minus { -written } else { written };
    }
    if i != b.len() {
        return None;
    }
    let value = mantissa as f64;
    let value = match exponent {
        0 => value,
        1..=22 => value * POW10[exponent as usize],
        -22..=-1 => value / POW10[(-exponent) as usize],
        _ => return None,
    };
    Some(if negative { -value } else { value })
}

pub fn write_u64(out: &mut String, mut v: u64) {
    let mut buf = [0u8; 20];
    let mut i = buf.len();
    loop {
        i -= 1;
        buf[i] = b'0' + (v % 10) as u8;
        v /= 10;
        if v == 0 {
            break;
        }
    }
    out.push_str(std::str::from_utf8(&buf[i..]).expect("digits are ascii"));
}

pub fn write_i64(out: &mut String, v: i64) {
    if v < 0 {
        out.push('-');
        write_u64(out, v.unsigned_abs());
    } else {
        write_u64(out, v as u64);
    }
}

/// The float rule (one source for every path): non-finite rejected,
/// core's shortest-round-trip text, and the `.0` suffix that keeps
/// integers-as-floats lexing as `Num` on the way back.
pub fn write_f64(out: &mut String, v: f64) -> Result<()> {
    write_float(out, v.is_finite(), v)
}

/// An `f32` by its own shortest text, `0.1` and not the `f64`'s
/// `0.10000000149011612`.
pub fn write_f32(out: &mut String, v: f32) -> Result<()> {
    write_float(out, v.is_finite(), v)
}

#[inline]
fn write_float(out: &mut String, finite: bool, v: impl std::fmt::Display) -> Result<()> {
    if !finite {
        return Err(Error::custom("floats must be finite"));
    }
    let text = v.to_string();
    out.push_str(&text);
    if !text.contains('.') && !text.contains('e') && !text.contains('E') {
        out.push_str(".0");
    }
    Ok(())
}
