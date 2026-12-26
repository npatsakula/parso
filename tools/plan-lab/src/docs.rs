//! The structs the real JSON documents are read into, shared by the binaries
//! that time typed reads and the ones that check them. Each reads part of its
//! document, as an application would. The same structs read the documents as
//! MessagePack, as CBOR and, the ones that are a table, as TOML and BSON, under the
//! same attributes.
#![allow(dead_code, non_snake_case)]
use parso_json::{Error, Reader, ReadJson};
use parso_bson::{ReadBson, WriteBson};
use parso_cbor::{ReadCbor, WriteCbor};
use parso_msgpack::{ReadMsgpack, WriteMsgpack};
use parso_toml::{ReadToml, WriteToml};
use serde::{Deserialize, Serialize};

/// Every value skipped: the reader's cost with nothing built.
pub struct Skipped;
impl<'i> parso_json::Read<'i, parso_json::Json> for Skipped {
    fn read(cur: &mut Reader<'i>) -> Result<Self, Error> {
        cur.skip_value()?;
        Ok(Skipped)
    }
}

impl<'i> parso_cbor::Read<'i, parso_cbor::Cbor> for Skipped {
    fn read(cur: &mut parso_cbor::Reader<'i>) -> Result<Self, parso_cbor::Error> {
        cur.skip_value()?;
        Ok(Skipped)
    }
}

impl<'i> parso_bson::Read<'i, parso_bson::Bson> for Skipped {
    fn read(cur: &mut parso_bson::Reader<'i>) -> Result<Self, parso_bson::Error> {
        cur.skip_value()?;
        Ok(Skipped)
    }
}

impl<'i> parso_msgpack::Read<'i, parso_msgpack::Msgpack> for Skipped {
    fn read(cur: &mut parso_msgpack::Reader<'i>) -> Result<Self, parso_msgpack::Error> {
        cur.skip_value()?;
        Ok(Skipped)
    }
}

#[derive(ReadJson, ReadMsgpack, WriteMsgpack, ReadCbor, WriteCbor, ReadBson, WriteBson, ReadToml, WriteToml, Serialize, Deserialize, Debug, PartialEq)]
pub struct Twitter { statuses: Vec<Status>, search_metadata: SearchMeta }
#[derive(ReadJson, ReadMsgpack, WriteMsgpack, ReadCbor, WriteCbor, ReadBson, WriteBson, ReadToml, WriteToml, Serialize, Deserialize, Debug, PartialEq)]
pub struct SearchMeta { count: u64, max_id: u64, query: String, completed_in: f64 }
#[derive(ReadJson, ReadMsgpack, WriteMsgpack, ReadCbor, WriteCbor, ReadBson, WriteBson, ReadToml, WriteToml, Serialize, Deserialize, Debug, PartialEq)]
pub struct Status {
    id: u64, id_str: String, created_at: String, text: String, source: String,
    retweet_count: u64, favorite_count: u64, favorited: bool, lang: String,
    user: User,
}
#[derive(ReadJson, ReadMsgpack, WriteMsgpack, ReadCbor, WriteCbor, ReadBson, WriteBson, ReadToml, WriteToml, Serialize, Deserialize, Debug, PartialEq)]
pub struct User {
    id: u64, name: String, screen_name: String, location: String, description: String,
    followers_count: u64, friends_count: u64, statuses_count: u64, verified: bool,
}

#[derive(ReadJson, ReadMsgpack, WriteMsgpack, ReadCbor, WriteCbor, ReadBson, WriteBson, ReadToml, WriteToml, Serialize, Deserialize, Debug, PartialEq)]
pub struct Citm { performances: Vec<Performance> }
#[derive(ReadJson, ReadMsgpack, WriteMsgpack, ReadCbor, WriteCbor, ReadBson, WriteBson, ReadToml, WriteToml, Serialize, Deserialize, Debug, PartialEq)]
pub struct Performance {
    #[parso(name = "eventId")] #[serde(rename = "eventId")] event_id: u64,
    id: u64, start: u64,
    prices: Vec<Price>,
    #[parso(name = "seatCategories")] #[serde(rename = "seatCategories")] seat_categories: Vec<SeatCategory>,
    #[parso(name = "venueCode")] #[serde(rename = "venueCode")] venue_code: String,
}
#[derive(ReadJson, ReadMsgpack, WriteMsgpack, ReadCbor, WriteCbor, ReadBson, WriteBson, ReadToml, WriteToml, Serialize, Deserialize, Debug, PartialEq)]
pub struct Price {
    amount: u64,
    #[parso(name = "audienceSubCategoryId")] #[serde(rename = "audienceSubCategoryId")] audience: u64,
    #[parso(name = "seatCategoryId")] #[serde(rename = "seatCategoryId")] seat_category: u64,
}
#[derive(ReadJson, ReadMsgpack, WriteMsgpack, ReadCbor, WriteCbor, ReadBson, WriteBson, ReadToml, WriteToml, Serialize, Deserialize, Debug, PartialEq)]
pub struct SeatCategory {
    areas: Vec<Area>,
    #[parso(name = "seatCategoryId")] #[serde(rename = "seatCategoryId")] id: u64,
}
#[derive(ReadJson, ReadMsgpack, WriteMsgpack, ReadCbor, WriteCbor, ReadBson, WriteBson, ReadToml, WriteToml, Serialize, Deserialize, Debug, PartialEq)]
pub struct Area {
    #[parso(name = "areaId")] #[serde(rename = "areaId")] id: u64,
    #[parso(name = "blockIds")] #[serde(rename = "blockIds")] blocks: Vec<u64>,
}

#[derive(ReadJson, ReadMsgpack, WriteMsgpack, ReadCbor, WriteCbor, ReadBson, WriteBson, ReadToml, WriteToml, Serialize, Deserialize, Debug, PartialEq)]
pub struct Canada { features: Vec<Feature> }
#[derive(ReadJson, ReadMsgpack, WriteMsgpack, ReadCbor, WriteCbor, ReadBson, WriteBson, ReadToml, WriteToml, Serialize, Deserialize, Debug, PartialEq)]
pub struct Feature { properties: Properties, geometry: Geometry }
#[derive(ReadJson, ReadMsgpack, WriteMsgpack, ReadCbor, WriteCbor, ReadBson, WriteBson, ReadToml, WriteToml, Serialize, Deserialize, Debug, PartialEq)]
pub struct Properties { name: String }
#[derive(ReadJson, ReadMsgpack, WriteMsgpack, ReadCbor, WriteCbor, ReadBson, WriteBson, ReadToml, WriteToml, Serialize, Deserialize, Debug, PartialEq)]
pub struct Geometry {
    #[parso(name = "type")] #[serde(rename = "type")] kind: String,
    coordinates: Vec<Vec<Vec<f64>>>,
}

#[derive(ReadJson, ReadMsgpack, WriteMsgpack, ReadCbor, WriteCbor, ReadBson, WriteBson, ReadToml, WriteToml, Serialize, Deserialize, Debug, PartialEq)]
pub struct Mesh {
    positions: Vec<f64>, normals: Vec<f64>, tex0: Vec<f64>, colors: Vec<u64>,
    indices: Vec<u64>, influences: Vec<Vec<f64>>,
}

#[derive(ReadJson, ReadMsgpack, WriteMsgpack, ReadCbor, WriteCbor, ReadBson, WriteBson, ReadToml, WriteToml, Serialize, Deserialize, Debug, PartialEq)]
pub struct GithubEvent {
    id: String, #[parso(name = "type")] #[serde(rename = "type")] kind: String,
    created_at: String, public: bool, actor: Actor, repo: Repo,
}
#[derive(ReadJson, ReadMsgpack, WriteMsgpack, ReadCbor, WriteCbor, ReadBson, WriteBson, ReadToml, WriteToml, Serialize, Deserialize, Debug, PartialEq)]
pub struct Actor { id: u64, login: String, url: String }
#[derive(ReadJson, ReadMsgpack, WriteMsgpack, ReadCbor, WriteCbor, ReadBson, WriteBson, ReadToml, WriteToml, Serialize, Deserialize, Debug, PartialEq)]
pub struct Repo { id: u64, name: String, url: String }

#[derive(ReadJson, ReadMsgpack, WriteMsgpack, ReadCbor, WriteCbor, ReadBson, WriteBson, ReadToml, WriteToml, Serialize, Deserialize, Debug, PartialEq)]
pub struct RandomDoc { id: u64, total: u64, result: Vec<Person> }
#[derive(ReadJson, ReadMsgpack, WriteMsgpack, ReadCbor, WriteCbor, ReadBson, WriteBson, ReadToml, WriteToml, Serialize, Deserialize, Debug, PartialEq)]
pub struct Person {
    id: u64, avatar: String, age: u64, admin: bool, name: String, company: String,
    phone: String, email: String,
    #[parso(name = "birthDate")] #[serde(rename = "birthDate")] birth_date: String,
    friends: Vec<Friend>,
}
#[derive(ReadJson, ReadMsgpack, WriteMsgpack, ReadCbor, WriteCbor, ReadBson, WriteBson, ReadToml, WriteToml, Serialize, Deserialize, Debug, PartialEq)]
pub struct Friend { id: u64, name: String, phone: String }

/// `random.json` with its persons flattened: who someone is and how to reach
/// them are structs of their own, flattened into the person — their keys the
/// person's, each offered to both in turn — and `field` is the tag of an enum
/// flattened too, its variant reading `admin` beside it: the tag taken where it
/// stands, every other key the variant reads noted there and read again from
/// there at the end. The same keys as `Person`, through the `Fields` and
/// `WriteFields` a flattened field is read and written by, which `Person`
/// never touches.
#[derive(ReadJson, ReadMsgpack, WriteMsgpack, ReadCbor, WriteCbor, ReadBson, WriteBson, Serialize, Deserialize, Debug, PartialEq)]
pub struct FlatRandom { id: u64, total: u64, result: Vec<FlatPerson> }
#[derive(ReadJson, ReadMsgpack, WriteMsgpack, ReadCbor, WriteCbor, ReadBson, WriteBson, Serialize, Deserialize, Debug, PartialEq)]
pub struct FlatPerson {
    #[parso(flatten)] #[serde(flatten)] who: Who,
    #[parso(flatten)] #[serde(flatten)] reach: Reach,
    #[parso(flatten)] #[serde(flatten)] note: Note,
    friends: Vec<Friend>,
}
#[derive(ReadJson, ReadMsgpack, WriteMsgpack, ReadCbor, WriteCbor, ReadBson, WriteBson, Serialize, Deserialize, Debug, PartialEq)]
pub struct Who {
    id: u64, name: String, avatar: String, age: u64,
    #[parso(name = "birthDate")] #[serde(rename = "birthDate")] birth_date: String,
}
#[derive(ReadJson, ReadMsgpack, WriteMsgpack, ReadCbor, WriteCbor, ReadBson, WriteBson, Serialize, Deserialize, Debug, PartialEq)]
pub struct Reach { phone: String, email: String, company: String }
/// The document's one tag value is the first variant's whole name; the second
/// is a variant this corpus never has.
#[derive(ReadJson, ReadMsgpack, WriteMsgpack, ReadCbor, WriteCbor, ReadBson, WriteBson, Serialize, Deserialize, Debug, PartialEq)]
#[parso(tag = "field")] #[serde(tag = "field")]
pub enum Note {
    #[parso(name = "field value")] #[serde(rename = "field value")]
    Stated { admin: bool },
    Unstated,
}

/// A `Cargo.lock`: a file of the format as it is written by a tool and read
/// by one, an array of small tables.
#[derive(ReadToml, WriteToml, Serialize, Deserialize, Debug, PartialEq)]
pub struct Lock {
    version: u32,
    package: Vec<LockedPackage>,
}

#[derive(ReadToml, WriteToml, Serialize, Deserialize, Debug, PartialEq)]
pub struct LockedPackage {
    name: String,
    version: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    source: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    checksum: Option<String>,
    #[serde(skip_serializing_if = "Option::is_none")]
    dependencies: Option<Vec<String>>,
}

/// This workspace's own lock file, ten times over under one header: a
/// document of a size that is timed and not only started.
pub fn lock() -> String {
    let lock = include_str!("../../../Cargo.lock");
    let packages = &lock[lock.find("[[package]]").expect("a package")..];
    format!("{}{}", &lock[..lock.len() - packages.len()], packages.repeat(10))
}
