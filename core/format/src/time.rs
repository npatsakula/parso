//! The calendar and the clock as the formats that hold a moment count
//! them: a date of the proleptic Gregorian calendar as days since
//! 1970-01-01, and a `SystemTime` as seconds since 1970 and the
//! nanoseconds past them.

use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// How many days month `m` of `year` has, 1 to 12; 0 for a month that is
/// none.
pub const fn month_days(year: i64, m: u32) -> u32 {
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    match m {
        2 if leap => 29,
        2 => 28,
        4 | 6 | 9 | 11 => 30,
        1..=12 => 31,
        _ => 0,
    }
}

/// Days since 1970-01-01 of the date `y`-`m`-`d`, before it negative.
pub const fn days_from_civil(y: i64, m: u32, d: u32) -> i64 {
    let y = if m <= 2 { y as i128 - 1 } else { y as i128 };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m as i128 + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d as i128 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe - 719_468;
    if days < i64::MIN as i128 {
        i64::MIN
    } else if days > i64::MAX as i128 {
        i64::MAX
    } else {
        days as i64
    }
}

/// The date, year, month and day, of a count of [`days_from_civil`].
pub const fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z as i128 + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    ((yoe + era * 400 + (m <= 2) as i128) as i64, m, d)
}

/// `at` as seconds since 1970, before it negative, and the nanoseconds
/// past them, below a second: a moment before 1970 is a second earlier
/// and the nanoseconds forward from it. `None` past what 64 bits of
/// seconds hold.
pub fn to_unix(at: SystemTime) -> Option<(i64, u32)> {
    match at.duration_since(UNIX_EPOCH) {
        Ok(d) => Some((i64::try_from(d.as_secs()).ok()?, d.subsec_nanos())),
        Err(e) => {
            let d = e.duration();
            let secs = i64::try_from(d.as_secs()).ok()?.checked_neg()?;
            match d.subsec_nanos() {
                0 => Some((secs, 0)),
                n => Some((secs.checked_sub(1)?, 1_000_000_000 - n)),
            }
        }
    }
}

/// The moment `secs` since 1970 and `nanos` past them say, or `None`
/// where a `SystemTime` does not reach it.
pub fn from_unix(secs: i64, nanos: u32) -> Option<SystemTime> {
    if nanos >= 1_000_000_000 {
        return None;
    }
    let whole = match secs {
        0.. => UNIX_EPOCH.checked_add(Duration::from_secs(secs as u64)),
        _ => UNIX_EPOCH.checked_sub(Duration::from_secs(secs.unsigned_abs())),
    };
    whole?.checked_add(Duration::from_nanos(u64::from(nanos)))
}

/// `secs` since 1970 and `nanos` past them as RFC 3339 writes them, in
/// UTC: `2012-12-24T12:15:30.501Z`, a fraction of a second only where
/// there is one, its trailing zeros dropped. `None` before the year 0 or
/// past 9999, which it has no digits for.
pub fn to_rfc3339(secs: i64, nanos: u32) -> Option<String> {
    if nanos >= 1_000_000_000 {
        return None;
    }
    let (y, mo, d) = civil_from_days(secs.div_euclid(86_400));
    if !(0..=9999).contains(&y) {
        return None;
    }
    let s = secs.rem_euclid(86_400);
    let mut out = format!("{y:04}-{mo:02}-{d:02}T{:02}:{:02}:{:02}", s / 3600, s / 60 % 60, s % 60);
    if nanos != 0 {
        out += format!(".{nanos:09}").trim_end_matches('0');
    }
    out.push('Z');
    Some(out)
}

/// The moment RFC 3339 text says, as seconds since 1970 and the
/// nanoseconds past them: `YYYY-MM-DDTHH:MM:SS`, a fraction of a second
/// (cut to the nanosecond), and `Z` or an offset `±HH:MM`; `T` and `Z`
/// in either case.
pub fn from_rfc3339(text: &str) -> Option<(i64, u32)> {
    let b = text.as_bytes();
    let digits = |from: usize, n: usize| -> Option<i64> {
        let part = b.get(from..from + n)?;
        part.iter().all(u8::is_ascii_digit).then(|| part.iter().fold(0, |v, d| v * 10 + i64::from(d - b'0')))
    };
    let sep = |at: usize, c: &[u8]| b.get(at).is_some_and(|x| c.contains(x));
    if !(sep(4, b"-") && sep(7, b"-") && sep(10, b"Tt") && sep(13, b":") && sep(16, b":")) {
        return None;
    }
    let (y, mo, d) = (digits(0, 4)?, digits(5, 2)?, digits(8, 2)?);
    let (h, mi, s) = (digits(11, 2)?, digits(14, 2)?, digits(17, 2)?);
    if d < 1 || d > i64::from(month_days(y, mo as u32)) || h > 23 || mi > 59 || s > 59 {
        return None;
    }
    let mut at = 19;
    let mut nanos = 0;
    if b.get(at) == Some(&b'.') {
        let frac = b[at + 1..].iter().take_while(|c| c.is_ascii_digit()).count();
        if frac == 0 {
            return None;
        }
        for (k, c) in b[at + 1..at + 1 + frac.min(9)].iter().enumerate() {
            nanos += u32::from(c - b'0') * 10u32.pow(8 - k as u32);
        }
        at += 1 + frac;
    }
    let offset = match &b[at..] {
        b"Z" | b"z" => 0,
        [sign @ (b'+' | b'-'), _, _, b':', _, _] => {
            let (oh, om) = (digits(at + 1, 2)?, digits(at + 4, 2)?);
            if oh > 23 || om > 59 {
                return None;
            }
            (oh * 60 + om) * 60 * if *sign == b'-' { -1 } else { 1 }
        }
        _ => return None,
    };
    Some((days_from_civil(y, mo as u32, d as u32) * 86_400 + h * 3600 + mi * 60 + s - offset, nanos))
}

/// `at` as RFC 3339 text, [`to_rfc3339`], or why it has none.
pub fn system_time_text(at: std::time::SystemTime) -> Result<String, String> {
    to_unix(at).and_then(|(s, n)| to_rfc3339(s, n)).ok_or_else(|| format!("{at:?} is outside the years 0 to 9999, which RFC 3339 writes"))
}

/// The moment RFC 3339 `text` says, [`from_rfc3339`], or why it is none.
pub fn system_time_of(text: &str) -> Result<SystemTime, String> {
    from_rfc3339(text).and_then(|(s, n)| from_unix(s, n)).ok_or_else(|| format!("expected an RFC 3339 date and time, found {text:?}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn days_and_dates_are_one_another() {
        for z in (-800_000..800_000).step_by(37) {
            let (y, m, d) = civil_from_days(z);
            assert!((1..=month_days(y, m)).contains(&d));
            assert_eq!(days_from_civil(y, m, d), z);
        }
        assert_eq!(civil_from_days(0), (1970, 1, 1));
        assert_eq!((month_days(2000, 2), month_days(1900, 2), month_days(2024, 13)), (29, 28, 0));
    }

    #[test]
    fn a_moment_is_seconds_and_nanoseconds() {
        for (secs, nanos) in [(0, 0), (1, 5), (-1, 999_999_999), (-2, 1), (1_700_000_000, 123)] {
            assert_eq!(to_unix(from_unix(secs, nanos).unwrap()), Some((secs, nanos)));
        }
        assert_eq!(to_unix(UNIX_EPOCH - Duration::from_nanos(1)), Some((-1, 999_999_999)));
    }

    #[test]
    fn a_moment_is_rfc_3339_text_to_the_nanosecond() {
        for (secs, nanos, text) in [(0, 0, "1970-01-01T00:00:00Z"), (1_356_351_330, 501_000_000, "2012-12-24T12:15:30.501Z"), (-1, 1, "1969-12-31T23:59:59.000000001Z")] {
            assert_eq!(to_rfc3339(secs, nanos).as_deref(), Some(text));
            assert_eq!(from_rfc3339(text), Some((secs, nanos)));
        }
        assert_eq!(from_rfc3339("2012-12-24t13:15:30.5012345678+01:00"), Some((1_356_351_330, 501_234_567)));
        assert_eq!((from_rfc3339("2012-02-30T00:00:00Z"), from_rfc3339("2012-12-24T12:15:30")), (None, None));
    }

    #[test]
    fn invalid_nanos_and_extreme_days_are_handled_safely() {
        assert_eq!(from_unix(0, 1_000_000_000), None);
        assert_eq!(from_unix(0, u32::MAX), None);
        assert_eq!(to_rfc3339(0, 1_000_000_000), None);
        assert_eq!(to_rfc3339(0, u32::MAX), None);
        let _ = civil_from_days(i64::MIN);
        let _ = civil_from_days(i64::MAX);
        assert_eq!(days_from_civil(i64::MAX, 1, 1), i64::MAX);
        assert_eq!(days_from_civil(i64::MIN, 1, 1), i64::MIN);
    }
}
