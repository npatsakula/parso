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
    let y = if m <= 2 { y - 1 } else { y };
    let era = y.div_euclid(400);
    let yoe = y - era * 400;
    let mp = (m as i64 + 9) % 12;
    let doy = (153 * mp + 2) / 5 + d as i64 - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    era * 146_097 + doe - 719_468
}

/// The date, year, month and day, of a count of [`days_from_civil`].
pub const fn civil_from_days(z: i64) -> (i64, u32, u32) {
    let z = z + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z - era * 146_097;
    let yoe = (doe - doe / 1460 + doe / 36_524 - doe / 146_096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    (yoe + era * 400 + (m <= 2) as i64, m, d)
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
    let whole = match secs {
        0.. => UNIX_EPOCH.checked_add(Duration::from_secs(secs as u64)),
        _ => UNIX_EPOCH.checked_sub(Duration::from_secs(secs.unsigned_abs())),
    };
    whole?.checked_add(Duration::from_nanos(u64::from(nanos)))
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
}
