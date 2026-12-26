//! [`project`]: some fields of a document read, the rest passed over by
//! their lengths, unlexed, and the walk stopped where every field asked
//! for has been found.

use crate::grammar::{element_at, head, outer, wrap, ARRAY, DOCUMENT};
use crate::{Bson, Error, Read};

/// The fields of the document `bytes` that `paths` name, read as `T`:
/// a path is a name, or names with dots between, `"b.c"`, a field of
/// the document under `b` (of each document in it, where `b` is an
/// array of them, as MongoDB projects one). `T` is read from the
/// document of just those, in their order in `bytes`; a field no path
/// names is not there, so `T` reads what it would of a document without
/// it.
///
/// What is not asked for is passed over by its length, its bytes not
/// looked at, and the walk of a document ends where each name asked for
/// in it has been found: the first element of a name is the one taken,
/// as a database's would be. What is taken is read as [`read`](crate::read)
/// reads it, held to the grammar; what is passed over is held only to
/// its lengths standing within the document's.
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
/// `T` owns what it reads: the document of the fields is made apart
/// from `bytes`, so an error's position is in it. [`project_bytes`]
/// gives that document, for a `T` that borrows.
pub fn project<T: for<'a> Read<'a, Bson>>(bytes: &[u8], paths: &[&str]) -> Result<T, Error> {
    crate::read(&project_bytes(bytes, paths)?)
}

/// The document of the fields of `bytes` that `paths` name, as
/// [`project`] reads them: their elements' bytes as they were.
pub fn project_bytes(bytes: &[u8], paths: &[&str]) -> Result<Vec<u8>, Error> {
    let doc = outer(bytes).ok_or_else(|| Error::syntax(0, "a document as long as its length says, ending in a zero", "bytes that are not"))?;
    let paths: Vec<Vec<&[u8]>> = paths.iter().map(|p| p.split('.').map(str::as_bytes).collect()).collect();
    let paths: Vec<&[&[u8]]> = paths.iter().map(Vec::as_slice).collect();
    let mut out = Vec::new();
    wrap(&mut out, |out| fields(doc, 0, &paths, out))?;
    Ok(out)
}

/// The elements of `doc` (at `base` in the input) that `paths` name,
/// each path its names from here on, into `out`.
fn fields(doc: &[u8], base: usize, paths: &[&[&[u8]]], out: &mut Vec<u8>) -> Result<(), Error> {
    // The names asked for here, each once, and whether it has been found.
    let mut wanted: Vec<(&[u8], bool)> = Vec::new();
    for p in paths {
        if !wanted.iter().any(|(n, _)| *n == p[0]) {
            wanted.push((p[0], false));
        }
    }
    let mut left = wanted.len();
    let mut at = 4;
    while left > 0 {
        let Some((kind, name, value, next)) =
            element_at(doc, at).map_err(|at| Error::syntax(base + at, "an element within its document's length", "bytes that are not"))?
        else {
            break;
        };
        if let Some(found) = wanted.iter_mut().find(|(n, done)| *n == name && !*done) {
            found.1 = true;
            left -= 1;
            let whole = paths.iter().any(|p| p[0] == name && p.len() == 1);
            let deeper: Vec<&[&[u8]]> = paths.iter().filter(|p| p[0] == name && p.len() > 1).map(|p| &p[1..]).collect();
            let value_at = base + next - value.len();
            if whole {
                out.extend_from_slice(&doc[at..next]);
            } else if kind == DOCUMENT {
                head(out, kind, name);
                wrap(out, |out| fields(nested(value, value_at)?, value_at, &deeper, out))?;
            } else if kind == ARRAY {
                // Each document in it projected, and what is no document left out.
                head(out, kind, name);
                let array = nested(value, value_at)?;
                wrap(out, |out| {
                    let (mut i, mut place) = (4, 0usize);
                    while let Some((kind, _, value, next)) = element_at(array, i)
                        .map_err(|at| Error::syntax(value_at + at, "an element within its array's length", "bytes that are not"))?
                    {
                        if kind == DOCUMENT {
                            let at = value_at + next - value.len();
                            head(out, kind, place.to_string().as_bytes());
                            wrap(out, |out| fields(nested(value, at)?, at, &deeper, out))?;
                            place += 1;
                        }
                        i = next;
                    }
                    Ok(())
                })?;
            }
            // A path into what is neither: nothing there.
        }
        at = next;
    }
    Ok(())
}

/// A document's or an array's bytes held to ending in a zero, the lexer's
/// check of them before a walk inside.
fn nested(value: &[u8], at: usize) -> Result<&[u8], Error> {
    match value.last() {
        Some(0) if value.len() >= 5 && value.len() == i32::from_le_bytes(value[..4].try_into().expect("four")) as usize => Ok(value),
        _ => Err(Error::syntax(at, "a document as long as its length says, ending in a zero", "one that is not")),
    }
}
