//! The well-known types, `google.protobuf`'s, as `include_proto!` makes
//! them: a `.proto` that imports `google/protobuf/timestamp.proto` and the
//! rest has its fields of these types, which are here and made once.
//!
//! Strings and bytes borrow the input, as `include_proto!` has them; the
//! same types owning theirs are in [`owned`]. A type of no strings is
//! the same in both.
//!
//! ```
//! use parso_protobuf::wkt::{Any, Timestamp};
//! let at = Timestamp { seconds: 1_700_000_000, nanos: 5 };
//! let value = parso_protobuf::write(&at);
//! let any = Any { type_url: "type.googleapis.com/google.protobuf.Timestamp", value: &value };
//! let bytes = parso_protobuf::write(&any);
//! let back: Any = parso_protobuf::read(&bytes)?;
//! assert_eq!(parso_protobuf::read::<Timestamp>(back.value)?, at);
//! assert_eq!(std::time::SystemTime::try_from(at).ok(), std::time::UNIX_EPOCH.checked_add(std::time::Duration::new(1_700_000_000, 5)));
//! # Ok::<(), parso_protobuf::Error>(())
//! ```

crate::__well_known!();

#[doc(inline)]
pub use self::google::protobuf::*;

/// The well-known types, a string a `String` and bytes a `Vec<u8>`: what
/// `include_proto!(…, owned)` refers to.
pub mod owned {
    crate::__well_known!(owned);

    #[doc(inline)]
    pub use self::google::protobuf::*;
}

/// What a [`Timestamp`] or a [`Duration`] is refused as a Rust time for:
/// out of the range of the one it is turned into, or nanoseconds that
/// are no part of a second.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct OutOfRange;

impl std::fmt::Display for OutOfRange {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("a time out of range, or nanoseconds that are no part of a second")
    }
}

impl std::error::Error for OutOfRange {}

impl TryFrom<Timestamp> for std::time::SystemTime {
    type Error = OutOfRange;

    fn try_from(at: Timestamp) -> Result<Self, OutOfRange> {
        if !(0..1_000_000_000).contains(&at.nanos) {
            return Err(OutOfRange);
        }
        let epoch = std::time::UNIX_EPOCH;
        let whole = match at.seconds >= 0 {
            true => epoch.checked_add(std::time::Duration::from_secs(at.seconds as u64)),
            false => epoch.checked_sub(std::time::Duration::from_secs(at.seconds.unsigned_abs())),
        };
        whole.and_then(|t| t.checked_add(std::time::Duration::from_nanos(at.nanos as u64))).ok_or(OutOfRange)
    }
}

impl TryFrom<std::time::SystemTime> for Timestamp {
    type Error = OutOfRange;

    fn try_from(at: std::time::SystemTime) -> Result<Self, OutOfRange> {
        Ok(match at.duration_since(std::time::UNIX_EPOCH) {
            Ok(after) => Timestamp { seconds: i64::try_from(after.as_secs()).map_err(|_| OutOfRange)?, nanos: after.subsec_nanos() as i32 },
            Err(before) => {
                let before = before.duration();
                let seconds = i64::try_from(before.as_secs()).map_err(|_| OutOfRange)?;
                match before.subsec_nanos() {
                    0 => Timestamp { seconds: -seconds, nanos: 0 },
                    n => Timestamp { seconds: -seconds - 1, nanos: (1_000_000_000 - n) as i32 },
                }
            }
        })
    }
}

impl TryFrom<Duration> for std::time::Duration {
    type Error = OutOfRange;

    /// A duration that is not negative.
    fn try_from(d: Duration) -> Result<Self, OutOfRange> {
        if d.seconds < 0 || !(0..1_000_000_000).contains(&d.nanos) {
            return Err(OutOfRange);
        }
        Ok(std::time::Duration::new(d.seconds as u64, d.nanos as u32))
    }
}

impl TryFrom<std::time::Duration> for Duration {
    type Error = OutOfRange;

    fn try_from(d: std::time::Duration) -> Result<Self, OutOfRange> {
        Ok(Duration { seconds: i64::try_from(d.as_secs()).map_err(|_| OutOfRange)?, nanos: d.subsec_nanos() as i32 })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_time_before_the_epoch_has_nanoseconds_forward() {
        let before = std::time::UNIX_EPOCH - std::time::Duration::new(1, 250);
        let at = Timestamp::try_from(before).unwrap();
        assert_eq!(at, Timestamp { seconds: -2, nanos: 999_999_750 });
        assert_eq!(std::time::SystemTime::try_from(at), Ok(before));
        assert_eq!(std::time::Duration::try_from(Duration { seconds: -1, nanos: 0 }), Err(OutOfRange));
    }
}
