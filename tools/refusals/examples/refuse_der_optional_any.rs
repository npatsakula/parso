// An optional ANY takes whatever value comes next, so nothing after it
// would be read.
use parso::der::{Raw, ReadDer};

#[derive(ReadDer)]
struct Loose<'i> {
    extra: Option<Raw<'i>>,
    count: u32,
}

#[derive(ReadDer)]
enum Either<'i> {
    Any(Raw<'i>),
    Number(u32),
}

fn main() {}
