//! parso-msgpack — MessagePack on parso: the fix-family through the
//! checked byte-level engine (the spec's one reserved byte, `0xC1`, is
//! exactly the free separator the six construction checks demand),
//! tag-counted length unrolls as pure `Re<u8>`, and the wide length
//! forms (`str16/32`, `array16/32`, `map16/32`) through a streaming
//! walk that reads the count and skips — the reader rung by design.
//!
//! Empty for now — XML lands first.

#![forbid(unsafe_code)]
