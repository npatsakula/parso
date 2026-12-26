// `ext = N`: a number of one byte, said alone, of a newtype of bytes.
use parso::msgpack::ReadMsgpack;

#[derive(ReadMsgpack)]
#[msgpack(ext = 200)]
struct Wide(Vec<u8>);

#[derive(ReadMsgpack)]
#[parso(ext = 7, deny_unknown)]
struct NotAlone(Vec<u8>);

#[derive(ReadMsgpack)]
#[msgpack(ext = 7)]
struct Named {
    data: Vec<u8>,
}

fn main() {}
