//! What MessagePack's tests share with the other formats': the refusal a
//! read's error is said by.

use parso_msgpack::{read, Msgpack, Read};
use std::fmt::Debug;

/// `read::<T>` of `bytes`, refused: the error, said.
pub fn refusal<'i, T: Read<'i, Msgpack> + Debug>(bytes: &'i [u8]) -> String {
    read::<T>(bytes).unwrap_err().to_string()
}
