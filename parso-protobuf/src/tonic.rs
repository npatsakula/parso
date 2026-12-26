//! A [`tonic`] codec of messages this crate reads and writes: what a
//! gRPC client or server made by hand is given, in place of
//! `tonic-prost`'s, behind the feature `tonic`.
//!
//! A message decoded is one that owns what it holds, `'static`, as
//! tonic hands it on: `include_proto!(…, owned)` makes such types.
//!
//! ```
//! # #[cfg(feature = "tonic")] {
//! use parso_protobuf::tonic::ProtoCodec;
//! use parso_protobuf::wkt::owned::{Empty, StringValue};
//! // A unary call's codec: sends a `StringValue`, takes an `Empty`.
//! let codec: ProtoCodec<StringValue, Empty> = ProtoCodec::default();
//! # let _ = codec;
//! # }
//! ```

use crate::{Proto, Read, Write};
use bytes::{Buf, BufMut};
use std::marker::PhantomData;
use tonic::codec::{Codec, DecodeBuf, Decoder, EncodeBuf, Encoder};
use tonic::Status;

/// Encodes `E` and decodes `D`.
pub struct ProtoCodec<E, D> {
    _types: PhantomData<fn(E) -> D>,
}

impl<E, D> Default for ProtoCodec<E, D> {
    fn default() -> Self {
        ProtoCodec { _types: PhantomData }
    }
}

impl<E, D> Codec for ProtoCodec<E, D>
where
    E: Write<Proto> + Send + 'static,
    D: for<'i> Read<'i, Proto> + Send + 'static,
{
    type Encode = E;
    type Decode = D;
    type Encoder = ProtoEncoder<E>;
    type Decoder = ProtoDecoder<D>;

    fn encoder(&mut self) -> Self::Encoder {
        ProtoEncoder { buf: Vec::new(), _type: PhantomData }
    }

    fn decoder(&mut self) -> Self::Decoder {
        ProtoDecoder { _type: PhantomData }
    }
}

/// Writes a message into tonic's buffer, through one of its own kept for
/// the next.
pub struct ProtoEncoder<E> {
    buf: Vec<u8>,
    _type: PhantomData<fn(E)>,
}

impl<E: Write<Proto>> Encoder for ProtoEncoder<E> {
    type Item = E;
    type Error = Status;

    fn encode(&mut self, item: E, dst: &mut EncodeBuf<'_>) -> Result<(), Status> {
        self.buf.clear();
        crate::write_into(&item, &mut self.buf);
        dst.put_slice(&self.buf);
        Ok(())
    }
}

/// Reads a message off tonic's buffer, all of which is the message.
pub struct ProtoDecoder<D> {
    _type: PhantomData<fn() -> D>,
}

impl<D: for<'i> Read<'i, Proto>> Decoder for ProtoDecoder<D> {
    type Item = D;
    type Error = Status;

    fn decode(&mut self, src: &mut DecodeBuf<'_>) -> Result<Option<D>, Status> {
        let bytes = src.copy_to_bytes(src.remaining());
        crate::read(&bytes).map(Some).map_err(|e| Status::internal(format!("a message that does not read: {e}")))
    }
}
