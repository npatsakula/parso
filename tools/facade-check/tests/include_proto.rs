//! `include_proto!` through the facade alone: the types it makes name
//! `parso::protobuf`, its derives and its well-known types.

mod schema {
    parso::protobuf::include_proto!("tests/proto/pet.proto");
}

#[test]
fn a_proto_through_the_facade() {
    use schema::pets::{pet::Kind, Pet};
    let pet = Pet {
        name: "rex",
        toys: [("ball", 2)].into(),
        kind: Some(Kind::Parent(Box::new(Pet { name: "max", ..Pet::default() }))),
        born: Some(parso::protobuf::wkt::Timestamp { seconds: 1, nanos: 0 }),
    };
    let bytes = parso::protobuf::write(&pet);
    assert_eq!(parso::protobuf::read::<Pet>(&bytes).unwrap(), pet);
}
