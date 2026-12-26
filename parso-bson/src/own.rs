//! What BSON's own values do beyond standing in a document: an id made
//! and read back to its time and its hex, a date to and from
//! [`SystemTime`] and RFC 3339, a decimal to and from its text, and a
//! UUID, bytes of subtype 4.

use crate::grammar::bson::grammar::Prod;
use crate::grammar::{self, put};
use crate::{Binary, Bson, DateTime, Decimal128, Error, ObjectId, Read, Reader, Write, Writer};
use std::fmt;
use std::str::FromStr;
use std::sync::atomic::{AtomicU32, AtomicU64, Ordering};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// Sixty-four bits for an id that is to differ from every other: the
/// standard library's hasher, keyed by what it draws from the system
/// once a thread and steps each time, over a count, the time and the
/// process's id. Not from a generator made for secrets, and nothing is
/// promised of them but that they differ: never a key, a token, or
/// anything else whose safety is that it can't be guessed.
fn random() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    static COUNT: AtomicU64 = AtomicU64::new(0);
    let mut h = std::collections::hash_map::RandomState::new().build_hasher();
    h.write_u64(COUNT.fetch_add(1, Ordering::Relaxed));
    h.write_u128(SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_nanos()));
    h.write_u32(std::process::id());
    h.finish()
}

/// An id's five bytes of its process, drawn once a process: drawn
/// again where the process is not the one that drew them, a child
/// `fork` made, which has its parent's memory and is to have bytes of
/// its own (the spec's test plan). Kept as the bytes over the low
/// twenty-four bits of the id of the process that drew them, in one
/// word, so that it is swapped whole and no lock is held across a fork.
fn process_bytes() -> [u8; 5] {
    static PROCESS: AtomicU64 = AtomicU64::new(0);
    const PID: u64 = (1 << 24) - 1;
    let pid = u64::from(std::process::id()) & PID;
    let mut kept = PROCESS.load(Ordering::Acquire);
    // No process is 0, so neither is a word kept: 0 is none yet.
    while kept == 0 || kept & PID != pid {
        let drawn = random() << 24 | pid;
        kept = match PROCESS.compare_exchange(kept, drawn, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => drawn,
            // Another thread of this process drew first: its bytes.
            Err(now) => now,
        };
    }
    (kept >> 24).to_be_bytes()[3..].try_into().expect("five")
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().map(|b| format!("{b:02x}")).collect()
}

/// `text` of `N` bytes in hex, either case, or `None`.
fn unhex<const N: usize>(text: &str) -> Option<[u8; N]> {
    let t = text.as_bytes();
    if t.len() != 2 * N {
        return None;
    }
    let digit = |c: u8| (c as char).to_digit(16).map(|d| d as u8);
    let mut out = [0; N];
    for (i, pair) in t.chunks(2).enumerate() {
        out[i] = digit(pair[0])? << 4 | digit(pair[1])?;
    }
    Some(out)
}

// ---------------------------------------------------------------------
// ObjectId.

impl ObjectId {
    /// A new id, as the BSON spec makes one (`bson-objectid`): the
    /// seconds since 1970 in four bytes, high byte first, as an unsigned
    /// number (to 2106); five bytes drawn once for the process, and drawn
    /// again in a child `fork` made; and a count in three, high byte
    /// first, from a number drawn once, one more for each id made in the
    /// process and back to zero past `0xFFFFFF`.
    ///
    /// Unique, not unguessable: its time and count are there to be read
    /// and the bytes of its process are the same in every id the process
    /// makes, and none of it is drawn from a generator made for secrets.
    /// It names a document; it is no token, key or password.
    pub fn new() -> ObjectId {
        static COUNT: std::sync::OnceLock<AtomicU32> = std::sync::OnceLock::new();
        // The count is kept in 32 bits and its low 24 written: 2^32 is a
        // multiple of 2^24, so they go round as the spec has them.
        let count = COUNT.get_or_init(|| AtomicU32::new(random() as u32)).fetch_add(1, Ordering::Relaxed);
        let secs = SystemTime::now().duration_since(UNIX_EPOCH).map_or(0, |d| d.as_secs()) as u32;
        let mut id = [0; 12];
        id[..4].copy_from_slice(&secs.to_be_bytes());
        id[4..9].copy_from_slice(&process_bytes());
        id[9..].copy_from_slice(&count.to_be_bytes()[1..]);
        ObjectId(id)
    }

    pub const fn from_bytes(bytes: [u8; 12]) -> ObjectId {
        ObjectId(bytes)
    }

    pub const fn bytes(&self) -> [u8; 12] {
        self.0
    }

    /// When it was made: its first four bytes, seconds since 1970.
    pub fn timestamp(&self) -> SystemTime {
        UNIX_EPOCH + Duration::from_secs(u64::from(u32::from_be_bytes(self.0[..4].try_into().expect("four"))))
    }

    /// Its twenty-four hex digits, lower case.
    pub fn to_hex(&self) -> String {
        hex(&self.0)
    }

    /// The id twenty-four hex digits say, either case.
    pub fn parse_str(text: &str) -> Result<ObjectId, Error> {
        unhex(text).map(ObjectId).ok_or_else(|| Error::custom(format!("{text:?} is no object id, twenty-four hex digits")))
    }
}

impl Default for ObjectId {
    /// A new one.
    fn default() -> Self {
        ObjectId::new()
    }
}

impl fmt::Display for ObjectId {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.to_hex())
    }
}

impl FromStr for ObjectId {
    type Err = Error;
    fn from_str(text: &str) -> Result<Self, Error> {
        ObjectId::parse_str(text)
    }
}

// ---------------------------------------------------------------------
// DateTime.

/// Days since 1970-01-01 of a date of the proleptic Gregorian calendar.
fn days(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (i64::from(m) + 9) % 12;
    let doy = (153 * mp + 2) / 5 + i64::from(d) - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The date of a count of [`days`].
fn civil(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + i64::from(m <= 2), m, d)
}

impl DateTime {
    pub const MIN: DateTime = DateTime(i64::MIN);
    pub const MAX: DateTime = DateTime(i64::MAX);

    /// Now, to the millisecond.
    pub fn now() -> DateTime {
        DateTime::from_system_time(SystemTime::now())
    }

    pub const fn from_millis(millis: i64) -> DateTime {
        DateTime(millis)
    }

    /// Milliseconds since 1970, before it negative.
    pub const fn timestamp_millis(&self) -> i64 {
        self.0
    }

    /// `at` to the millisecond, the rest dropped toward 1970; a moment
    /// past what 64 bits of milliseconds hold is the nearest they do.
    pub fn from_system_time(at: SystemTime) -> DateTime {
        match at.duration_since(UNIX_EPOCH) {
            Ok(d) => DateTime(i64::try_from(d.as_millis()).unwrap_or(i64::MAX)),
            Err(e) => DateTime(i64::try_from(e.duration().as_millis()).map_or(i64::MIN, |ms| -ms)),
        }
    }

    pub fn to_system_time(&self) -> SystemTime {
        match self.0 {
            0.. => UNIX_EPOCH + Duration::from_millis(self.0 as u64),
            _ => UNIX_EPOCH - Duration::from_millis(self.0.unsigned_abs()),
        }
    }

    /// As RFC 3339 writes it, in UTC: `2012-12-24T12:15:30.501Z`, the
    /// fraction of a second only where there is one, its trailing zeros
    /// dropped. `None` before the year 0 or past 9999, which it has no
    /// digits for.
    pub fn to_rfc3339(&self) -> Option<String> {
        let (secs, ms) = (self.0.div_euclid(1000), self.0.rem_euclid(1000));
        let (y, mo, d) = civil(secs.div_euclid(86_400));
        if !(0..=9999).contains(&y) {
            return None;
        }
        let s = secs.rem_euclid(86_400);
        let mut out = format!("{y:04}-{mo:02}-{d:02}T{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60);
        if ms != 0 {
            out += format!(".{ms:03}").trim_end_matches('0');
        }
        out.push('Z');
        Some(out)
    }

    /// The moment RFC 3339 text says, `YYYY-MM-DDTHH:MM:SS`, a fraction
    /// of a second (cut to the millisecond), and `Z` or an offset
    /// `±HH:MM`; `T` and `Z` in either case.
    pub fn parse_rfc3339(text: &str) -> Result<DateTime, Error> {
        let bad = || Error::custom(format!("{text:?} is no RFC 3339 date and time"));
        let b = text.as_bytes();
        let digits = |from: usize, n: usize| -> Option<i64> {
            let part = b.get(from..from + n)?;
            part.iter().all(u8::is_ascii_digit).then(|| part.iter().fold(0, |v, d| v * 10 + i64::from(d - b'0')))
        };
        let sep = |at: usize, c: &[u8]| b.get(at).is_some_and(|x| c.contains(x));
        let ok = sep(4, b"-") && sep(7, b"-") && sep(10, b"Tt") && sep(13, b":") && sep(16, b":");
        let (Some(y), Some(mo), Some(d), Some(h), Some(mi), Some(s)) =
            (digits(0, 4), digits(5, 2), digits(8, 2), digits(11, 2), digits(14, 2), digits(17, 2))
        else {
            return Err(bad());
        };
        let leap = y % 4 == 0 && (y % 100 != 0 || y % 400 == 0);
        let month = [31, if leap { 29 } else { 28 }, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31];
        if !ok || !(1..=12).contains(&mo) || d < 1 || d > month[mo as usize - 1] || h > 23 || mi > 59 || s > 59 {
            return Err(bad());
        }
        let mut at = 19;
        let mut ms = 0;
        if b.get(at) == Some(&b'.') {
            let frac = b[at + 1..].iter().take_while(|c| c.is_ascii_digit()).count();
            if frac == 0 {
                return Err(bad());
            }
            for (k, c) in b[at + 1..at + 1 + frac.min(3)].iter().enumerate() {
                ms += i64::from(c - b'0') * [100, 10, 1][k];
            }
            at += 1 + frac;
        }
        let offset = match &b[at..] {
            b"Z" | b"z" => 0,
            [sign @ (b'+' | b'-'), _, _, b':', _, _] => {
                let (Some(oh), Some(om)) = (digits(at + 1, 2), digits(at + 4, 2)) else { return Err(bad()) };
                if oh > 23 || om > 59 {
                    return Err(bad());
                }
                (oh * 60 + om) * 60 * if *sign == b'-' { -1 } else { 1 }
            }
            _ => return Err(bad()),
        };
        let secs = days(y, mo as u32, d as u32) * 86_400 + h * 3600 + mi * 60 + s - offset;
        Ok(DateTime(secs * 1000 + ms))
    }
}

impl From<SystemTime> for DateTime {
    fn from(at: SystemTime) -> Self {
        DateTime::from_system_time(at)
    }
}

impl From<DateTime> for SystemTime {
    fn from(at: DateTime) -> Self {
        at.to_system_time()
    }
}

/// RFC 3339 where it has digits for the year, its milliseconds else.
impl fmt::Display for DateTime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.to_rfc3339() {
            Some(text) => f.write_str(&text),
            None => write!(f, "{} ms", self.0),
        }
    }
}

// ---------------------------------------------------------------------
// Decimal128.

/// What sixteen bytes of a decimal say: IEEE 754-2008's decimal128 in
/// its binary integer encoding, as the BSON spec has it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Decimal {
    NaN,
    Infinity(bool),
    /// The sign, the coefficient, and the exponent of ten.
    Finite(bool, u128, i32),
}

/// The coefficient's most, `10^34 - 1`.
const MAX_COEFFICIENT: u128 = 10u128.pow(34) - 1;
const EXPONENT_BIAS: i32 = 6176;
const EXPONENT_MAX: i32 = 6111;
const EXPONENT_MIN: i32 = -6176;

impl Decimal128 {
    /// Zero, its exponent zero.
    pub const ZERO: Decimal128 = Decimal128([0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0x40, 0x30]);

    pub const fn from_bytes(bytes: [u8; 16]) -> Decimal128 {
        Decimal128(bytes)
    }

    pub const fn bytes(&self) -> [u8; 16] {
        self.0
    }

    fn unpack(&self) -> Decimal {
        let bits = u128::from_le_bytes(self.0);
        let sign = bits >> 127 == 1;
        match (bits >> 122) & 0x1F {
            0x1F => return Decimal::NaN,
            0x1E => return Decimal::Infinity(sign),
            _ => {}
        }
        // The coefficient under the other form starts with the bits
        // `100` and is past `10^34 - 1`, so it is no canonical one, and
        // zero (the spec, after IEEE 754-2008 §3.5.2).
        let (exponent, coefficient) = match (bits >> 125) & 3 {
            3 => ((bits >> 111) & 0x3FFF, 0),
            _ => ((bits >> 113) & 0x3FFF, bits & ((1 << 113) - 1)),
        };
        let coefficient = if coefficient > MAX_COEFFICIENT { 0 } else { coefficient };
        Decimal::Finite(sign, coefficient, exponent as i32 - EXPONENT_BIAS)
    }

    fn pack(d: Decimal) -> Decimal128 {
        let bits: u128 = match d {
            Decimal::NaN => 0x1F << 122,
            Decimal::Infinity(sign) => u128::from(sign) << 127 | 0x1E << 122,
            Decimal::Finite(sign, c, e) => u128::from(sign) << 127 | ((e + EXPONENT_BIAS) as u128) << 113 | c,
        };
        Decimal128(bits.to_le_bytes())
    }

    pub fn is_nan(&self) -> bool {
        self.unpack() == Decimal::NaN
    }
}

/// As the BSON spec writes one, after IEEE 754-2008's to-scientific-
/// string: plain where the exponent is not above zero and the adjusted
/// exponent not below -6, `1.23E+5` else; `NaN` with no sign,
/// `Infinity`, `-0`.
impl fmt::Display for Decimal128 {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let (sign, c, e) = match self.unpack() {
            Decimal::NaN => return f.write_str("NaN"),
            Decimal::Infinity(sign) => return f.write_str(if sign { "-Infinity" } else { "Infinity" }),
            Decimal::Finite(sign, c, e) => (sign, c, e),
        };
        if sign {
            f.write_str("-")?;
        }
        let digits = c.to_string();
        let adjusted = e + digits.len() as i32 - 1;
        if e <= 0 && adjusted >= -6 {
            let point = (-e) as usize;
            match point {
                0 => f.write_str(&digits),
                _ if point >= digits.len() => write!(f, "0.{}{digits}", "0".repeat(point - digits.len())),
                _ => write!(f, "{}.{}", &digits[..digits.len() - point], &digits[digits.len() - point..]),
            }
        } else {
            f.write_str(&digits[..1])?;
            if digits.len() > 1 {
                write!(f, ".{}", &digits[1..])?;
            }
            write!(f, "E{}{adjusted}", if adjusted > 0 { "+" } else { "" })
        }
    }
}

/// The decimal a text says, as the BSON spec reads one: a sign, digits
/// with a point among them or not, an exponent after `e` or `E`; or
/// `NaN`, `Infinity` or `Inf` in any case. A value the format holds
/// only by rounding is refused, as the spec has it (its corpus's
/// "inexact rounding" errors); an exponent past the format's is
/// brought in by zeros where the digits allow ("clamping"), and a
/// zero's is cut to the format's.
impl FromStr for Decimal128 {
    type Err = Error;

    fn from_str(text: &str) -> Result<Self, Error> {
        let bad = |why: &str| Error::custom(format!("{text:?} is no decimal: {why}"));
        let (sign, rest) = match text.as_bytes().first() {
            Some(b'-') => (true, &text[1..]),
            Some(b'+') => (false, &text[1..]),
            _ => (false, text),
        };
        match rest.to_ascii_lowercase().as_str() {
            "nan" => return Ok(Decimal128::pack(Decimal::NaN)),
            "inf" | "infinity" => return Ok(Decimal128::pack(Decimal::Infinity(sign))),
            _ => {}
        }
        let (mantissa, exponent) = match rest.find(['e', 'E']) {
            Some(at) => (&rest[..at], Some(&rest[at + 1..])),
            None => (rest, None),
        };
        let mut e: i64 = match exponent {
            None => 0,
            Some(x) => {
                let digits = x.strip_prefix(['+', '-']).unwrap_or(x);
                if digits.is_empty() || !digits.bytes().all(|c| c.is_ascii_digit()) {
                    return Err(bad("its exponent is no number"));
                }
                // Past this, no digits bring it back.
                let n = digits.trim_start_matches('0');
                let n: i64 = if n.len() > 9 { 1_000_000_000 } else { n.parse().unwrap_or(0) };
                if x.starts_with('-') { -n } else { n }
            }
        };
        let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
        if whole.is_empty() && fraction.is_empty() || !(whole.bytes().chain(fraction.bytes())).all(|c| c.is_ascii_digit()) {
            return Err(bad("it is not digits"));
        }
        e -= fraction.len() as i64;
        let mut digits: String = whole.bytes().chain(fraction.bytes()).map(char::from).collect();
        let lead = digits.bytes().take_while(|&c| c == b'0').count();
        digits.drain(..lead.min(digits.len().saturating_sub(1)));
        // More digits than 34 are held only where the last are zeros.
        while digits.len() > 34 && digits.ends_with('0') {
            digits.pop();
            e += 1;
        }
        if digits.len() > 34 {
            return Err(bad("it has more digits than 34, and rounding is refused"));
        }
        let mut c: u128 = digits.parse().expect("digits");
        if c == 0 {
            e = e.clamp(i64::from(EXPONENT_MIN), i64::from(EXPONENT_MAX));
        }
        while e > i64::from(EXPONENT_MAX) && c * 10 <= MAX_COEFFICIENT {
            c *= 10;
            e -= 1;
        }
        while e < i64::from(EXPONENT_MIN) && c % 10 == 0 {
            c /= 10;
            e += 1;
        }
        if e > i64::from(EXPONENT_MAX) {
            return Err(bad("it is past the greatest decimal"));
        }
        if e < i64::from(EXPONENT_MIN) {
            return Err(bad("it is below the least decimal, and rounding is refused"));
        }
        Ok(Decimal128::pack(Decimal::Finite(sign, c, e as i32)))
    }
}

// ---------------------------------------------------------------------
// Uuid.

/// A UUID, as BSON holds one: sixteen bytes of subtype 4. Read from
/// that and nothing else.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct Uuid(pub [u8; 16]);

impl Uuid {
    /// A new one of version 4 (RFC 9562 §5.4), its 122 bits drawn as
    /// [`ObjectId::new`]'s five are: from the standard library's hasher,
    /// not from a generator made for secrets. Unique, not unguessable:
    /// it names a record, and is no session id, token or key, for which
    /// the bits are to come from the system's secure generator (the
    /// `getrandom` or `uuid` crates).
    pub fn new() -> Uuid {
        let mut b = [0; 16];
        b[..8].copy_from_slice(&random().to_le_bytes());
        b[8..].copy_from_slice(&random().to_le_bytes());
        b[6] = b[6] & 0x0F | 0x40;
        b[8] = b[8] & 0x3F | 0x80;
        Uuid(b)
    }

    pub const fn from_bytes(bytes: [u8; 16]) -> Uuid {
        Uuid(bytes)
    }

    pub const fn bytes(&self) -> [u8; 16] {
        self.0
    }

    /// The UUID of `8-4-4-4-12` hex digits, or thirty-two together,
    /// either case.
    pub fn parse_str(text: &str) -> Result<Uuid, Error> {
        let bad = || Error::custom(format!("{text:?} is no UUID"));
        let plain: String = match text.len() {
            36 => {
                let b = text.as_bytes();
                if [8, 13, 18, 23].iter().any(|&i| b[i] != b'-') {
                    return Err(bad());
                }
                text.split('-').collect()
            }
            32 => text.to_string(),
            _ => return Err(bad()),
        };
        unhex(&plain).map(Uuid).ok_or_else(bad)
    }
}

impl Default for Uuid {
    fn default() -> Self {
        Uuid::new()
    }
}

/// `8-4-4-4-12` hex digits, lower case.
impl fmt::Display for Uuid {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let h = hex(&self.0);
        write!(f, "{}-{}-{}-{}-{}", &h[..8], &h[8..12], &h[12..16], &h[16..20], &h[20..])
    }
}

impl FromStr for Uuid {
    type Err = Error;
    fn from_str(text: &str) -> Result<Self, Error> {
        Uuid::parse_str(text)
    }
}

impl<'i> Read<'i, Bson> for Uuid {
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        match cur.next_element("a UUID")? {
            (Prod::binary, token) => match grammar::binary(cur.lexer().body(token)) {
                (4, bytes) if bytes.len() == 16 => Ok(Uuid(bytes.try_into().expect("sixteen"))),
                (subtype, bytes) => Err(Error::mismatch(
                    token.start(),
                    "a UUID, sixteen bytes of subtype 4",
                    format!("{} bytes of subtype {subtype}", bytes.len()),
                )),
            },
            (_, token) => Err(cur.mismatch(token, "a UUID")),
        }
    }
}

impl Write<Bson> for Uuid {
    fn write(&self, out: &mut Writer) -> Result<(), Error> {
        put::binary(out, 4, &self.0)
    }
}

impl From<Uuid> for Binary<'static> {
    fn from(id: Uuid) -> Self {
        Binary { subtype: 4, bytes: std::borrow::Cow::Owned(id.0.to_vec()) }
    }
}
