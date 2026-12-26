//! [`Datetime`]: TOML's four kinds of date and time, each of parts the
//! format writes.

use crate::Error;
use std::fmt;

/// What the format calls an offset date-time, a local date-time, a local
/// date and a local time: one of the four, so none is of no parts, and
/// only a date and a time have an offset.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Datetime {
    OffsetDateTime(Date, Time, Offset),
    LocalDateTime(Date, Time),
    LocalDate(Date),
    LocalTime(Time),
}

/// A day of the calendar, in the years 0 to 9999.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Date {
    year: u16,
    month: u8,
    day: u8,
}

/// A time of day, to the nanosecond; a leap second is second 60.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Time {
    hour: u8,
    minute: u8,
    second: u8,
    nanosecond: u32,
}

/// A time's offset from UTC: [`Offset::Z`], or minutes east of it, less
/// than a day either way.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Offset(Option<i16>);

impl Datetime {
    pub fn date(&self) -> Option<Date> {
        match *self {
            Datetime::OffsetDateTime(date, ..) | Datetime::LocalDateTime(date, _) | Datetime::LocalDate(date) => Some(date),
            Datetime::LocalTime(_) => None,
        }
    }

    pub fn time(&self) -> Option<Time> {
        match *self {
            Datetime::OffsetDateTime(_, time, _) | Datetime::LocalDateTime(_, time) | Datetime::LocalTime(time) => Some(time),
            Datetime::LocalDate(_) => None,
        }
    }

    pub fn offset(&self) -> Option<Offset> {
        match *self {
            Datetime::OffsetDateTime(_, _, offset) => Some(offset),
            _ => None,
        }
    }
}

impl Date {
    /// The day, if the calendar has it and the year is at most 9999.
    pub fn new(year: u16, month: u8, day: u8) -> Option<Date> {
        let days = parso_format::time::month_days(i64::from(year), u32::from(month));
        (year <= 9999 && day >= 1 && u32::from(day) <= days).then_some(Date { year, month, day })
    }
    pub fn year(&self) -> u16 {
        self.year
    }
    pub fn month(&self) -> u8 {
        self.month
    }
    pub fn day(&self) -> u8 {
        self.day
    }
}

impl Time {
    /// The time, if the hour is under 24, the minute under 60, the second
    /// at most 60 and the nanosecond under a second.
    pub fn new(hour: u8, minute: u8, second: u8, nanosecond: u32) -> Option<Time> {
        (hour < 24 && minute < 60 && second <= 60 && nanosecond < 1_000_000_000).then_some(Time { hour, minute, second, nanosecond })
    }
    pub fn hour(&self) -> u8 {
        self.hour
    }
    pub fn minute(&self) -> u8 {
        self.minute
    }
    pub fn second(&self) -> u8 {
        self.second
    }
    pub fn nanosecond(&self) -> u32 {
        self.nanosecond
    }
}

impl Offset {
    /// `Z`: UTC itself.
    pub const Z: Offset = Offset(None);

    /// `+hh:mm` or `-hh:mm`, in minutes, if less than a day.
    pub fn minutes(minutes: i16) -> Option<Offset> {
        (minutes.unsigned_abs() < 1440).then_some(Offset(Some(minutes)))
    }

    /// The minutes east of UTC; `None` for [`Offset::Z`].
    pub fn as_minutes(&self) -> Option<i16> {
        self.0
    }
}

/// Two digits at `at`, which the lexer has seen are digits.
fn two(text: &[u8], at: usize) -> u8 {
    (text[at] - b'0') * 10 + (text[at + 1] - b'0')
}

impl Date {
    /// `yyyy-mm-dd`, by the lexer; refused for a day the calendar has not.
    fn parse(text: &[u8], at: usize) -> Result<Date, Error> {
        let year = u16::from(two(text, 0)) * 100 + u16::from(two(text, 2));
        let (month, day) = (two(text, 5), two(text, 8));
        let days = match parso_format::time::month_days(i64::from(year), u32::from(month)) {
            0 => return Err(Error::range(at + 5, format!("{month:02}"), "a month, 01 to 12")),
            days => days as u8,
        };
        if day == 0 || day > days {
            return Err(Error::range(at + 8, format!("{day:02}"), format!("a day of {year:04}-{month:02}, 01 to {days}")));
        }
        Ok(Date { year, month, day })
    }
}

impl Time {
    /// `hh:mm`, `hh:mm:ss` or `hh:mm:ss.fraction` at the start of `text`,
    /// and how long it was.
    fn parse(text: &[u8], at: usize) -> Result<(Time, usize), Error> {
        let (hour, minute) = (two(text, 0), two(text, 3));
        let (mut second, mut nanosecond, mut len) = (0, 0u32, 5);
        if text.get(5) == Some(&b':') {
            second = two(text, 6);
            len = 8;
            if text.get(8) == Some(&b'.') {
                let digits = text[9..].iter().take_while(|b| b.is_ascii_digit()).count();
                // What is past the ninth digit is dropped.
                for place in 0..9 {
                    let digit = if place < digits { text[9 + place] - b'0' } else { 0 };
                    nanosecond = nanosecond * 10 + u32::from(digit);
                }
                len = 9 + digits;
            }
        }
        if hour > 23 {
            return Err(Error::range(at, format!("{hour:02}"), "an hour, 00 to 23"));
        }
        if minute > 59 {
            return Err(Error::range(at + 3, format!("{minute:02}"), "a minute, 00 to 59"));
        }
        if second > 60 {
            return Err(Error::range(at + 6, format!("{second:02}"), "a second, 00 to 60"));
        }
        Ok((Time { hour, minute, second, nanosecond }, len))
    }
}

impl Offset {
    /// `Z`, `z`, `+hh:mm` or `-hh:mm`, the whole of `text`.
    fn parse(text: &[u8], at: usize) -> Result<Offset, Error> {
        if matches!(text, b"Z" | b"z") {
            return Ok(Offset::Z);
        }
        let (hours, minutes) = (two(text, 1), two(text, 4));
        if hours > 23 {
            return Err(Error::range(at + 1, format!("{hours:02}"), "an offset's hours, 00 to 23"));
        }
        if minutes > 59 {
            return Err(Error::range(at + 4, format!("{minutes:02}"), "an offset's minutes, 00 to 59"));
        }
        let total = i16::from(hours) * 60 + i16::from(minutes);
        Ok(Offset(Some(if text[0] == b'-' { -total } else { total })))
    }
}

impl Datetime {
    /// A date's token, a time's, or the two with `T`, `t` or a space
    /// between and an offset after; `at` is where `text` stands.
    pub(crate) fn parse(text: &str, at: usize) -> Result<Datetime, Error> {
        let bytes = text.as_bytes();
        if bytes.get(2) == Some(&b':') {
            let (time, _) = Time::parse(bytes, at)?;
            return Ok(Datetime::LocalTime(time));
        }
        let date = Date::parse(bytes, at)?;
        if bytes.len() == 10 {
            return Ok(Datetime::LocalDate(date));
        }
        let (time, len) = Time::parse(&bytes[11..], at + 11)?;
        Ok(match &bytes[11 + len..] {
            [] => Datetime::LocalDateTime(date, time),
            offset => Datetime::OffsetDateTime(date, time, Offset::parse(offset, at + 11 + len)?),
        })
    }
}

impl fmt::Display for Date {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:04}-{:02}-{:02}", self.year, self.month, self.day)
    }
}

impl fmt::Display for Time {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:02}:{:02}:{:02}", self.hour, self.minute, self.second)?;
        if self.nanosecond != 0 {
            let fraction = format!("{:09}", self.nanosecond);
            write!(f, ".{}", fraction.trim_end_matches('0'))?;
        }
        Ok(())
    }
}

impl fmt::Display for Offset {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self.0 {
            None => f.write_str("Z"),
            Some(minutes) => {
                let (sign, minutes) = if minutes < 0 { ('-', -minutes) } else { ('+', minutes) };
                write!(f, "{sign}{:02}:{:02}", minutes / 60, minutes % 60)
            }
        }
    }
}

/// As the format writes one, `T` between a date and a time.
impl fmt::Display for Datetime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Datetime::OffsetDateTime(date, time, offset) => write!(f, "{date}T{time}{offset}"),
            Datetime::LocalDateTime(date, time) => write!(f, "{date}T{time}"),
            Datetime::LocalDate(date) => write!(f, "{date}"),
            Datetime::LocalTime(time) => write!(f, "{time}"),
        }
    }
}
