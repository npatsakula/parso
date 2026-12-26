// What the XML derives refuse of a struct's fields: two attributes of one
// name, which the writer would write twice and the reader read into one,
// and two children an element could be read as both of, a field's name
// or the tags of its type's variants (`ReadXml::TAGS`). Each is said at
// the later field.
use parso::xml::{ReadXml, WriteXml};

#[derive(ReadXml, WriteXml)]
struct TwoIds {
    #[xml(attr)]
    #[parso(name = "id")]
    a: u8,
    #[xml(attr)]
    id: Option<u8>,
}

#[derive(ReadXml, WriteXml)]
enum E {
    Item(String),
    Other(u8),
}

#[derive(ReadXml, WriteXml)]
enum F {
    Item(String),
    Y(u8),
}

// `<other>` is `a`'s and `b`'s.
#[derive(ReadXml)]
struct SameEnum {
    a: Option<E>,
    b: Option<E>,
}

// `<item>` is a variant of each.
#[derive(ReadXml)]
struct SharedVariant {
    a: Vec<E>,
    b: Vec<F>,
}

// `<item>` is the field's name and a variant's, either way round.
#[derive(ReadXml)]
struct NameThenVariant {
    item: String,
    kids: Vec<E>,
}

#[derive(ReadXml)]
struct VariantThenName {
    kids: Vec<E>,
    item: String,
}

fn main() {}
