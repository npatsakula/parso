//! What the protobuf derive refuses of a message's numbers, each where it
//! stands: the key that is not a number, the number out of range or said
//! twice, the field left unnumbered beside a numbered one, the `oneof`
//! with a number of its own or a variant without one.

use parso::protobuf::{ReadProto, WriteProto};

// The key is not a number.
#[derive(ReadProto, WriteProto)]
struct NotANumber {
    #[proto(key = "one")]
    a: i64,
}

// The number is past what a field's tag holds.
#[derive(ReadProto, WriteProto)]
struct PastTheRange {
    #[proto(key = 536870912)]
    a: i64,
}

// The number said twice on one field.
#[derive(ReadProto, WriteProto)]
struct SaidTwice {
    #[proto(key = 1, key = 2)]
    a: i64,
}

// One field's number said, another's not: all or none.
#[derive(ReadProto, WriteProto)]
struct OneSaid {
    #[proto(key = 1)]
    a: i64,
    b: i64,
}

// Two fields under one number.
#[derive(ReadProto, WriteProto)]
struct TwoUnderOne {
    #[proto(key = 1)]
    a: i64,
    #[proto(key = 1)]
    b: i64,
}

// A `oneof` with a number of its own: its variants have theirs.
#[derive(ReadProto, WriteProto)]
struct OneofNumbered {
    #[proto(key = 1)]
    a: i64,
    #[proto(oneof, key = 2)]
    choice: Choice,
}

// A `oneof`'s variant without its number: the variant's own error stands
// before the field's type is asked for.
#[derive(ReadProto, WriteProto)]
struct OneofUnnumbered {
    #[proto(oneof)]
    choice: Choice,
}

#[derive(ReadProto, WriteProto)]
enum Choice {
    X(i64),
    Y(String),
}

// A `oneof` whose variant holds two values: a variant holds one.
#[derive(ReadProto, WriteProto)]
struct OneofTwo {
    #[proto(oneof)]
    choice: Pair,
}

#[derive(ReadProto, WriteProto)]
enum Pair {
    X(i64, i64),
    Y(String),
}

fn main() {}
