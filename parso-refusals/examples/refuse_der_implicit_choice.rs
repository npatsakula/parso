// An IMPLICIT tag on a CHOICE would stand in place of no tag, and the
// first variant would read whatever stood under it.
use parso::der::ReadDer;

#[derive(ReadDer)]
enum Name {
    Number(u32),
    Text(String),
}

#[derive(ReadDer)]
struct Holder {
    #[der(implicit = 0)]
    name: Name,
}

fn main() {}
