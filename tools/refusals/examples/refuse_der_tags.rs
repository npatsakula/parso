// Fields a value could be read as two of: X.680 asks the tags of a run of
// OPTIONAL or DEFAULT fields and of the field after it to be distinct, and
// a CHOICE's. Each is said at the later one.
use parso::der::{ReadDer, SetOf};

#[derive(ReadDer)]
struct OptionalThenSame {
    a: Option<i64>,
    b: i64,
}

#[derive(ReadDer)]
struct OneContextTag {
    #[der(explicit = 0)]
    a: Option<i64>,
    #[der(explicit = 0)]
    b: Option<bool>,
}

#[derive(ReadDer)]
struct DefaultThenInteger {
    #[der(default)]
    version: u8,
    serial: u64,
}

#[derive(ReadDer)]
enum TwoIntegers {
    A(i64),
    B(i32),
}

// A mandatory field ends the run: `c` is after it, and fine.
#[derive(ReadDer)]
struct EndedByMandatory {
    a: Option<i64>,
    b: bool,
    c: i64,
}

// The tags are the type's, however it is spelled: an alias, a `Box`, a
// choice in a choice, a `SEQUENCE OF` beside a struct, two `SET OF`s.
type N = u32;

#[derive(ReadDer)]
struct OptionalAlias {
    a: Option<u32>,
    b: Option<N>,
}

#[derive(ReadDer)]
struct OptionalBox {
    a: Option<u32>,
    b: Option<Box<u32>>,
}

#[derive(ReadDer)]
enum Inner {
    A(u32),
    B(bool),
}

#[derive(ReadDer)]
enum ChoiceInChoice {
    X(Inner),
    Y(u32),
}

#[derive(ReadDer)]
struct Pair {
    x: u32,
    y: u32,
}

#[derive(ReadDer)]
enum SequenceTwice {
    L(Vec<u32>),
    S(Pair),
}

#[derive(ReadDer)]
enum SetTwice {
    A(SetOf<u32>),
    B(SetOf<u64>),
}

// Tags apart are fine, however spelled.
#[derive(ReadDer)]
struct OptionalApart {
    a: Option<Inner>,
    b: Option<Box<String>>,
    #[der(explicit = 0)]
    c: Option<N>,
    d: Vec<Pair>,
}

#[derive(ReadDer)]
enum ChoiceApart {
    X(Inner),
    Y(String),
    #[der(implicit = 1)]
    Z(N),
}

fn main() {}
