//! [`project`]: some fields of a document read, the rest passed over by
//! their lengths, unlexed, and the walk stopped where every field asked
//! for has been found.

use crate::{Bson, Error, Read, Reader};

/// The fields of the document `bytes` that `paths` name, read as `T`:
/// a path is a name, or names with dots between, `"b.c"`, a field of
/// the document under `b` (of each document in it, where `b` is an
/// array of them, as MongoDB projects one). `T` sees the document as
/// if it held just those, in their order in `bytes`: a field no path
/// names is not there, so `T` reads what it would of a document without
/// it.
///
/// What is not asked for is passed over by its length, the elements of
/// a document or an array in it not lexed, and the walk of a document
/// ends where each name asked for in it has been found, the rest of it
/// not looked at: the first element of a name is the one taken, as a
/// database's would be. What is taken is read as [`read`](crate::read)
/// reads it, held to the grammar; what is passed over is held to its
/// header and its length standing within the document's.
///
/// ```
/// use parso_bson::{doc, ReadBson};
///
/// #[derive(ReadBson, Debug, PartialEq)]
/// struct Seen {
///     name: String,
///     last: Option<Last>,
/// }
/// #[derive(ReadBson, Debug, PartialEq)]
/// struct Last {
///     ip: String,
/// }
///
/// let bytes = parso_bson::write(&doc! {
///     "name": "ada",
///     "history": [1, 2, 3],
///     "last": { "ip": "10.0.0.1", "agent": "curl" },
///     "after": "never looked at",
/// })?;
/// let seen: Seen = parso_bson::project(&bytes, &["name", "last.ip"])?;
/// assert_eq!(seen, Seen { name: "ada".into(), last: Some(Last { ip: "10.0.0.1".into() }) });
/// # Ok::<(), parso_bson::Error>(())
/// ```
///
/// `T` borrows from `bytes` as [`read`](crate::read)'s does: it is read
/// from them, through a reader that lets it see only the elements the
/// paths name, and no document is made of them. An error's position is
/// a byte of `bytes`. Bytes after the document are not looked at.
///
/// ```
/// use parso_bson::{doc, ReadBson};
///
/// #[derive(ReadBson, Debug, PartialEq)]
/// struct Name<'a> {
///     first: &'a str,
///     last: Option<&'a str>,
/// }
///
/// let bytes = parso_bson::write(&doc! { "first": "ada", "last": "lovelace", "n": 1 })?;
/// let name: Name = parso_bson::project(&bytes, &["first"])?;
/// assert_eq!(name, Name { first: "ada", last: None });
/// # Ok::<(), parso_bson::Error>(())
/// ```
pub fn project<'i, T: Read<'i, Bson>>(bytes: &'i [u8], paths: &[&str]) -> Result<T, Error> {
    Reader::projecting(bytes, paths).value()
}
