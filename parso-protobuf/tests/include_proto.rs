//! `include_proto!`: `.proto` files read by parso's own parser, their
//! types made, and the bytes they read and write held to `prost`'s on
//! values `proptest` makes: `prost` writes a value, the types made here
//! read those bytes and write them again, byte for byte, and `prost`
//! reads what they wrote back to the value it began with.
//!
//! The `prost` side is written by hand from the same files, as
//! `prost-build` would make it, there being no `protoc` here. Maps are
//! `btree_map` on both sides, so that their entries are written in one
//! order.

use proptest::prelude::*;
use prost::Message;
use std::collections::BTreeMap;

mod api {
    parso_protobuf::include_proto!("tests/proto/api.proto");
}

mod api_owned {
    parso_protobuf::include_proto!("tests/proto/api.proto", owned);
}

mod legacy {
    parso_protobuf::include_proto!("tests/proto/legacy.proto");
}

mod descriptor {
    parso_protobuf::include_proto!("tests/proto/descriptor.proto");
}

mod route {
    parso_protobuf::include_proto!("tests/proto/route.proto", include = ["tests/vendor"]);
}

/// An import found on the include path, its package a module beside
/// the file's own.
#[test]
fn an_import_is_found_on_the_include_path() {
    let leg = route::route::Leg { to: "north", length: Some(route::units::Meters { value: 2.5 }) };
    let bytes = parso_protobuf::write(&leg);
    assert_eq!(parso_protobuf::read::<route::route::Leg>(&bytes).unwrap(), leg);
}

/// What `prost-build` would make of the same files.
mod p {
    use std::collections::BTreeMap;

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct Money {
        #[prost(string, tag = "1")]
        pub currency_code: String,
        #[prost(int64, tag = "2")]
        pub units: i64,
        #[prost(int32, tag = "3")]
        pub nanos: i32,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct Timestamp {
        #[prost(int64, tag = "1")]
        pub seconds: i64,
        #[prost(int32, tag = "2")]
        pub nanos: i32,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct Item {
        #[prost(string, tag = "1")]
        pub sku: String,
        #[prost(uint32, tag = "2")]
        pub qty: u32,
        #[prost(message, optional, tag = "3")]
        pub price: Option<Money>,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct Card {
        #[prost(string, tag = "1")]
        pub number: String,
        #[prost(int32, tag = "2")]
        pub exp_month: i32,
    }

    #[derive(Clone, PartialEq, prost::Oneof)]
    pub enum Payment {
        #[prost(message, tag = "4")]
        Card(Card),
        #[prost(string, tag = "5")]
        Voucher(String),
        #[prost(uint64, tag = "6")]
        Points(u64),
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct Order {
        #[prost(string, tag = "1")]
        pub id: String,
        #[prost(message, repeated, tag = "2")]
        pub items: Vec<Item>,
        #[prost(btree_map = "string, int64", tag = "3")]
        pub counts: BTreeMap<String, i64>,
        #[prost(oneof = "Payment", tags = "4, 5, 6")]
        pub payment: Option<Payment>,
        #[prost(int32, tag = "7")]
        pub status: i32,
        #[prost(message, optional, tag = "8")]
        pub at: Option<Timestamp>,
        #[prost(sint32, repeated, tag = "9")]
        pub deltas: Vec<i32>,
        #[prost(fixed64, repeated, packed = "false", tag = "10")]
        pub marks: Vec<u64>,
        #[prost(int32, optional, tag = "11")]
        pub maybe: Option<i32>,
        #[prost(bytes = "vec", tag = "12")]
        pub blob: Vec<u8>,
        #[prost(double, tag = "13")]
        pub ratio: f64,
        #[prost(float, tag = "14")]
        pub weight: f32,
        #[prost(bool, tag = "15")]
        pub rush: bool,
        #[prost(sfixed32, tag = "16")]
        pub offset: i32,
        #[prost(btree_map = "int32, message", tag = "17")]
        pub by_id: BTreeMap<i32, Item>,
        #[prost(message, optional, boxed, tag = "18")]
        pub parent: Option<Box<Order>>,
        #[prost(int32, repeated, tag = "19")]
        pub history: Vec<i32>,
        #[prost(int32, tag = "20")]
        pub currency: i32,
        #[prost(sint64, tag = "21")]
        pub balance: i64,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct Legacy {
        #[prost(int32, required, tag = "1")]
        pub id: i32,
        #[prost(string, optional, tag = "2")]
        pub name: Option<String>,
        #[prost(int32, repeated, packed = "false", tag = "3")]
        pub nums: Vec<i32>,
        #[prost(int32, repeated, packed = "true", tag = "4")]
        pub packed_nums: Vec<i32>,
        #[prost(int32, optional, tag = "5")]
        pub kind: Option<i32>,
        #[prost(int32, repeated, packed = "false", tag = "6")]
        pub kinds: Vec<i32>,
        #[prost(message, optional, boxed, tag = "7")]
        pub next: Option<Box<Legacy>>,
        #[prost(bytes = "vec", optional, tag = "8")]
        pub raw: Option<Vec<u8>>,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct FieldDescriptorProto {
        #[prost(string, optional, tag = "1")]
        pub name: Option<String>,
        #[prost(int32, optional, tag = "3")]
        pub number: Option<i32>,
        #[prost(int32, optional, tag = "4")]
        pub label: Option<i32>,
        #[prost(int32, optional, tag = "5")]
        pub r#type: Option<i32>,
        #[prost(string, optional, tag = "6")]
        pub type_name: Option<String>,
        #[prost(string, optional, tag = "2")]
        pub extendee: Option<String>,
        #[prost(string, optional, tag = "7")]
        pub default_value: Option<String>,
        #[prost(int32, optional, tag = "9")]
        pub oneof_index: Option<i32>,
        #[prost(string, optional, tag = "10")]
        pub json_name: Option<String>,
        #[prost(bool, optional, tag = "17")]
        pub proto3_optional: Option<bool>,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct ReservedRange {
        #[prost(int32, optional, tag = "1")]
        pub start: Option<i32>,
        #[prost(int32, optional, tag = "2")]
        pub end: Option<i32>,
    }

    #[derive(Clone, PartialEq, prost::Message)]
    pub struct DescriptorProto {
        #[prost(string, optional, tag = "1")]
        pub name: Option<String>,
        #[prost(message, repeated, tag = "2")]
        pub field: Vec<FieldDescriptorProto>,
        #[prost(message, repeated, tag = "6")]
        pub extension: Vec<FieldDescriptorProto>,
        #[prost(message, repeated, tag = "3")]
        pub nested_type: Vec<DescriptorProto>,
        #[prost(message, repeated, tag = "5")]
        pub extension_range: Vec<ReservedRange>,
        #[prost(message, repeated, tag = "9")]
        pub reserved_range: Vec<ReservedRange>,
        #[prost(string, repeated, tag = "10")]
        pub reserved_name: Vec<String>,
    }
}

fn cases() -> u32 {
    std::env::var("PROPTEST_CASES").ok().and_then(|v| v.parse().ok()).unwrap_or(2048)
}

fn text() -> impl Strategy<Value = String> {
    prop_oneof![Just(String::new()), "[a-z]{1,8}", "\\PC{0,24}"]
}

fn blob() -> impl Strategy<Value = Vec<u8>> {
    proptest::collection::vec(any::<u8>(), 0..12)
}

fn long() -> impl Strategy<Value = i64> {
    prop_oneof![Just(0), -3i64..300, any::<i32>().prop_map(i64::from), any::<i64>()]
}

fn int() -> impl Strategy<Value = i32> {
    prop_oneof![Just(0), -3i32..300, any::<i32>()]
}

/// A float both write alike: not a negative zero, which `prost` leaves
/// out of a proto3 field as it compares equal to zero, and which is
/// written here, its bits not zero's, as protobuf's own runtimes do.
fn float() -> impl Strategy<Value = f64> {
    prop_oneof![Just(0.0), (-1.0e12..1.0e12f64).prop_filter("one zero", |f| *f != 0.0), Just(f64::INFINITY), Just(f64::NAN)]
}

fn money() -> impl Strategy<Value = p::Money> {
    (text(), long(), int()).prop_map(|(currency_code, units, nanos)| p::Money { currency_code, units, nanos })
}

fn item() -> impl Strategy<Value = p::Item> {
    (text(), any::<u32>(), proptest::option::of(money())).prop_map(|(sku, qty, price)| p::Item { sku, qty, price })
}

fn payment() -> impl Strategy<Value = Option<p::Payment>> {
    prop_oneof![
        Just(None),
        (text(), int()).prop_map(|(number, exp_month)| Some(p::Payment::Card(p::Card { number, exp_month }))),
        text().prop_map(|v| Some(p::Payment::Voucher(v))),
        any::<u64>().prop_map(|v| Some(p::Payment::Points(v))),
    ]
}

/// An enum's number: its own, or one it has no name for, which an open
/// enum keeps.
fn status() -> impl Strategy<Value = i32> {
    prop_oneof![0..3, any::<i32>()]
}

fn order_flat() -> impl Strategy<Value = p::Order> {
    let a = (text(), proptest::collection::vec(item(), 0..3), proptest::collection::btree_map(text(), long(), 0..3), payment(), status());
    let b = (
        proptest::option::of((long(), int())),
        proptest::collection::vec(int(), 0..5),
        proptest::collection::vec(any::<u64>(), 0..4),
        proptest::option::of(int()),
        blob(),
        float(),
        float(),
        any::<bool>(),
        int(),
    );
    let c = (proptest::collection::btree_map(int(), item(), 0..3), proptest::collection::vec(status(), 0..4), status(), long());
    (a, b, c).prop_map(|(a, b, c)| p::Order {
        id: a.0,
        items: a.1,
        counts: a.2,
        payment: a.3,
        status: a.4,
        at: b.0.map(|(seconds, nanos)| p::Timestamp { seconds, nanos }),
        deltas: b.1,
        marks: b.2,
        maybe: b.3,
        blob: b.4,
        ratio: b.5,
        weight: b.6 as f32,
        rush: b.7,
        offset: b.8,
        by_id: c.0,
        parent: None,
        history: c.1,
        currency: c.2,
        balance: c.3,
    })
}

fn order() -> impl Strategy<Value = p::Order> {
    (order_flat(), proptest::option::of(order_flat())).prop_map(|(mut top, parent)| {
        top.parent = parent.map(Box::new);
        top
    })
}

/// The closed enum's numbers: those it names, the others being refused.
fn kind() -> impl Strategy<Value = i32> {
    prop_oneof![Just(1), Just(2), Just(-1)]
}

fn legacy_flat() -> impl Strategy<Value = p::Legacy> {
    (
        int(),
        proptest::option::of(text()),
        proptest::collection::vec(int(), 0..4),
        proptest::collection::vec(int(), 0..4),
        proptest::option::of(kind()),
        proptest::collection::vec(kind(), 0..3),
        proptest::option::of(blob()),
    )
        .prop_map(|(id, name, nums, packed_nums, kind, kinds, raw)| p::Legacy { id, name, nums, packed_nums, kind, kinds, next: None, raw })
}

fn legacy() -> impl Strategy<Value = p::Legacy> {
    (legacy_flat(), proptest::option::of(legacy_flat())).prop_map(|(mut top, next)| {
        top.next = next.map(Box::new);
        top
    })
}

fn field() -> impl Strategy<Value = p::FieldDescriptorProto> {
    use proptest::option::of as o;
    (o(text()), o(int()), o(1..4), o(1..19), o(text()), o(text()), o(text()), o(int()), o(text()), o(any::<bool>())).prop_map(
        |(name, number, label, r#type, type_name, extendee, default_value, oneof_index, json_name, proto3_optional)| p::FieldDescriptorProto {
            name,
            number,
            label,
            r#type,
            type_name,
            extendee,
            default_value,
            oneof_index,
            json_name,
            proto3_optional,
        },
    )
}

fn range() -> impl Strategy<Value = p::ReservedRange> {
    (proptest::option::of(int()), proptest::option::of(int())).prop_map(|(start, end)| p::ReservedRange { start, end })
}

fn descriptor_flat() -> impl Strategy<Value = p::DescriptorProto> {
    (
        proptest::option::of(text()),
        proptest::collection::vec(field(), 0..3),
        proptest::collection::vec(field(), 0..2),
        proptest::collection::vec(range(), 0..2),
        proptest::collection::vec(range(), 0..2),
        proptest::collection::vec(text(), 0..2),
    )
        .prop_map(|(name, field, extension, extension_range, reserved_range, reserved_name)| p::DescriptorProto {
            name,
            field,
            extension,
            nested_type: Vec::new(),
            extension_range,
            reserved_range,
            reserved_name,
        })
}

fn descriptor() -> impl Strategy<Value = p::DescriptorProto> {
    (descriptor_flat(), proptest::collection::vec(descriptor_flat(), 0..3)).prop_map(|(mut top, nested)| {
        top.nested_type = nested;
        top
    })
}

/// `prost`'s bytes read here and written again are the same bytes, and
/// `prost` reads what was written here as what it wrote.
fn agrees<'a, T>(bytes: &'a [u8]) -> Result<(), TestCaseError>
where
    T: parso_protobuf::Read<'a, parso_protobuf::Proto> + parso_protobuf::Write<parso_protobuf::Proto> + std::fmt::Debug,
{
    let ours: T = parso_protobuf::read(bytes).map_err(|e| TestCaseError::fail(format!("refused {bytes:02x?}: {e}")))?;
    let again = parso_protobuf::write(&ours);
    prop_assert_eq!(&again[..], bytes, "{:?}", ours);
    Ok(())
}

proptest! {
    #![proptest_config(ProptestConfig::with_cases(cases()))]

    #[test]
    fn an_order_is_written_as_prost_writes_it(order in order()) {
        let bytes = order.encode_to_vec();
        agrees::<api::shop::v1::Order>(&bytes)?;
        agrees::<api_owned::shop::v1::Order>(&bytes)?;
        // And the value comes back, NaN aside, which is no value's equal.
        let ours: api::shop::v1::Order = parso_protobuf::read(&bytes).unwrap();
        let back = p::Order::decode(&parso_protobuf::write(&ours)[..]).unwrap();
        prop_assert_eq!(back.encode_to_vec(), bytes);
    }

    #[test]
    fn a_proto2_message_is_written_as_prost_writes_it(legacy in legacy()) {
        let bytes = legacy.encode_to_vec();
        agrees::<legacy::legacy::Legacy>(&bytes)?;
        let ours: legacy::legacy::Legacy = parso_protobuf::read(&bytes).unwrap();
        prop_assert_eq!(p::Legacy::decode(&parso_protobuf::write(&ours)[..]).unwrap(), legacy);
    }

    #[test]
    fn a_descriptor_is_written_as_prost_writes_it(d in descriptor()) {
        let bytes = d.encode_to_vec();
        agrees::<descriptor::parso::test::descriptor::DescriptorProto>(&bytes)?;
        let ours: descriptor::parso::test::descriptor::DescriptorProto = parso_protobuf::read(&bytes).unwrap();
        prop_assert_eq!(p::DescriptorProto::decode(&parso_protobuf::write(&ours)[..]).unwrap(), d);
    }
}

/// The types are what the files say: borrowed text, a oneof an enum in
/// the message's module, an enum's prefix taken off its values, an open
/// enum keeping a number it has no name for, a message that holds
/// itself boxed, a well-known type `parso_protobuf::wkt`'s.
#[test]
fn the_types_are_the_files() {
    use api::shop::{common::Money, v1::order::{Item, Payment, Status}, v1::{Card, Order}};
    let order = Order {
        id: "o-1",
        items: vec![Item { sku: "tea", qty: 2, price: Some(Money { currency_code: "EUR", units: 3, nanos: 0 }) }],
        counts: BTreeMap::from([("tea", 2)]),
        payment: Some(Payment::Card(Card { number: "4111", exp_month: 7 })),
        status: Status::Open,
        at: Some(parso_protobuf::wkt::Timestamp { seconds: 5, nanos: 6 }),
        history: vec![Status::Closed, Status::Unrecognized(9)],
        parent: Some(Box::new(Order { id: "o-0", ..Order::default() })),
        ..Order::default()
    };
    let bytes = parso_protobuf::write(&order);
    let back: Order<'_> = parso_protobuf::read(&bytes).unwrap();
    assert_eq!(back, order);
    // Borrowed: the id is a slice of the bytes.
    assert!(bytes.as_ptr_range().contains(&back.id.as_ptr()));
    let prost = p::Order::decode(&bytes[..]).unwrap();
    assert_eq!((prost.status, prost.history.clone()), (1, vec![2, 9]));
    // A service's calls by the paths gRPC gives them.
    assert_eq!(api::shop::v1::order_service::GET, "/shop.v1.OrderService/Get");
    assert_eq!(api::shop::v1::order_service::WATCH, "/shop.v1.OrderService/Watch");
    // An owned order is `'static`.
    let owned: api_owned::shop::v1::Order = parso_protobuf::read(&bytes).unwrap();
    fn is_static<T: 'static>(_: &T) {}
    is_static(&owned);
    assert_eq!(owned.id, "o-1");
}

/// proto2: what a field says it is, `Option` where it says whether it
/// is there; lists of numbers a field each unless `packed`; a closed
/// enum refusing a number it has no name for.
#[test]
fn proto2_is_read_as_it_is_written() {
    use legacy::legacy::{legacy::Kind, Legacy};
    let l = Legacy { id: Some(0), nums: vec![1, 2], packed_nums: vec![1, 2], kind: Some(Kind::C), ..Legacy::default() };
    let bytes = parso_protobuf::write(&l);
    assert_eq!(bytes, [0x08, 0, 0x18, 1, 0x18, 2, 0x22, 2, 1, 2, 0x28, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0xFF, 0x01]);
    assert_eq!(parso_protobuf::read::<Legacy>(&bytes).unwrap(), l);
    let unknown = p::Legacy { id: 1, kind: Some(7), ..p::Legacy::default() }.encode_to_vec();
    let e = parso_protobuf::read::<Legacy>(&unknown).unwrap_err();
    assert!(e.to_string().contains("Kind"), "{e}");
}
