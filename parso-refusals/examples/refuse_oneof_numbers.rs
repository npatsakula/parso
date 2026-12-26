// A `oneof`'s number that a field of the message has, or another
// `oneof` of it: a value under it would be read as either, and both
// written. Each is said at the `oneof`.
use parso::protobuf::ReadProto;

#[derive(ReadProto)]
enum Pick {
    #[proto(key = 1)]
    Text(String),
    #[proto(key = 4)]
    Count(u32),
}

#[derive(ReadProto)]
enum Other<'a> {
    #[proto(key = 4)]
    Name(&'a str),
}

#[derive(ReadProto)]
struct FieldAndOneof {
    count: i32,
    #[proto(oneof)]
    pick: Option<Pick>,
}

#[derive(ReadProto)]
struct TwoOneofs<'a> {
    #[proto(oneof)]
    pick: Option<Pick>,
    #[proto(oneof)]
    other: Option<Other<'a>>,
}

// Numbers apart: read.
#[derive(ReadProto)]
struct Apart {
    #[parso(key = 2)]
    count: i32,
    #[proto(oneof)]
    pick: Option<Pick>,
}

fn main() {}
