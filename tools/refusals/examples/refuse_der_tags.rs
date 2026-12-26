// Fields a value could be read as two of: X.680 asks the tags of a run of
// OPTIONAL or DEFAULT fields and of the field after it to be distinct, and
// a CHOICE's. Each is said at the later one.
use parso::der::ReadDer;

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

fn main() {}
