// DEFAULT is not OPTIONAL; one identifier chooses one variant, which
// takes no tag; an identifier is numbers in their ranges.
use parso::der::ReadDer;

#[derive(ReadDer)]
struct DefaultOption {
    #[der(default)]
    a: Option<u32>,
}

#[derive(ReadDer)]
enum Twice {
    #[der(oid = "1.2.3")]
    B,
    #[der(oid = "1.2.3")]
    C,
}

#[derive(ReadDer)]
enum Tagged {
    #[der(oid = "1.2.3", explicit = 0)]
    B,
}

#[derive(ReadDer)]
enum NotNumbers {
    #[der(oid = "1.x.3")]
    B,
}

const BAD: parso::der::Oid<'static> = parso::der::oid!("3.1");

fn main() {
    let _ = BAD;
}
