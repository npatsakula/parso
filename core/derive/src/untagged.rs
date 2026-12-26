//! The structure of the untagged order check: which pairs of an
//! untagged enum's variants a format must tell apart, and where their
//! payloads meet. The model decides this once for every by-name
//! format — what the later variant writes against what the earlier one
//! reads, [`model::check`] calling [`pairs`] at its end — and each
//! format says of the meeting places what its own analysis can: JSON
//! the shapes of the values, a record format what the later one
//! writes there against what the earlier one reads, its
//! `Read::WRITTEN` against its `Read::KINDS` — and, where the text
//! kind is all they share, the language of text each reads, its
//! `Read::TEXT`, against the other's.
//!
//! An untagged enum reads the first variant that takes the value, so
//! for variants j < k, nothing variant k writes may be read by j. A
//! pair the structure already tells apart — the earlier variant
//! requires a key the later does not write; where the container
//! refuses unknown keys, the later always writes a key the earlier
//! does not read; two tuple variants of different counts — is left out
//! of [`pairs`] altogether, and no format is asked about it.

use crate::model::{Body, Container, Field, Repr, Shape, Tagging, Var, Via};
use syn::Ident;

/// What one side of a meeting place is: a type the format's own
/// analysis walks into — JSON's shapes, a record format's
/// `Read::KINDS` — or one the derive cannot see into at all; or, where
/// the payload is not one value, its shape outright, a map of fields
/// or an array of them, and a unit variant's null.
// A type is large beside the empty variants, and none of this is
// built at runtime: it is the derive's own bookkeeping.
#[allow(clippy::large_enum_variant)]
#[derive(Clone)]
pub enum Leaf {
    /// A field's type, walked by the format's own analysis.
    Ty(syn::Type),
    /// A field read and written by its adapter, `as = A` of its own
    /// type: what it reads and writes is the adapter's — `Got<A, T>`
    /// of the two — kinds, written kinds and the language of text.
    Adapted(syn::Type, syn::Type),
    /// A field read and written another way — `from`, `try_from` or
    /// `into` — whose payload is not the model's to know.
    Any,
    /// The payload of a unit variant.
    Unit,
    /// A map of fields: a named shape.
    Map,
    /// An array of them: a tuple shape.
    Array,
}

/// Two variants of an untagged enum the structure does not already
/// tell apart: `earlier` reads what `later` writes, and they meet at
/// `leaves`, each (what the later writes there, what the earlier reads
/// there, the key they meet at — the empty string where the payloads
/// themselves meet). A pair whose `leaves` is empty, which a `flatten`
/// field makes — its keys not being the model's to know — is
/// undecided, and every format's check refuses it unless the enum
/// says `allow_undecided`.
#[derive(Clone)]
pub struct Pair {
    pub earlier: Ident,
    pub later: Ident,
    pub leaves: Vec<(Leaf, Leaf, String)>,
}

/// Every pair of variants of `c`'s untagged enum the structure does
/// not already tell apart, in declaration order.
pub fn pairs(c: &Container) -> Vec<Pair> {
    let vars: Vec<&Var> = match &c.body {
        Body::Enum { vars, repr: Repr::Tagged { tagging: Tagging::Untagged, .. }, .. } => {
            vars.iter().filter(|v| !v.skip).collect()
        }
        _ => return Vec::new(),
    };
    let mut out = Vec::new();
    for (k, vk) in vars.iter().enumerate() {
        for vj in &vars[..k] {
            if let Some(leaves) = meeting(c, vj, vk) {
                out.push(Pair { earlier: vj.ident.clone(), later: vk.ident.clone(), leaves });
            }
        }
    }
    out
}

/// Where the variants `j` (earlier, reading) and `k` (later, writing)
/// meet: `None` where the structure already tells them apart, an empty
/// `Some` where it cannot say.
fn meeting(c: &Container, j: &Var, k: &Var) -> Option<Vec<(Leaf, Leaf, String)>> {
    // A flattened field's keys are not the model's to know: the pair is
    // undecided.
    if j.shape.fields().iter().chain(k.shape.fields().iter()).any(|f| f.flatten().is_some()) {
        return Some(Vec::new());
    }
    match (&j.shape, &k.shape) {
        // Two struct variants meet at the keys both have.
        (Shape::Named(jf), Shape::Named(kf)) => objects(c, jf, kf),
        // A map against anything else: the payload and the map.
        (Shape::Named(_), _) => Some(vec![(payload(k, true), Leaf::Map, String::new())]),
        (_, Shape::Named(_)) => Some(vec![(Leaf::Map, payload(j, false), String::new())]),
        _ => values(j, k),
    }
}

/// Two struct variants, `jf` the earlier one's fields and `kf` the
/// later one's: the leaves are the keys the later writes that the
/// earlier reads, where one of them always has the key. The earlier
/// variant's required keys told apart by the later's writes — and,
/// where the container refuses unknown keys, a key the later always
/// writes that the earlier does not read — tell the pair apart with no
/// leaf at all (`None`); objects whose keys are all they share may be
/// empty, which one leaf of two maps says.
fn objects(c: &Container, jf: &[Field], kf: &[Field]) -> Option<Vec<(Leaf, Leaf, String)>> {
    let (reads, writes): (Vec<&Field>, Vec<&Field>) = (
        jf.iter().filter(|f| f.is_keyed() && !f.skip_read).collect(),
        kf.iter().filter(|f| f.is_keyed() && !f.skip_write).collect(),
    );
    let required = |f: &Field| (!f.optional() && f.default.is_none()) || f.required;
    let always = |f: &Field| (!f.optional() || f.keep_none) && f.skip_if.is_none();
    // A field's key, spelt: an integer's with a NUL before it, so that
    // no text key is ever one; a write's under its `write_name`.
    let spell = |f: &Field| match f.key {
        Some(n) => format!("\0{n}"),
        None => f.write_name.clone().unwrap_or_else(|| f.name.clone()),
    };
    // A read's, by every name it is read by.
    let spelled = |f: &Field| match f.key {
        Some(n) => std::iter::once(format!("\0{n}")),
        None => std::iter::once(f.name.clone()),
    }
    .chain(f.aliases.iter().cloned())
    .collect::<Vec<String>>();
    // A key the earlier variant requires that the later does not write:
    // its read fails, so the later's write is not read as it.
    if reads.iter().filter(|f| required(f)).any(|f| !writes.iter().any(|w| spelled(f).contains(&spell(w)))) {
        return None;
    }
    // Where unknown keys are refused, a key the later always writes
    // that the earlier does not read: the earlier's read refuses it.
    if c.deny_unknown && writes.iter().filter(|w| always(w)).any(|w| !reads.iter().any(|f| spelled(f).contains(&spell(w)))) {
        return None;
    }
    let mut leaves = Vec::new();
    for w in &writes {
        let read = reads.iter().copied().find(|f| spelled(f).contains(&spell(w)));
        let Some(f) = read else { continue };
        // A key both may leave out witnesses nothing.
        if !always(w) && !required(f) {
            continue;
        }
        let key = spell(w);
        let shown = key.strip_prefix('\0').unwrap_or(&key).to_owned();
        leaves.push((leaf_of(w), leaf_of(f), shown));
    }
    if leaves.is_empty() {
        leaves.push((Leaf::Map, Leaf::Map, String::new()));
    }
    Some(leaves)
}

/// Two variants of no named fields: their payloads meet as one value
/// each — or, both arrays of as many items, item by item, place by
/// place. Arrays of different counts never meet.
fn values(j: &Var, k: &Var) -> Option<Vec<(Leaf, Leaf, String)>> {
    let (kf, jf) = (
        match &k.shape { Shape::Tuple(f) => tuple_fields(f, true), _ => Vec::new() },
        match &j.shape { Shape::Tuple(f) => tuple_fields(f, false), _ => Vec::new() },
    );
    if kf.len() > 1 && jf.len() > 1 {
        return (kf.len() == jf.len()).then(|| {
            kf.iter().zip(jf.iter()).map(|(w, r)| (leaf_of(w), leaf_of(r), String::new())).collect()
        });
    }
    Some(vec![(payload(k, true), payload(j, false), String::new())])
}

/// What a variant of no named fields is: the one field a newtype holds
/// — written or read by the direction — the shape of an array of more
/// than one or of none, or a unit's.
fn payload(v: &Var, writing: bool) -> Leaf {
    match &v.shape {
        Shape::Unit => Leaf::Unit,
        Shape::Tuple(fields) => match &tuple_fields(fields, writing)[..] {
            [one] => leaf_of(one),
            _ => Leaf::Array,
        },
        Shape::Named(_) => Leaf::Map,
    }
}

/// A tuple variant's fields that count in the direction: not skipped
/// that way.
fn tuple_fields(fields: &[Field], writing: bool) -> Vec<&Field> {
    fields
        .iter()
        .filter(|f| f.is_keyed() && if writing { !f.skip_write } else { !f.skip_read })
        .collect()
}

/// What a field is to the meeting: its type, its adapter — `as = A`,
/// over the field's own type — or a type the derive cannot see into —
/// `from`, `try_from` or `into`, either direction's.
fn leaf_of(f: &Field) -> Leaf {
    match (&f.read, &f.write) {
        // The adapter as it is spelled, over the field's own type: the
        // `Option` of an `Option` field's stays, so what the leaf reads
        // is what the whole field does, null and all.
        (Via::As(as_ty), _) => Leaf::Adapted(as_ty.clone(), f.ty.clone()),
        (Via::From(_) | Via::TryFrom(_), _) | (_, Via::Into(_)) => Leaf::Any,
        _ => Leaf::Ty(f.ty.clone()),
    }
}
