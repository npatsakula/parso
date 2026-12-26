//! The structs the real JSON documents are read into, shared by the binaries
//! that time typed reads and the ones that check them. Each reads part of its
//! document, as an application would.
#![allow(dead_code, non_snake_case)]
use parso_json::{Error, JsonSource, JsonTyped, ReadJson};
use serde::Deserialize;

/// Every value skipped: the reader's cost with nothing built.
pub struct Skipped;
impl<'i> ReadJson<'i> for Skipped {
    fn read<S: JsonSource<'i>>(cur: &mut JsonTyped<'i, S>) -> Result<Self, Error> {
        cur.skip_value()?;
        Ok(Skipped)
    }
}

#[derive(ReadJson, Deserialize, Debug, PartialEq)]
pub struct Twitter { statuses: Vec<Status>, search_metadata: SearchMeta }
#[derive(ReadJson, Deserialize, Debug, PartialEq)]
pub struct SearchMeta { count: u64, max_id: u64, query: String, completed_in: f64 }
#[derive(ReadJson, Deserialize, Debug, PartialEq)]
pub struct Status {
    id: u64, id_str: String, created_at: String, text: String, source: String,
    retweet_count: u64, favorite_count: u64, favorited: bool, lang: String,
    user: User,
}
#[derive(ReadJson, Deserialize, Debug, PartialEq)]
pub struct User {
    id: u64, name: String, screen_name: String, location: String, description: String,
    followers_count: u64, friends_count: u64, statuses_count: u64, verified: bool,
}

#[derive(ReadJson, Deserialize, Debug, PartialEq)]
pub struct Citm { performances: Vec<Performance> }
#[derive(ReadJson, Deserialize, Debug, PartialEq)]
pub struct Performance {
    #[field = "eventId"] #[serde(rename = "eventId")] event_id: u64,
    id: u64, start: u64,
    prices: Vec<Price>,
    #[field = "seatCategories"] #[serde(rename = "seatCategories")] seat_categories: Vec<SeatCategory>,
    #[field = "venueCode"] #[serde(rename = "venueCode")] venue_code: String,
}
#[derive(ReadJson, Deserialize, Debug, PartialEq)]
pub struct Price {
    amount: u64,
    #[field = "audienceSubCategoryId"] #[serde(rename = "audienceSubCategoryId")] audience: u64,
    #[field = "seatCategoryId"] #[serde(rename = "seatCategoryId")] seat_category: u64,
}
#[derive(ReadJson, Deserialize, Debug, PartialEq)]
pub struct SeatCategory {
    areas: Vec<Area>,
    #[field = "seatCategoryId"] #[serde(rename = "seatCategoryId")] id: u64,
}
#[derive(ReadJson, Deserialize, Debug, PartialEq)]
pub struct Area {
    #[field = "areaId"] #[serde(rename = "areaId")] id: u64,
    #[field = "blockIds"] #[serde(rename = "blockIds")] blocks: Vec<u64>,
}

#[derive(ReadJson, Deserialize, Debug, PartialEq)]
pub struct Canada { features: Vec<Feature> }
#[derive(ReadJson, Deserialize, Debug, PartialEq)]
pub struct Feature { properties: Properties, geometry: Geometry }
#[derive(ReadJson, Deserialize, Debug, PartialEq)]
pub struct Properties { name: String }
#[derive(ReadJson, Deserialize, Debug, PartialEq)]
pub struct Geometry {
    #[field = "type"] #[serde(rename = "type")] kind: String,
    coordinates: Vec<Vec<Vec<f64>>>,
}

#[derive(ReadJson, Deserialize, Debug, PartialEq)]
pub struct Mesh {
    positions: Vec<f64>, normals: Vec<f64>, tex0: Vec<f64>, colors: Vec<u64>,
    indices: Vec<u64>, influences: Vec<Vec<f64>>,
}

#[derive(ReadJson, Deserialize, Debug, PartialEq)]
pub struct GithubEvent {
    id: String, #[field = "type"] #[serde(rename = "type")] kind: String,
    created_at: String, public: bool, actor: Actor, repo: Repo,
}
#[derive(ReadJson, Deserialize, Debug, PartialEq)]
pub struct Actor { id: u64, login: String, url: String }
#[derive(ReadJson, Deserialize, Debug, PartialEq)]
pub struct Repo { id: u64, name: String, url: String }

#[derive(ReadJson, Deserialize, Debug, PartialEq)]
pub struct RandomDoc { id: u64, total: u64, result: Vec<Person> }
#[derive(ReadJson, Deserialize, Debug, PartialEq)]
pub struct Person {
    id: u64, avatar: String, age: u64, admin: bool, name: String, company: String,
    phone: String, email: String,
    #[field = "birthDate"] #[serde(rename = "birthDate")] birth_date: String,
    friends: Vec<Friend>,
}
#[derive(ReadJson, Deserialize, Debug, PartialEq)]
pub struct Friend { id: u64, name: String, phone: String }
