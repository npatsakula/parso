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

impl<E, D> Clone for ProtoCodec<E, D> {
    fn clone(&self) -> Self {
        *self
    }
}

impl<E, D> Copy for ProtoCodec<E, D> {}

impl<E, D> std::fmt::Debug for ProtoCodec<E, D> {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("ProtoCodec").finish()
    }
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
        const KEPT: usize = 64 * 1024;
        self.buf.clear();
        crate::write_into(&item, &mut self.buf);
        dst.put_slice(&self.buf);
        if self.buf.capacity() > KEPT {
            self.buf.shrink_to(KEPT);
        }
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

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wkt::owned::StringValue;
    use std::pin::Pin;
    use std::task::{Context, Poll, Waker};
    use tokio_stream::Stream;
    use tonic::codec::{EncodeBody, Streaming};

    struct Once<T>(Option<T>);

    impl<T: Unpin> Stream for Once<T> {
        type Item = Result<T, Status>;

        fn poll_next(mut self: Pin<&mut Self>, _cx: &mut Context<'_>) -> Poll<Option<Self::Item>> {
            Poll::Ready(self.0.take().map(Ok))
        }
    }

    struct BadProto;

    impl Write<Proto> for BadProto {
        fn write(&self, out: &mut Vec<u8>) -> Result<(), std::convert::Infallible> {
            // Truncated length-delimited field 1 (wire type 2 = 0x0a, length 5, only 2 bytes).
            out.extend_from_slice(&[0x0a, 0x05, b'a', b'b']);
            Ok(())
        }
    }

    fn poll_once<T>(mut stream: Pin<&mut impl Stream<Item = T>>) -> Option<T> {
        let mut cx = Context::from_waker(Waker::noop());
        match stream.as_mut().poll_next(&mut cx) {
            Poll::Ready(item) => item,
            Poll::Pending => panic!("in-memory tonic stream unexpectedly returned Pending"),
        }
    }

    #[test]
    fn encoder_and_decoder_roundtrip_and_reject_malformed() {
        let mut codec: ProtoCodec<StringValue, StringValue> = ProtoCodec::default();
        let msg = StringValue { value: "hello".to_owned() };
        let body = EncodeBody::new_client(codec.encoder(), Once(Some(msg.clone())), None, None);
        let mut streaming = Streaming::new_request(codec.decoder(), body, None, None);
        let got = poll_once(Pin::new(&mut streaming)).expect("one message");
        assert_eq!(got.expect("decode succeeds"), msg);

        let mut bad_codec: ProtoCodec<BadProto, StringValue> = ProtoCodec::default();
        let bad_body = EncodeBody::new_client(bad_codec.encoder(), Once(Some(BadProto)), None, None);
        let mut bad_streaming = Streaming::new_request(bad_codec.decoder(), bad_body, None, None);
        let err = poll_once(Pin::new(&mut bad_streaming)).expect("one item").expect_err("malformed message fails");
        assert_eq!(err.code(), tonic::Code::Internal);
    }
}
