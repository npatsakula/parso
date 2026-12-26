//! The XML derives through the facade alone: what they emit names
//! `parso::xml`, this crate depending on no `parso-xml`.

use parso::xml::{ReadXml, WriteXml};

#[derive(Debug, PartialEq, ReadXml, WriteXml)]
struct Item {
    #[xml(attr)]
    id: u64,
    title: String,
}

#[derive(Debug, PartialEq, ReadXml, WriteXml)]
struct Channel {
    item: Vec<Item>,
}

#[test]
fn a_derived_type_is_read_and_written_through_the_facade() {
    let channel = Channel { item: vec![Item { id: 1, title: "a".into() }, Item { id: 2, title: "b".into() }] };
    let text = parso::xml::write(&channel, "channel").unwrap();
    assert_eq!(parso::xml::read::<Channel>(&text, "channel").unwrap(), channel);
}
