//! [`write`], and `Write<Cbor>` for the std types.

use crate::grammar::put;
use crate::{Cbor, Error};
use parso_format::Write;

parso_format::write_entry_points! {
    /// Writes one value. The only failures are a type's own: an integer
    /// of 128 bits outside what the format holds, a simple value it keeps
    /// for itself.
    Cbor
}

parso_format::std_writes!(Cbor);

impl Write<Cbor> for i128 {
    fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        put::integer(out, *self)
    }
}

impl Write<Cbor> for u128 {
    fn write(&self, out: &mut Vec<u8>) -> Result<(), Error> {
        match u64::try_from(*self) {
            Ok(n) => Ok(put::uint(out, n)),
            Err(_) => Err(Error::custom(format!("{self} is outside what a CBOR integer holds, -2^64 to 2^64 - 1"))),
        }
    }
}

// A flattened map writes its pairs among the struct's own.
parso_format::write_fields_of_maps!(crate::Cbor, crate::grammar::put::str);
