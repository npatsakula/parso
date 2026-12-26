//! X.509 certificates as RFC 5280 has them, read borrowed from their DER
//! and written back to it: [`Certificate`], [`TbsCertificate`], [`Name`]
//! with every string a `DirectoryString` may be, [`Validity`] and its
//! [`Time`] as a [`SystemTime`], [`SubjectPublicKeyInfo`], and the
//! [`Extension`]s, each its bytes, the common ones decoded:
//! [`BasicConstraints`], [`KeyUsage`], the subject's other names
//! ([`GeneralName`]). [`pem`] goes between DER and its text form.
//!
//! ```
//! use parso_der::x509::{pem, Certificate};
//!
//! # let text = include_str!("../tests/fixtures/cert.pem");
//! let der = pem::decode_one(text, "CERTIFICATE")?;
//! let cert: Certificate = parso_der::read(&der)?;
//! assert_eq!(cert.tbs.subject.common_name().as_deref(), Some("parso.example"));
//! let at = std::time::UNIX_EPOCH + std::time::Duration::from_secs(1_800_000_000);
//! assert!(cert.tbs.validity.contains(at));
//! let names: Vec<String> = cert.tbs.subject_alt_names()?.iter().map(|n| n.to_string()).collect();
//! assert_eq!(names, ["DNS:parso.example", "DNS:www.parso.example"]);
//! // DER is one encoding of a value, so what is read is written back to
//! // its bytes, and the signed part to the bytes that were signed.
//! assert_eq!(parso_der::write(&cert)?, der);
//! # Ok::<(), parso_der::Error>(())
//! ```
//!
//! Nothing here checks a signature or a chain; [`Certificate::tbs_der`]
//! is the bytes a signature is over.

use crate::grammar::Tag;
use crate::{
    At, BitString, Der, Error, GeneralizedTime, Ia5String, Integer, OctetString, Oid, OwnTag, Raw, Read, ReadDer,
    Reader, SetOf, UtcTime, Write, WriteDer, Writer,
};
use std::borrow::Cow;
use std::fmt;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub use crate::{BmpString, NumericString, PrintableString, TeletexString, UniversalString, Utf8String, VisibleString};

/// The object identifiers RFC 5280 and its neighbours name, as constants.
pub mod oids {
    use crate::{oid, Oid};

    /// `commonName`, X.520.
    pub const COMMON_NAME: Oid<'static> = oid!("2.5.4.3");
    pub const SURNAME: Oid<'static> = oid!("2.5.4.4");
    pub const SERIAL_NUMBER: Oid<'static> = oid!("2.5.4.5");
    pub const COUNTRY_NAME: Oid<'static> = oid!("2.5.4.6");
    pub const LOCALITY_NAME: Oid<'static> = oid!("2.5.4.7");
    pub const STATE_OR_PROVINCE_NAME: Oid<'static> = oid!("2.5.4.8");
    pub const ORGANIZATION_NAME: Oid<'static> = oid!("2.5.4.10");
    pub const ORGANIZATIONAL_UNIT_NAME: Oid<'static> = oid!("2.5.4.11");
    /// `emailAddress`, PKCS #9, an `IA5String`.
    pub const EMAIL_ADDRESS: Oid<'static> = oid!("1.2.840.113549.1.9.1");
    /// `domainComponent`, RFC 4519, an `IA5String`.
    pub const DOMAIN_COMPONENT: Oid<'static> = oid!("0.9.2342.19200300.100.1.25");
    pub const STREET_ADDRESS: Oid<'static> = oid!("2.5.4.9");
    /// `uid`, RFC 4519.
    pub const USER_ID: Oid<'static> = oid!("0.9.2342.19200300.100.1.1");

    pub const SUBJECT_KEY_IDENTIFIER: Oid<'static> = oid!("2.5.29.14");
    pub const KEY_USAGE: Oid<'static> = oid!("2.5.29.15");
    pub const SUBJECT_ALT_NAME: Oid<'static> = oid!("2.5.29.17");
    pub const ISSUER_ALT_NAME: Oid<'static> = oid!("2.5.29.18");
    pub const BASIC_CONSTRAINTS: Oid<'static> = oid!("2.5.29.19");
    pub const AUTHORITY_KEY_IDENTIFIER: Oid<'static> = oid!("2.5.29.35");

    pub const RSA_ENCRYPTION: Oid<'static> = oid!("1.2.840.113549.1.1.1");
    pub const SHA256_WITH_RSA_ENCRYPTION: Oid<'static> = oid!("1.2.840.113549.1.1.11");
    pub const SHA384_WITH_RSA_ENCRYPTION: Oid<'static> = oid!("1.2.840.113549.1.1.12");
    pub const EC_PUBLIC_KEY: Oid<'static> = oid!("1.2.840.10045.2.1");
    pub const ECDSA_WITH_SHA256: Oid<'static> = oid!("1.2.840.10045.4.3.2");
    pub const ECDSA_WITH_SHA384: Oid<'static> = oid!("1.2.840.10045.4.3.3");
    pub const ED25519: Oid<'static> = oid!("1.3.101.112");
}

/// `Certificate ::= SEQUENCE { tbsCertificate, signatureAlgorithm,
/// signatureValue BIT STRING }` (RFC 5280 §4.1.1).
#[derive(Clone, Debug, PartialEq, ReadDer, WriteDer)]
pub struct Certificate<'a> {
    pub tbs: TbsCertificate<'a>,
    pub signature_algorithm: AlgorithmIdentifier<'a>,
    pub signature: BitString<'a>,
}

/// The part of a certificate that is signed (RFC 5280 §4.1.2). `version`
/// is 0 for v1, 2 for v3, absent from the bytes where it is 0, its DEFAULT.
#[derive(Clone, Debug, PartialEq, ReadDer, WriteDer)]
pub struct TbsCertificate<'a> {
    #[der(explicit = 0, default)]
    pub version: u8,
    pub serial: Integer<'a>,
    pub signature: AlgorithmIdentifier<'a>,
    pub issuer: Name<'a>,
    pub validity: Validity,
    pub subject: Name<'a>,
    pub subject_public_key_info: SubjectPublicKeyInfo<'a>,
    #[der(implicit = 1)]
    pub issuer_unique_id: Option<BitString<'a>>,
    #[der(implicit = 2)]
    pub subject_unique_id: Option<BitString<'a>>,
    #[der(explicit = 3)]
    pub extensions: Option<Vec<Extension<'a>>>,
}

/// `AlgorithmIdentifier ::= SEQUENCE { algorithm OBJECT IDENTIFIER,
/// parameters ANY DEFINED BY algorithm OPTIONAL }` (RFC 5280 §4.1.1.2),
/// the parameters as their bytes. A type of one's own that knows its
/// algorithms is a choice by identifier: `#[der(oid = "…")]`.
#[derive(Clone, Debug, PartialEq, ReadDer, WriteDer)]
pub struct AlgorithmIdentifier<'a> {
    pub algorithm: Oid<'a>,
    pub parameters: Option<Raw<'a>>,
}

/// `SubjectPublicKeyInfo ::= SEQUENCE { algorithm, subjectPublicKey BIT
/// STRING }` (RFC 5280 §4.1.2.7).
#[derive(Clone, Debug, PartialEq, ReadDer, WriteDer)]
pub struct SubjectPublicKeyInfo<'a> {
    pub algorithm: AlgorithmIdentifier<'a>,
    pub subject_public_key: BitString<'a>,
}

impl<'a> Certificate<'a> {
    /// The bytes the signature is over: the `tbsCertificate` written,
    /// which for a certificate read is the bytes it was read from, DER
    /// having one encoding of each value.
    pub fn tbs_der(&self) -> Result<Vec<u8>, Error> {
        crate::write(&self.tbs)
    }

    /// The certificate as PEM text, `-----BEGIN CERTIFICATE-----`.
    pub fn to_pem(&self) -> Result<String, Error> {
        Ok(pem::encode("CERTIFICATE", &crate::write(self)?))
    }
}

impl<'a> TbsCertificate<'a> {
    /// The extension of identifier `id`, if it has one.
    pub fn extension(&self, id: &Oid<'_>) -> Option<&Extension<'a>> {
        self.extensions.as_deref()?.iter().find(|e| e.id == *id)
    }

    /// The subject's other names (RFC 5280 §4.2.1.6), none where it has
    /// no such extension.
    pub fn subject_alt_names(&self) -> Result<Vec<GeneralName<'a>>, Error> {
        match self.extension(&oids::SUBJECT_ALT_NAME) {
            Some(e) => e.value_as(),
            None => Ok(Vec::new()),
        }
    }

    /// `basicConstraints` (RFC 5280 §4.2.1.9), where it has one.
    pub fn basic_constraints(&self) -> Result<Option<BasicConstraints>, Error> {
        self.extension(&oids::BASIC_CONSTRAINTS).map(|e| e.value_as()).transpose()
    }

    /// `keyUsage` (RFC 5280 §4.2.1.3), where it has one.
    pub fn key_usage(&self) -> Result<Option<KeyUsage>, Error> {
        self.extension(&oids::KEY_USAGE).map(|e| e.value_as()).transpose()
    }
}

// ---------------------------------------------------------------------
// Names.

/// `Name ::= CHOICE { rdnSequence RDNSequence }`, `RDNSequence ::=
/// SEQUENCE OF RelativeDistinguishedName` (RFC 5280 §4.1.2.4), outermost
/// first: the `SEQUENCE OF` itself.
#[derive(Clone, Debug, PartialEq)]
pub struct Name<'a>(pub Vec<RelativeDistinguishedName<'a>>);

impl<'i> Read<'i, Der> for Name<'i> {
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        Vec::read(cur).map(Name)
    }
}

impl<'i> At<'i> for Name<'i> {
    fn at(cur: &Reader<'i>) -> bool {
        cur.at(Tag::SEQUENCE)
    }
}

impl Write<Der> for Name<'_> {
    fn write(&self, out: &mut Writer) -> Result<(), Error> {
        self.0.write(out)
    }
}

/// `RelativeDistinguishedName ::= SET SIZE (1..MAX) OF
/// AttributeTypeAndValue`, in the order of their bytes.
pub type RelativeDistinguishedName<'a> = SetOf<AttributeTypeAndValue<'a>>;

/// `AttributeTypeAndValue ::= SEQUENCE { type OBJECT IDENTIFIER, value ANY
/// DEFINED BY type }`.
#[derive(Clone, Debug, PartialEq, ReadDer, WriteDer)]
pub struct AttributeTypeAndValue<'a> {
    pub kind: Oid<'a>,
    pub value: AttributeValue<'a>,
}

/// What a name's attribute holds: a `DirectoryString` of one of its five
/// kinds (RFC 5280 §4.1.2.4: country names and serial numbers are a
/// `PrintableString`, which is one), an `IA5String` (e-mail addresses,
/// domain components), or any other value as its bytes.
#[derive(Clone, Debug, PartialEq, ReadDer, WriteDer)]
pub enum AttributeValue<'a> {
    Utf8(Utf8String<'a>),
    Printable(PrintableString<'a>),
    Teletex(TeletexString<'a>),
    Bmp(BmpString<'a>),
    Universal(UniversalString<'a>),
    Ia5(Ia5String<'a>),
    Numeric(NumericString<'a>),
    Visible(VisibleString<'a>),
    Other(Raw<'a>),
}

impl AttributeValue<'_> {
    /// Its text, where it is a string: borrowed where its bytes are it.
    pub fn text(&self) -> Option<Cow<'_, str>> {
        Some(match self {
            AttributeValue::Utf8(s) => Cow::Borrowed(s.as_str()),
            AttributeValue::Printable(s) => Cow::Borrowed(s.as_str()),
            AttributeValue::Ia5(s) => Cow::Borrowed(s.as_str()),
            AttributeValue::Numeric(s) => Cow::Borrowed(s.as_str()),
            AttributeValue::Visible(s) => Cow::Borrowed(s.as_str()),
            AttributeValue::Teletex(s) => Cow::Owned(s.to_text()),
            AttributeValue::Bmp(s) => Cow::Owned(s.to_text()),
            AttributeValue::Universal(s) => Cow::Owned(s.to_text()),
            AttributeValue::Other(_) => return None,
        })
    }
}

impl<'a> Name<'a> {
    /// Every attribute, outermost first.
    pub fn attributes(&self) -> impl Iterator<Item = &AttributeTypeAndValue<'a>> {
        self.0.iter().flat_map(|rdn| rdn.0.iter())
    }

    /// The text of the last attribute of identifier `kind`, the most
    /// specific: `name.get(&oids::COMMON_NAME)`.
    pub fn get(&self, kind: &Oid<'_>) -> Option<Cow<'_, str>> {
        self.attributes().filter(|a| a.kind == *kind).last()?.value.text()
    }

    /// The `commonName`.
    pub fn common_name(&self) -> Option<Cow<'_, str>> {
        self.get(&oids::COMMON_NAME)
    }
}

/// The name as RFC 4514 writes one, most specific first,
/// `CN=parso.example,O=parso tests,C=NL`: the short names of RFC 4514
/// §3, the dotted identifier of any other, a value that is no string as
/// `#` and its bytes in hex (§2.4); `,+"\<>;`, a leading `#` or space and
/// a trailing space escaped by a backslash, a control character as `\`
/// and its two hex digits.
impl fmt::Display for Name<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, rdn) in self.0.iter().rev().enumerate() {
            if i > 0 {
                f.write_str(",")?;
            }
            for (j, a) in rdn.0.iter().enumerate() {
                if j > 0 {
                    f.write_str("+")?;
                }
                let short = [
                    (oids::COMMON_NAME, "CN"),
                    (oids::LOCALITY_NAME, "L"),
                    (oids::STATE_OR_PROVINCE_NAME, "ST"),
                    (oids::ORGANIZATION_NAME, "O"),
                    (oids::ORGANIZATIONAL_UNIT_NAME, "OU"),
                    (oids::COUNTRY_NAME, "C"),
                    (oids::STREET_ADDRESS, "STREET"),
                    (oids::DOMAIN_COMPONENT, "DC"),
                    (oids::USER_ID, "UID"),
                ]
                .into_iter()
                .find(|(o, _)| *o == a.kind);
                match short {
                    Some((_, s)) => f.write_str(s)?,
                    None => write!(f, "{}", a.kind)?,
                }
                f.write_str("=")?;
                match a.value.text() {
                    Some(text) => {
                        for (k, c) in text.chars().enumerate() {
                            let lead = k == 0 && (c == '#' || c == ' ');
                            let trail = k + 1 == text.chars().count() && c == ' ';
                            if c.is_ascii_control() {
                                write!(f, "\\{:02x}", c as u8)?;
                                continue;
                            }
                            if lead || trail || ",+\"\\<>;".contains(c) {
                                f.write_str("\\")?;
                            }
                            write!(f, "{c}")?;
                        }
                    }
                    None => {
                        f.write_str("#")?;
                        let AttributeValue::Other(raw) = &a.value else { unreachable!("a string has text") };
                        for b in raw.0 {
                            write!(f, "{b:02x}")?;
                        }
                    }
                }
            }
        }
        Ok(())
    }
}

// ---------------------------------------------------------------------
// Times.

/// `Validity ::= SEQUENCE { notBefore Time, notAfter Time }`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, ReadDer, WriteDer)]
pub struct Validity {
    pub not_before: Time,
    pub not_after: Time,
}

impl Validity {
    /// Whether `at` is in it, both ends included (RFC 5280 §4.1.2.5).
    pub fn contains(&self, at: SystemTime) -> bool {
        self.not_before.system_time() <= at && at <= self.not_after.system_time()
    }
}

/// `Time ::= CHOICE { utcTime UTCTime, generalTime GeneralizedTime }`
/// (RFC 5280 §4.1.2.5): the moment, and which of the two it was written
/// as. Read from `YYMMDDHHMMSSZ` (a year of two digits, 50 to 99 the
/// 1900s and 00 to 49 the 2000s, §4.1.2.5.1) or `YYYYMMDDHHMMSSZ` (with
/// the fraction of a second X.690 §11.7 allows, and RFC 5280 does not),
/// and nothing else; a date that is no date refused.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub enum Time {
    Utc(SystemTime),
    Generalized(SystemTime),
}

impl Time {
    /// The moment.
    pub fn system_time(&self) -> SystemTime {
        match self {
            Time::Utc(t) | Time::Generalized(t) => *t,
        }
    }

    /// `at` as RFC 5280 §4.1.2.5 has a certificate write it: a `UTCTime`
    /// through 2049, a `GeneralizedTime` from 2050, to the second. A
    /// moment before the year 1 or past 9999 is `None`.
    pub fn from_system_time(at: SystemTime) -> Option<Time> {
        let secs = unix_seconds(at);
        let at = from_unix(secs, 0);
        let (year, ..) = civil(secs.div_euclid(86_400));
        match year {
            1950..=2049 => Some(Time::Utc(at)),
            1..=9999 => Some(Time::Generalized(at)),
            _ => None,
        }
    }

    /// As it is written: `251114230538Z`, `20501114230538Z`.
    pub fn to_text(&self) -> String {
        let (t, utc) = match self {
            Time::Utc(t) => (*t, true),
            Time::Generalized(t) => (*t, false),
        };
        let secs = unix_seconds(t);
        let nanos = match t.duration_since(UNIX_EPOCH) {
            Ok(d) => d.subsec_nanos(),
            Err(e) => (1_000_000_000 - e.duration().subsec_nanos()) % 1_000_000_000,
        };
        let (y, mo, d) = civil(secs.div_euclid(86_400));
        let s = secs.rem_euclid(86_400);
        let mut out = match utc {
            true => format!("{:02}", y.rem_euclid(100)),
            false => format!("{y:04}"),
        };
        out += &format!("{mo:02}{d:02}{:02}{:02}{:02}", s / 3600, s / 60 % 60, s % 60);
        if !utc && nanos != 0 {
            out += &format!(".{nanos:09}").trim_end_matches('0').to_string();
        }
        out.push('Z');
        out
    }
}

/// Seconds since 1970, before it negative, the fraction dropped downward.
fn unix_seconds(at: SystemTime) -> i64 {
    match at.duration_since(UNIX_EPOCH) {
        Ok(d) => d.as_secs() as i64,
        Err(e) => {
            let d = e.duration();
            -(d.as_secs() as i64) - i64::from(d.subsec_nanos() > 0)
        }
    }
}

fn from_unix(secs: i64, nanos: u32) -> SystemTime {
    match secs {
        0.. => UNIX_EPOCH + Duration::new(secs as u64, nanos),
        _ => UNIX_EPOCH - Duration::from_secs(secs.unsigned_abs()) + Duration::from_nanos(u64::from(nanos)),
    }
}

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

/// The moment `text` says, or `None`: digits for the year (two where
/// `utc`, four else), month, day, hour, minute, second, a fraction
/// where not `utc` (no trailing zero), and `Z`.
pub(crate) fn parse_time(text: &str, utc: bool) -> Option<SystemTime> {
    let b = text.as_bytes();
    let year_len = if utc { 2 } else { 4 };
    let digits = |from: usize, n: usize| -> Option<u32> {
        let part = b.get(from..from + n)?;
        part.iter().all(u8::is_ascii_digit).then(|| part.iter().fold(0, |v, d| v * 10 + u32::from(d - b'0')))
    };
    let year = i64::from(digits(0, year_len)?);
    let year = match utc {
        true if year >= 50 => 1900 + year,
        true => 2000 + year,
        false => year,
    };
    let at = year_len;
    let (mo, d, h, mi, s) = (digits(at, 2)?, digits(at + 2, 2)?, digits(at + 4, 2)?, digits(at + 6, 2)?, digits(at + 8, 2)?);
    let mut rest = &b[at + 10..];
    let mut nanos = 0;
    if !utc && rest.first() == Some(&b'.') {
        let frac: Vec<u8> = rest[1..].iter().copied().take_while(u8::is_ascii_digit).collect();
        if frac.is_empty() || frac.len() > 9 || frac.last() == Some(&b'0') {
            return None;
        }
        nanos = frac.iter().fold(0u32, |v, d| v * 10 + u32::from(d - b'0')) * 10u32.pow(9 - frac.len() as u32);
        rest = &rest[1 + frac.len()..];
    }
    if rest != b"Z" || year == 0 || !(1..=12).contains(&mo) || h > 23 || mi > 59 || s > 59 {
        return None;
    }
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let month_days = [31, if leap { 29 } else { 28 }, 31, 30, 31, 30, 31, 31, 30, 31, 30, 31][mo as usize - 1];
    if d == 0 || d > month_days {
        return None;
    }
    let secs = days(year, mo, d) * 86_400 + i64::from(h * 3600 + mi * 60 + s);
    Some(from_unix(secs, nanos))
}

impl UtcTime<'_> {
    /// The moment it says (RFC 5280 §4.1.2.5.1), or `None` where it is
    /// not `YYMMDDHHMMSSZ` of a date.
    pub fn to_system_time(&self) -> Option<SystemTime> {
        parse_time(self.0, true)
    }
}

impl GeneralizedTime<'_> {
    /// The moment it says, or `None` where it is not
    /// `YYYYMMDDHHMMSS[.f]Z` of a date (X.690 §11.7).
    pub fn to_system_time(&self) -> Option<SystemTime> {
        parse_time(self.0, false)
    }
}

impl<'i> Read<'i, Der> for Time {
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        let at = cur.pos();
        let (moment, utc) = if <UtcTime<'_>>::at(cur) {
            (UtcTime::read(cur)?.to_system_time(), true)
        } else if <GeneralizedTime<'_>>::at(cur) {
            (GeneralizedTime::read(cur)?.to_system_time(), false)
        } else {
            return Err(cur.refuse("`Time`, a UTCTime or a GeneralizedTime"));
        };
        match (moment, utc) {
            (Some(t), true) => Ok(Time::Utc(t)),
            (Some(t), false) => Ok(Time::Generalized(t)),
            (None, true) => Err(Error::syntax(at, "a UTCTime of a date, YYMMDDHHMMSSZ (RFC 5280 §4.1.2.5.1)", "another")),
            (None, false) => Err(Error::syntax(at, "a GeneralizedTime of a date, YYYYMMDDHHMMSSZ (X.690 §11.7)", "another")),
        }
    }
}

impl<'i> At<'i> for Time {
    fn at(cur: &Reader<'i>) -> bool {
        cur.at(Tag::UTC_TIME) || cur.at(Tag::GENERALIZED_TIME)
    }
}

impl Write<Der> for Time {
    fn write(&self, out: &mut Writer) -> Result<(), Error> {
        let tag = match self {
            Time::Utc(_) => Tag::UTC_TIME,
            Time::Generalized(_) => Tag::GENERALIZED_TIME,
        };
        let (year, ..) = civil(unix_seconds(match self {
            Time::Utc(t) | Time::Generalized(t) => *t,
        })
        .div_euclid(86_400));
        match (self, year) {
            (Time::Utc(_), 1950..=2049) | (Time::Generalized(_), 1..=9999) => {}
            (Time::Utc(_), _) => return Err(Error::custom("a UTCTime holds the years 1950 to 2049")),
            (Time::Generalized(_), _) => return Err(Error::custom("a GeneralizedTime holds the years 1 to 9999")),
        }
        out.primitive(tag, self.to_text().as_bytes())
    }
}

// ---------------------------------------------------------------------
// Extensions.

/// `Extension ::= SEQUENCE { extnID OBJECT IDENTIFIER, critical BOOLEAN
/// DEFAULT FALSE, extnValue OCTET STRING }` (RFC 5280 §4.1.2.9): the
/// value its DER, which [`Extension::value_as`] reads.
#[derive(Clone, Debug, PartialEq, ReadDer, WriteDer)]
pub struct Extension<'a> {
    pub id: Oid<'a>,
    #[der(default)]
    pub critical: bool,
    pub value: OctetString<'a>,
}

impl<'a> Extension<'a> {
    /// Its value read as `T`, borrowed from the certificate.
    pub fn value_as<T: Read<'a, Der>>(&self) -> Result<T, Error> {
        match &self.value.0 {
            Cow::Borrowed(bytes) => crate::read(bytes),
            Cow::Owned(_) => Err(Error::custom("an extension's value is read where it is borrowed from the certificate")),
        }
    }
}

/// `BasicConstraints ::= SEQUENCE { cA BOOLEAN DEFAULT FALSE,
/// pathLenConstraint INTEGER (0..MAX) OPTIONAL }` (RFC 5280 §4.2.1.9).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, ReadDer, WriteDer)]
pub struct BasicConstraints {
    #[der(default)]
    pub ca: bool,
    pub path_len: Option<u64>,
}

/// `KeyUsage ::= BIT STRING { digitalSignature (0), …, decipherOnly (8) }`
/// (RFC 5280 §4.2.1.3): bit `n` is `1 << n` here. Written with no
/// trailing zero bit, as DER has a named bit list (X.690 §11.2.2).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub struct KeyUsage(pub u16);

impl KeyUsage {
    pub const DIGITAL_SIGNATURE: u16 = 1 << 0;
    pub const NON_REPUDIATION: u16 = 1 << 1;
    pub const KEY_ENCIPHERMENT: u16 = 1 << 2;
    pub const DATA_ENCIPHERMENT: u16 = 1 << 3;
    pub const KEY_AGREEMENT: u16 = 1 << 4;
    pub const KEY_CERT_SIGN: u16 = 1 << 5;
    pub const CRL_SIGN: u16 = 1 << 6;
    pub const ENCIPHER_ONLY: u16 = 1 << 7;
    pub const DECIPHER_ONLY: u16 = 1 << 8;

    pub fn has(&self, bit: u16) -> bool {
        self.0 & bit != 0
    }
}

impl<'i> Read<'i, Der> for KeyUsage {
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        let at = cur.pos();
        let bits = BitString::read(cur)?;
        // DER drops a named bit list's trailing zero bits, and says how many
        // of the last byte's are no bits: as many as it ends in zeros.
        if bits.bytes.len() > 2 || bits.bytes.last().is_some_and(|last| u32::from(bits.unused) != last.trailing_zeros()) {
            return Err(Error::syntax(at, "a KeyUsage of nine bits at most, its last bit set (X.690 §11.2.2)", "another"));
        }
        let mut n = 0u16;
        for (i, b) in bits.bytes.iter().enumerate() {
            for k in 0..8 {
                if b & (0x80 >> k) != 0 {
                    n |= 1 << (8 * i + k);
                }
            }
        }
        Ok(KeyUsage(n))
    }
}

impl<'i> At<'i> for KeyUsage {
    fn at(cur: &Reader<'i>) -> bool {
        cur.at(Tag::BIT_STRING)
    }
}

impl Write<Der> for KeyUsage {
    fn write(&self, out: &mut Writer) -> Result<(), Error> {
        let used = 16 - self.0.leading_zeros() as usize;
        let mut bytes = vec![0u8; used.div_ceil(8)];
        for k in 0..used {
            if self.0 & (1 << k) != 0 {
                bytes[k / 8] |= 0x80 >> (k % 8);
            }
        }
        let unused = (8 * bytes.len() - used) as u8;
        BitString { unused, bytes: Cow::Owned(bytes) }.write(out)
    }
}

/// `OtherName ::= SEQUENCE { type-id OBJECT IDENTIFIER, value [0]
/// EXPLICIT ANY DEFINED BY type-id }`.
#[derive(Clone, Debug, PartialEq, ReadDer, WriteDer)]
pub struct OtherName<'a> {
    pub type_id: Oid<'a>,
    #[der(explicit = 0)]
    pub value: Raw<'a>,
}

/// `GeneralName` (RFC 5280 §4.2.1.6), of a module of IMPLICIT tags: a
/// directory name under its tag explicitly, `Name` being a CHOICE. An
/// `x400Address` or an `ediPartyName`, which no one uses, is its bytes.
#[derive(Clone, Debug, PartialEq, ReadDer, WriteDer)]
pub enum GeneralName<'a> {
    #[der(implicit = 0)]
    Other(OtherName<'a>),
    #[der(implicit = 1)]
    Rfc822(Ia5String<'a>),
    #[der(implicit = 2)]
    Dns(Ia5String<'a>),
    #[der(explicit = 4)]
    Directory(Name<'a>),
    #[der(implicit = 6)]
    Uri(Ia5String<'a>),
    #[der(implicit = 7)]
    Ip(OctetString<'a>),
    #[der(implicit = 8)]
    Registered(Oid<'a>),
    Unknown(Raw<'a>),
}

/// As OpenSSL prints one: `DNS:example.com`, `IP Address:192.0.2.1`,
/// `email:…`, `URI:…`, `DirName:…`, `Registered ID:…`, `othername:…`.
impl fmt::Display for GeneralName<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            GeneralName::Other(o) => write!(f, "othername:{}", o.type_id),
            GeneralName::Rfc822(s) => write!(f, "email:{s}"),
            GeneralName::Dns(s) => write!(f, "DNS:{s}"),
            GeneralName::Directory(n) => write!(f, "DirName:{n}"),
            GeneralName::Uri(s) => write!(f, "URI:{s}"),
            GeneralName::Ip(ip) => match ip.0.len() {
                4 => write!(f, "IP Address:{}", std::net::Ipv4Addr::from(<[u8; 4]>::try_from(&ip.0[..]).expect("four"))),
                16 => write!(f, "IP Address:{}", std::net::Ipv6Addr::from(<[u8; 16]>::try_from(&ip.0[..]).expect("sixteen"))),
                _ => write!(f, "IP Address:<{} bytes>", ip.0.len()),
            },
            GeneralName::Registered(o) => write!(f, "Registered ID:{o}"),
            GeneralName::Unknown(r) => write!(f, "<unsupported {} bytes>", r.0.len()),
        }
    }
}

impl OwnTag for Time {}
impl OwnTag for KeyUsage {}

// ---------------------------------------------------------------------
// PEM.

/// PEM, RFC 7468: DER as base64 between `-----BEGIN LABEL-----` and
/// `-----END LABEL-----` lines.
pub mod pem {
    use crate::Error;

    const ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

    /// `der` as PEM under `label`: base64 in lines of 64 characters
    /// (RFC 7468 §2), each ended by a line feed.
    pub fn encode(label: &str, der: &[u8]) -> String {
        let mut b64 = String::with_capacity(der.len().div_ceil(3) * 4);
        for chunk in der.chunks(3) {
            let n = chunk.iter().enumerate().fold(0u32, |n, (i, b)| n | u32::from(*b) << (16 - 8 * i));
            for k in 0..4 {
                b64.push(if k <= chunk.len() { ALPHABET[(n >> (18 - 6 * k) & 0x3F) as usize] as char } else { '=' });
            }
        }
        let mut out = format!("-----BEGIN {label}-----\n");
        for line in b64.as_bytes().chunks(64) {
            out.push_str(std::str::from_utf8(line).expect("ASCII"));
            out.push('\n');
        }
        out + &format!("-----END {label}-----\n")
    }

    /// Every block of `text`, in order: its label and its bytes. Text
    /// outside the blocks is passed over (RFC 7468 §2: "explanatory
    /// text"); inside, white space is (§3, the lax reading), and the
    /// base64 is held to its alphabet and its padding, the bits under
    /// the padding zero. An `END` of another label, a block not ended,
    /// or base64 that is not, is an error at its line.
    pub fn decode(text: &str) -> Result<Vec<(String, Vec<u8>)>, Error> {
        let mut out = Vec::new();
        let mut open: Option<(String, String, usize)> = None;
        for (n, line) in text.lines().enumerate() {
            let line = line.trim();
            let label = |prefix: &str| line.strip_prefix(prefix).and_then(|l| l.strip_suffix("-----")).map(str::to_owned);
            match (&mut open, label("-----BEGIN "), label("-----END ")) {
                (None, Some(l), _) => open = Some((l, String::new(), n)),
                (None, ..) => {}
                (Some((l, body, _)), _, Some(end)) => {
                    if *l != end {
                        return Err(Error::custom(format!("line {}: `END {end}` closes `BEGIN {l}`", n + 1)));
                    }
                    let bytes = base64(body).ok_or_else(|| Error::custom(format!("line {}: the block is not base64", n + 1)))?;
                    out.push((std::mem::take(l), bytes));
                    open = None;
                }
                (Some(_), Some(_), _) => return Err(Error::custom(format!("line {}: a block begun inside another", n + 1))),
                (Some((_, body, _)), None, None) => body.extend(line.chars().filter(|c| !c.is_whitespace())),
            }
        }
        match open {
            Some((l, _, n)) => Err(Error::custom(format!("line {}: `BEGIN {l}` is not ended", n + 1))),
            None => Ok(out),
        }
    }

    /// The one block of `label` in `text`: an error where there is none,
    /// or more than one.
    pub fn decode_one(text: &str, label: &str) -> Result<Vec<u8>, Error> {
        let mut found = decode(text)?.into_iter().filter(|(l, _)| l == label);
        match (found.next(), found.next()) {
            (Some((_, bytes)), None) => Ok(bytes),
            (None, _) => Err(Error::custom(format!("no `{label}` block"))),
            (Some(_), Some(_)) => Err(Error::custom(format!("more than one `{label}` block"))),
        }
    }

    fn base64(text: &str) -> Option<Vec<u8>> {
        let b = text.as_bytes();
        if b.len() % 4 != 0 {
            return None;
        }
        let pad = b.iter().rev().take_while(|&&c| c == b'=').count();
        if pad > 2 {
            return None;
        }
        let mut out = Vec::with_capacity(b.len() / 4 * 3);
        for (q, quad) in b.chunks(4).enumerate() {
            let last = q + 1 == b.len() / 4;
            let mut n = 0u32;
            for (k, &c) in quad.iter().enumerate() {
                let six = match c {
                    b'=' if last && k >= 4 - pad => 0,
                    _ => ALPHABET.iter().position(|&a| a == c)? as u32,
                };
                n |= six << (18 - 6 * k);
            }
            let keep = if last { 3 - pad } else { 3 };
            // The bits under the padding are zero, so one text is one value.
            if last && n & ((1 << (8 * (3 - keep))) - 1) != 0 {
                return None;
            }
            out.extend_from_slice(&n.to_be_bytes()[1..1 + keep]);
        }
        Some(out)
    }
}
