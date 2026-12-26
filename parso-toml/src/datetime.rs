//! [`Datetime`]: TOML's four kinds of date and time, which are one type
//! with the parts a value has.

use crate::Error;
use std::fmt;

/// A date, a time, or both, and for both an offset or none: what the
/// format calls an offset date-time, a local date-time, a local date
/// and a local time.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Datetime {
    pub date: Option<Date>,
    pub time: Option<Time>,
    /// Where the time is from UTC. Only a date and a time have one.
    pub offset: Option<Offset>,
}

/// A day of the calendar.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Date {
    pub year: u16,
    pub month: u8,
    pub day: u8,
}

/// A time of day, to the nanosecond; a leap second is `second: 60`.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub struct Time {
    pub hour: u8,
    pub minute: u8,
    pub second: u8,
    pub nanosecond: u32,
}

/// A time's offset from UTC.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash)]
pub enum Offset {
    /// `Z`: UTC itself.
    Z,
    /// `+hh:mm` or `-hh:mm`, in minutes.
    Minutes(i16),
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
        let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
        let days = match month {
            1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
            4 | 6 | 9 | 11 => 30,
            2 if leap => 29,
            2 => 28,
            _ => return Err(Error::at(at + 5, format!("a month is 01 to 12, and this is {month:02}"))),
        };
        if day == 0 || day > days {
            return Err(Error::at(at + 8, format!("{year:04}-{month:02} has {days} days, and this is day {day:02}")));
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
            return Err(Error::at(at, format!("an hour is 00 to 23, and this is {hour:02}")));
        }
        if minute > 59 {
            return Err(Error::at(at + 3, format!("a minute is 00 to 59, and this is {minute:02}")));
        }
        if second > 60 {
            return Err(Error::at(at + 6, format!("a second is 00 to 60, and this is {second:02}")));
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
            return Err(Error::at(at + 1, format!("an offset's hours are 00 to 23, and these are {hours:02}")));
        }
        if minutes > 59 {
            return Err(Error::at(at + 4, format!("an offset's minutes are 00 to 59, and these are {minutes:02}")));
        }
        let total = i16::from(hours) * 60 + i16::from(minutes);
        Ok(Offset::Minutes(if text[0] == b'-' { -total } else { total }))
    }
}

impl Datetime {
    /// A date's token, a time's, or the two with `T`, `t` or a space
    /// between and an offset after; `at` is where `text` stands.
    pub(crate) fn parse(text: &str, at: usize) -> Result<Datetime, Error> {
        let bytes = text.as_bytes();
        if bytes.get(2) == Some(&b':') {
            let (time, _) = Time::parse(bytes, at)?;
            return Ok(Datetime { date: None, time: Some(time), offset: None });
        }
        let date = Some(Date::parse(bytes, at)?);
        if bytes.len() == 10 {
            return Ok(Datetime { date, time: None, offset: None });
        }
        let (time, len) = Time::parse(&bytes[11..], at + 11)?;
        let offset = match &bytes[11 + len..] {
            [] => None,
            offset => Some(Offset::parse(offset, at + 11 + len)?),
        };
        Ok(Datetime { date, time: Some(time), offset })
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
        match *self {
            Offset::Z => f.write_str("Z"),
            Offset::Minutes(minutes) => {
                let (sign, minutes) = if minutes < 0 { ('-', -minutes) } else { ('+', minutes) };
                write!(f, "{sign}{:02}:{:02}", minutes / 60, minutes % 60)
            }
        }
    }
}

/// As the format writes one, `T` between a date and a time.
impl fmt::Display for Datetime {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if let Some(date) = self.date {
            write!(f, "{date}")?;
        }
        if let Some(time) = self.time {
            if self.date.is_some() {
                f.write_str("T")?;
            }
            write!(f, "{time}")?;
        }
        if let Some(offset) = self.offset {
            write!(f, "{offset}")?;
        }
        Ok(())
    }
}
