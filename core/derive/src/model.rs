//! What a derive reads off a type before it emits anything: the
//! container, its fields or variants, and what the attributes say of
//! each, in one shape every format's derive emits from.
//!
//! # The attributes
//!
//! One namespace is every format's, `#[parso(...)]`, and each format
//! has its own beside it, `#[json(...)]`, `#[toml(...)]`,
//! `#[msgpack(...)]`, `#[cbor(...)]`, `#[bson(...)]`, `#[xml(...)]`,
//! `#[der(...)]`, `#[proto(...)]`. A format's derive reads the shared
//! one and then its own, and what its own says of a key wins:
//!
//! ```text
//! #[parso(name = "alg")]            // every format's name for the field
//! #[cbor(key = 1)]                  // but CBOR's is the integer 1
//! alg: String,
//! ```
//!
//! A namespace of another format is that format's derive's to read, and
//! goes unread here.
//!
//! Every key, where it goes and which formats read it, is in
//! `docs/derive.md` (rendered as `parso::guide::derive`); `KEYS` is
//! the list this module parses.
//!
//! A key that is no attribute here, or one in the wrong place, is a
//! compile error under the attribute that says it.
//!
//! A shared key that says how a value is encoded in one format alone
//! (`ext = 7`, MessagePack's extension type of a newtype of bytes) is
//! passed over by the other formats' derives where `#[parso(...)]` says
//! it, so that one type derives every format from one attribute, and is
//! an error in another format's own namespace (`#[json(ext = 7)]`). Every
//! other key says what is read or written, and a derive that cannot do
//! what it says refuses it.

use crate::names::{parse_case, Case};
use proc_macro2::{Span, TokenStream as TokenStream2};
use quote::quote;
use syn::ext::IdentExt as _;
use syn::parse::{ParseStream, Parser as _};
use syn::spanned::Spanned as _;
use syn::{Data, DeriveInput, Fields, Ident, Token};

/// A format, as the crate that derives it says it: every question the
/// model asks of a format answered here, so that the model names no
/// format by name — a format's derive owns its `SPEC`, a format no
/// crate here is one of its own.
///
/// What the fields say is what the model reads of the format; the
/// emission's questions — which crate it calls, how its values are
/// written — the format's derive answers itself.
pub struct Spec {
    /// The format's own attribute namespace, `#[json(...)]`,
    /// `#[xml(...)]`: what it says of a key wins the shared
    /// namespace's.
    pub ns: &'static str,
    /// The format's name as a message says it: "JSON", "DER".
    pub shown: &'static str,
    /// Whether the format has a null to write a `None` as.
    pub null: bool,
    /// Whether a map's key may be an integer.
    pub int_keys: bool,
    /// Whether a variant's `index` is the value of the `tag`, a
    /// number: a format whose keys are text but whose tag is a number
    /// where a variant has an `index` (JSON's). There every variant
    /// has an `index` or none does, and an `other` that holds the
    /// name is refused beside one.
    pub int_tag: bool,
    /// Whether a struct's keys are written in the order of their
    /// encodings' bytes, fixed at expansion: CBOR's deterministic order
    /// (RFC 8949 §4.2.1), what a map whose fields are known costs nothing
    /// to be in.
    pub sorted_keys: bool,
    /// Whether unknown fields can be kept as their bytes and written back.
    pub keeps_rest: bool,
    /// Whether a derived write counts its nesting on the thread
    /// (`parso_format::nest`): a format whose writer is a bare
    /// buffer. The others' writers count what they have open, and
    /// protobuf's write cannot fail.
    pub nests_on_thread: bool,
    /// Whether a struct is a record of its fields by name or key, and an
    /// enum's variants are told apart by their names, as the model has
    /// them: not XML's elements and attributes, DER's sequences and
    /// choices, or protobuf's numbered fields, whose derives say their
    /// own.
    pub by_name: bool,
    /// Whether an enum with no variants is accepted, the format having
    /// an empty one to read and write (protobuf's).
    pub empty_enum: bool,
    /// The keys of the format's own namespace, where each may stand and
    /// whether it takes `= value`: XML's `attr`, DER's `explicit = n`.
    /// A key both own and shared is the shared one where the own is not
    /// said.
    pub own_keys: &'static [OwnKey],
    /// The keys of the shared namespace the format's derive refuses
    /// where they stand, and why: one entry the keys refused at its
    /// places, its reason said after "`key` is not read from {shown}".
    /// A key refused at no place is read where it stands — so JSON's
    /// and the record family's refuse little, and XML's, DER's and
    /// protobuf's refuse all but the few they read.
    pub refuses: &'static [(&'static [Place], &'static [&'static str], &'static str)],
    /// The shared keys that are one format's alone — MessagePack's
    /// `ext` — as (key, that format's name as a message says it, its
    /// namespace). Passed over in `#[parso(...)]`, so that one type
    /// derives every format from one attribute; refused in this
    /// format's own namespace, said with whose they are.
    pub passes: &'static [(&'static str, &'static str, &'static str)],
}

/// Every key said of a container, a field or a variant, shared or the
/// format's own, in the order applied: what a derive reads beyond the
/// model's fields, XML's `attr` or DER's `explicit = 0`, and where a key
/// stood for an error about it.
#[derive(Clone, Default)]
pub struct Keys(pub Vec<Said>);

impl Keys {
    /// What `key` was said as last, where it was said.
    pub fn get(&self, key: &str) -> Option<&Said> {
        self.0.iter().rev().find(|s| s.key == key)
    }
    pub fn has(&self, key: &str) -> bool {
        self.get(key).is_some()
    }
}

/// How a field, or a type, is read or written: as itself, or through
/// one conversion. A read is `From` or `TryFrom` of another type, made
/// this one; a write is `Into` another; a field's `as = A` is both
/// directions', through its adapter. One conversion a direction: the
/// keys are parsed into the one `Via` each direction holds, and
/// another conversion's key beside it is refused where it stands
/// ([`Via::beside`]), so a field read two ways is not a state the
/// model has.
#[derive(Clone)]
pub enum Via {
    /// As its own type.
    Own,
    /// Through the adapter `A`, `as = A`: `ReadAs` and `WriteAs` of
    /// the field's type, one `Option` stripped from both
    /// ([`Field::adapted`]).
    As(syn::Type),
    /// Read as the type and made this one, `From`.
    From(syn::Type),
    /// Read as the type and made this one, `TryFrom`, its error the
    /// read's, at the value's span.
    TryFrom(syn::Type),
    /// Written as the type, `Into` of a clone.
    Into(syn::Type),
}

impl Via {
    /// Whether it is no conversion.
    pub fn is_own(&self) -> bool {
        matches!(self, Via::Own)
    }

    /// Whether a conversion other than the one `key` says stands here:
    /// `key` beside it is refused, where it stands. The key that says
    /// it again is not beside another's — it takes the later, as a
    /// key's does.
    pub fn beside(&self, key: &str) -> bool {
        !self.is_own()
            && !matches!(
                (self, key),
                (Via::As(_), "as") | (Via::From(_), "from") | (Via::TryFrom(_), "try_from") | (Via::Into(_), "into")
            )
    }
}

/// One field of a struct, a tuple struct or a struct variant.
#[derive(Clone)]
pub struct Field {
    /// How the field is reached: by its name or its place.
    pub member: syn::Member,
    /// A name to bind it by: its own, or `__0` for a place.
    pub ident: Ident,
    /// The name it is written by and read by: its own under the
    /// container's `rename_all`, or its `name`. For a field with an
    /// integer `key` in a format whose keys are text, the integer's digits.
    pub name: String,
    /// `key = n`, in a format whose keys may be integers.
    pub key: Option<i64>,
    /// Other names it is read by.
    pub aliases: Vec<String>,
    /// The name it is written by where that is not `name`, which it is
    /// read by: `rename_all(read = …, write = …)`. A write's
    /// direction, applied by [`parse`], makes it the name.
    pub(crate) write_name: Option<String>,
    /// What an absent field is: `default` alone is `Default::default()`.
    pub default: Option<syn::Expr>,
    /// Whether it is read by a key of its own, and if not what it is.
    pub role: Role,
    /// Not written where the function says so of it.
    pub skip_if: Option<syn::Path>,
    /// A `None` written as null and not left out.
    pub keep_none: bool,
    /// An `Option` whose key must be there: absent is an error, not `None`.
    pub required: bool,
    /// Skipped in one direction alone, `skip_read` or `skip_write`: what
    /// [`parse`]'s direction makes a `skip` of, `placed` where the field
    /// is read by its place.
    pub(crate) skip_read: bool,
    pub(crate) skip_write: bool,
    /// How a read takes it: its own type, its adapter's, or another
    /// type's made this one ([`Via`]).
    pub read: Via,
    /// How a write puts it: its own type, its adapter's, or another's.
    pub write: Via,
    /// Checked once read, `path(&value)`, an `Err` refusing it at its span.
    pub validate: Option<syn::Path>,
    pub ty: syn::Type,
    /// What the type is an `Option` of, where it is one.
    pub inner_ty: Option<syn::Type>,
    /// The field, for an error to point at.
    pub span: Span,
    pub said: Keys,
}

/// What a field is of its record, one of `skip`, `flatten` and `rest`
/// or none.
#[derive(Clone, PartialEq, Eq)]
pub enum Role {
    /// Read and written under its name or key.
    Keyed,
    /// Neither read nor written: it is its default. `placed` where the
    /// field is read by its place and skipped in one direction alone:
    /// the value is there — the other direction writes it — so a read
    /// consumes it and drops it, and the places after it stay theirs.
    Skip { placed: bool },
    /// Its fields are the record's own, under the prefix.
    Flatten(String),
    /// The keys no field takes, kept.
    Rest,
}

impl Field {
    /// Whether a read takes it from the input: no `skip`, `flatten` or `rest`.
    pub fn is_keyed(&self) -> bool {
        self.role == Role::Keyed
    }

    pub fn skip(&self) -> bool {
        matches!(self.role, Role::Skip { .. })
    }

    /// Whether a read consumes the value and drops it: a field skipped
    /// in this direction alone, read by its place.
    pub fn placed(&self) -> bool {
        matches!(self.role, Role::Skip { placed: true })
    }

    pub fn rest(&self) -> bool {
        self.role == Role::Rest
    }

    /// Whether a read keeps a slot for it: read by its key, or flattened.
    pub fn slotted(&self) -> bool {
        !matches!(self.role, Role::Skip { .. } | Role::Rest)
    }

    /// The prefix of a flattened field's fields' names.
    pub fn flatten(&self) -> Option<&str> {
        match &self.role {
            Role::Flatten(prefix) => Some(prefix),
            _ => None,
        }
    }

    /// Whether the type is an `Option`.
    pub fn optional(&self) -> bool {
        self.inner_ty.is_some()
    }

    /// Whether it is an `Option<Option<T>>`: absent `None`, null
    /// `Some(None)`, as only a format with a null can tell apart.
    pub fn nested(&self) -> bool {
        self.inner_ty.as_ref().is_some_and(|t| inside(t, "Option").is_some())
    }

    /// The field's adapter and the type it reads, `as = A` of a `T`:
    /// one `Option` stripped from both, so an `Option` field's adapter
    /// is one of an `Option` and the null is the read's own wrapper.
    /// `None` where the field has no adapter.
    pub fn adapted(&self) -> Option<(&syn::Type, &syn::Type)> {
        let Via::As(a) = &self.read else { return None };
        let (a, t) = match self.inner_ty.as_ref() {
            // An `Option` field's adapter is one of an `Option`, checked
            // at parse; a field that is not one keeps its adapter whole.
            Some(t) => (inside(a, "Option")?, t),
            None => (a, &self.ty),
        };
        Some((a, t))
    }

    /// Every name it is read by.
    pub fn read_names(&self) -> impl Iterator<Item = &str> {
        std::iter::once(self.name.as_str()).chain(self.aliases.iter().map(String::as_str))
    }

    /// What a field not read is, by place, in a tuple or beside a
    /// newtype's one field: its default, or `Default::default()`.
    pub fn place_default(&self) -> TokenStream2 {
        self.default.as_ref().map_or(quote! { ::core::default::Default::default() }, |e| quote! { #e })
    }

    /// Where it is read into an `Option`, of which a `None` is the field
    /// missing: not a `skip`ped field, a flattened one or the rest.
    pub fn read_alone(&self) -> bool {
        !self.skip() && !self.rest() && self.flatten().is_none()
    }

    /// What an absent field is, as an expression, where it has one: its
    /// default, the container's (`__d`, where `container_default`), `None`
    /// for an `Option`, or a `skip`ped field's `Default`. `None` is the
    /// error of a field missing, which each format words.
    pub fn absent(&self, container_default: bool) -> Option<TokenStream2> {
        let member = &self.member;
        Some(match &self.default {
            Some(e) => quote! { #e },
            None if container_default => quote! { __d.#member },
            None if self.optional() && !self.required => quote! { ::core::option::Option::None },
            None if self.skip() => quote! { ::core::default::Default::default() },
            None => return None,
        })
    }
}

/// How a struct or a variant holds its fields.
#[derive(Clone)]
pub enum Shape {
    Named(Vec<Field>),
    /// A tuple of one is a newtype.
    Tuple(Vec<Field>),
    Unit,
}

impl Shape {
    pub fn fields(&self) -> &[Field] {
        match self {
            Shape::Named(f) | Shape::Tuple(f) => f,
            Shape::Unit => &[],
        }
    }

    fn fields_mut(&mut self) -> &mut [Field] {
        match self {
            Shape::Named(f) | Shape::Tuple(f) => f,
            Shape::Unit => &mut [],
        }
    }
}

#[derive(Clone)]
pub struct Var {
    pub ident: Ident,
    pub name: String,
    /// As [`Field::write_name`].
    pub(crate) write_name: Option<String>,
    pub aliases: Vec<String>,
    /// `index = n`: the integer that names it where a format has them.
    pub index: Option<i64>,
    /// `other`: what an unknown variant is read as, holding its name
    /// where it holds a value (`Other(String)`).
    pub other: bool,
    /// `skip`: never read, and refused when written.
    pub skip: bool,
    /// `default`: what a map without the `tag` reads as.
    pub default: bool,
    pub shape: Shape,
    pub span: Span,
    pub said: Keys,
}

impl Var {
    pub fn read_names(&self) -> impl Iterator<Item = &str> {
        std::iter::once(self.name.as_str()).chain(self.aliases.iter().map(String::as_str))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Tagging {
    /// A variant of no fields as its name, any other as a map of one
    /// pair, the name and what it holds: serde's default.
    External,
    /// The variant's name at a key among its fields.
    Internal(String),
    /// No name: the variant whose payload reads.
    Untagged,
    /// The variant's name at the key `tag`, what it holds at the key
    /// `content`, a map of the two (a unit variant's of the tag alone).
    Adjacent(String, String),
}

/// Which half of a type's round-trip a derive is, the read's or the
/// write's. [`parse`] applies it — a field `skip_read` or `skip_write`
/// skipped in that direction alone, the write name of a
/// `rename_all(read = …, write = …)` the name a write sees, the
/// `bound` of that direction the bounds — so the container a derive
/// holds is one direction's, and what the other direction says was
/// checked before it was made.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Direction {
    Read,
    Write,
}

/// The body of a type, carrying what the format makes of it: how a
/// struct is laid out and what its absent fields take, and how an
/// enum's variants are told apart.
#[derive(Clone)]
pub enum Body {
    /// A struct.
    Struct {
        shape: Shape,
        /// How the struct's fields are laid out, one direction's: the
        /// [`Direction`] of [`parse`] decides which fields are places
        /// in it, and with them whether the struct is its one field.
        layout: Layout,
        /// `default` on the container: the value an absent field takes
        /// its default from, the type's `Default`.
        default: Option<syn::Expr>,
    },
    /// An enum.
    Enum {
        vars: Vec<Var>,
        /// How the variants are told apart.
        repr: Repr,
        /// The variants `skip`ped, taken out of `vars` by [`parse`]'s
        /// direction: a write of one is refused, not read.
        skipped: Vec<Ident>,
    },
}

/// How a struct's fields are laid out in the format.
#[derive(Clone, PartialEq, Eq)]
pub enum Layout {
    /// A map of the fields by their names or keys.
    Map,
    /// An array of the fields in their places' order: `array`, a tuple.
    Array,
    /// The struct is its one field, at its place among `Shape`'s
    /// fields: a `transparent` struct, a tuple of one field that is a
    /// place the other direction holds.
    Newtype(usize),
}

/// How an enum's variants are told apart.
#[derive(Clone)]
pub enum Repr {
    /// By their names, as a serde enum, or by a tag among their fields.
    Tagged {
        tagging: Tagging,
        /// Other keys the tag, and the content, are read by:
        /// `tag_alias`, `content_alias`.
        tag_aliases: Vec<String>,
        content_aliases: Vec<String>,
    },
    /// An enum of unit variants read and written as their
    /// discriminants, `E::A as i64` (`repr`): by no name or tag.
    Discriminant,
}

/// The tagging an enum has that says none of `tag`, `untagged` and
/// `content`, and what a struct is said to have none of: what
/// [`Container::tagging`] answers of them.
const EXTERNAL: Tagging = Tagging::External;

/// The type a derive is for, as the attributes describe it, in one
/// direction (see [`Direction`]): where every key it says stands, its
/// `said` holds.
#[derive(Clone)]
pub struct Container {
    pub input: DeriveInput,
    /// The format the container is read for, as its derive's crate
    /// owns it: every question the model asks of the format here.
    pub spec: &'static Spec,
    pub ident: Ident,
    pub rename_all: Option<Case>,
    pub deny_unknown: bool,
    /// How the type is read and written: as itself, or as another
    /// ([`Via`]); a type has no adapter, `as` being a field's.
    pub read: Via,
    pub write: Via,
    /// Checked once read, `path(&value)`, an `Err` refusing it at its span.
    pub validate: Option<syn::Path>,
    /// `bound = "…"`: the bounds the impl has, in place of the derive's.
    pub bound: Option<Vec<syn::WherePredicate>>,
    /// `read_bound`, `write_bound`: `bound` of one direction, which
    /// [`parse`]'s direction makes the `bound`.
    pub(crate) read_bound: Option<Vec<syn::WherePredicate>>,
    pub(crate) write_bound: Option<Vec<syn::WherePredicate>>,
    /// `crate = path`: the format's crate as the emitted code names it.
    pub krate: Option<syn::Path>,
    /// `expecting = "…"`: what an error says was expected where the value
    /// is of a kind the type does not read.
    pub expecting: Option<String>,
    pub allow_undecided: bool,
    pub said: Keys,
    pub body: Body,
    /// The pairs of variants of an untagged enum the structure does not
    /// already tell apart, and where their payloads meet:
    /// [`crate::untagged`]'s, found by `check`.
    pub untagged: Vec<crate::untagged::Pair>,
}

impl Container {
    /// The crate the emitted code names for this type: its own
    /// `crate = path` where the type says one, [`crate::runtime`]'s
    /// path for `package`/`module` otherwise — one resolver, the
    /// package first and the facade after.
    pub fn krate(&self, package: &str, module: &str) -> TokenStream2 {
        self.krate
            .as_ref()
            .map_or_else(|| crate::runtime(package, module), |p| quote! { #p })
    }

    /// The enum's tagging, an enum told apart by its discriminants
    /// having the external one a struct has none of at all.
    pub fn tagging(&self) -> &Tagging {
        match &self.body {
            Body::Enum { repr: Repr::Tagged { tagging, .. }, .. } => tagging,
            _ => &EXTERNAL,
        }
    }

    /// The keys the tag is read by beside itself, `tag_alias`.
    pub fn tag_aliases(&self) -> &[String] {
        match &self.body {
            Body::Enum { repr: Repr::Tagged { tag_aliases, .. }, .. } => tag_aliases,
            _ => &[],
        }
    }

    /// The keys the content is read by beside itself, `content_alias`.
    pub fn content_aliases(&self) -> &[String] {
        match &self.body {
            Body::Enum { repr: Repr::Tagged { content_aliases, .. }, .. } => content_aliases,
            _ => &[],
        }
    }

    /// Whether `array` was said, the struct's fields laid out as an
    /// array of them in order: of a struct, for an enum has no fields
    /// of its own and is refused it.
    pub fn array(&self) -> bool {
        self.said.has("array")
    }

    /// Whether the enum is `repr`, its variants read and written as
    /// their discriminants.
    pub fn repr(&self) -> bool {
        matches!(&self.body, Body::Enum { repr: Repr::Discriminant, .. })
    }

    /// `default` on the container: the value an absent field takes its
    /// default from, the type's `Default`. An enum has no fields of
    /// its own, so none.
    pub fn default(&self) -> Option<&syn::Expr> {
        match &self.body {
            Body::Struct { default, .. } => default.as_ref(),
            Body::Enum { .. } => None,
        }
    }

    /// The variants `skip`ped, out of the body.
    pub fn skipped(&self) -> &[Ident] {
        match &self.body {
            Body::Enum { skipped, .. } => skipped,
            Body::Struct { .. } => &[],
        }
    }

    /// The container as one direction's derive sees it, [`parse`]'s
    /// last step: a field `skip_read` or `skip_write` in that
    /// direction a `skip` — of a field read by its place, `placed`,
    /// its value read and dropped — the write name the name, the
    /// bounds of that direction the bounds, and a `skip`ped variant
    /// out of the body.
    fn direct(mut self, dir: Direction) -> Container {
        // A skipped variant is none of the enum's here; a write of one is
        // refused by [`Container::skipped_arms`].
        if let Body::Enum { vars, skipped, .. } = &mut self.body {
            *skipped = vars.iter().filter(|v| v.skip).map(|v| v.ident.clone()).collect();
            vars.retain(|v| !v.skip);
        }
        // A field read by its place: the struct's under `array`, or a
        // tuple's, the struct's own or a variant's.
        let array = self.said.has("array");
        let shapes: Vec<&mut Shape> = match &mut self.body {
            Body::Struct { shape, .. } => vec![shape],
            Body::Enum { vars, .. } => vars.iter_mut().map(|v| &mut v.shape).collect(),
        };
        for s in shapes {
            let by_place = matches!(*s, Shape::Tuple(_)) || array;
            for f in s.fields_mut() {
                if (dir == Direction::Read && f.skip_read) || (dir == Direction::Write && f.skip_write) {
                    // A plain `skip` beside a one-way key is a skip both
                    // ways, as the plain one says: no place held.
                    let plain = f.skip();
                    f.role = Role::Skip {
                        placed: dir == Direction::Read
                            && !plain
                            && f.skip_read != f.skip_write
                            && by_place,
                    };
                }
                if dir == Direction::Write
                    && let Some(w) = f.write_name.take()
                {
                    f.name = w;
                }
            }
        }
        if let (Body::Enum { vars, .. }, Direction::Write) = (&mut self.body, dir) {
            for v in vars {
                if let Some(w) = v.write_name.take() {
                    v.name = w;
                }
            }
        }
        if let Some(b) = match dir {
            Direction::Read => self.read_bound.take(),
            Direction::Write => self.write_bound.take(),
        } {
            self.bound = Some(b);
        }
        // The layout, of the fields that direction makes places: one
        // skipped that way alone is still a place — the other direction
        // writes it — and a tuple of one such is the value the other
        // direction writes bare.
        let transparent = self.said.has("transparent");
        if let Body::Struct { shape, layout, .. } = &mut self.body {
            let placed = |f: &Field| !f.skip() || f.placed();
            *layout = match shape {
                Shape::Unit => Layout::Map,
                Shape::Tuple(fields) => match fields.iter().enumerate().filter(|(_, f)| placed(f)).map(|(i, _)| i).collect::<Vec<_>>()[..] {
                    [at] => Layout::Newtype(at),
                    _ => Layout::Array,
                },
                Shape::Named(fields) => match (array, transparent) {
                    (true, _) => Layout::Array,
                    (_, true) => match fields.iter().enumerate().filter(|(_, f)| !f.skip()).map(|(i, _)| i).collect::<Vec<_>>()[..] {
                        [at] => Layout::Newtype(at),
                        _ => Layout::Map,
                    },
                    _ => Layout::Map,
                },
            };
        }
        self
    }

    /// Whether `v` is an `other` that holds the name it was read by.
    pub fn holds_name(v: &Var) -> bool {
        v.other && !matches!(v.shape, Shape::Unit)
    }

    /// The arms of a write's `match self` that refuse a skipped variant,
    /// `error` the format's `Error` type.
    pub fn skipped_arms(&self, error: &TokenStream2) -> TokenStream2 {
        let name = &self.ident;
        let arms = self.skipped().iter().map(|v| {
            let said = format!("the variant `{name}::{v}` is skipped, not written");
            quote! { #name::#v { .. } => return ::core::result::Result::Err(#error::custom(#said)), }
        });
        quote! { #(#arms)* }
    }

    /// The guard of a write of an `other` variant that holds the name,
    /// refused where the name is one a variant is read by: the bytes it
    /// writes are that variant's, and would read back as it. `__n` is
    /// the name the write's arm holds, `error` the format's `Error`
    /// type. The names are as the write's container holds them — the
    /// read's where the enum's names are not split by
    /// `rename_all(read = …, write = …)`.
    pub fn other_guard(&self, error: &TokenStream2) -> TokenStream2 {
        let Body::Enum { vars, .. } = &self.body else { return quote! {} };
        let name = &self.ident;
        let arms = vars.iter().filter(|v| !v.other).map(|v| {
            let id = &v.ident;
            let said = format!("an `other` written as the name `{{}}` would read back as `{name}::{id}`");
            let pats = v.read_names().map(|n| quote! { #n });
            quote! {
                #(#pats)|* => return ::core::result::Result::Err(
                    #error::custom(::std::format!(#said, ::core::convert::AsRef::<str>::as_ref(__n))),
                ),
            }
        });
        quote! {
            match ::core::convert::AsRef::<str>::as_ref(__n) {
                #(#arms)*
                _ => {}
            }
        }
    }

    /// Every field of the struct or of each variant.
    pub(crate) fn every_field(&self) -> Vec<&Field> {
        match &self.body {
            Body::Struct { shape, .. } => shape.fields().iter().collect(),
            Body::Enum { vars, .. } => vars.iter().flat_map(|v| v.shape.fields()).collect(),
        }
    }

    pub fn fields(&self) -> &[Field] {
        match &self.body {
            Body::Struct { shape, .. } => shape.fields(),
            Body::Enum { .. } => &[],
        }
    }

    /// Whether a field's type names the type itself, `Option<Box<Self>>`
    /// or `Vec<Node>`: one that holds itself, and so can be built as deep
    /// as memory goes. A type that holds itself through another is not
    /// seen.
    pub fn holds_itself(&self) -> bool {
        fn names(tokens: proc_macro2::TokenStream, name: &syn::Ident) -> bool {
            tokens.into_iter().any(|t| match t {
                proc_macro2::TokenTree::Ident(i) => i == *name || i == "Self",
                proc_macro2::TokenTree::Group(g) => names(g.stream(), name),
                _ => false,
            })
        }
        let fields: Vec<&Field> = match &self.body {
            Body::Struct { shape, .. } => shape.fields().iter().collect(),
            Body::Enum { vars, .. } => vars.iter().flat_map(|v| v.shape.fields()).collect(),
        };
        fields.iter().any(|f| names(quote::ToTokens::to_token_stream(&f.ty), &self.ident))
    }

    /// Whether a field holds itself directly OR holds a non-leaf type
    /// behind a heap-indirection container (`Box`, `Vec`, `Rc`, `Arc`,
    /// `VecDeque`, `BTreeMap`, `HashMap`, `BTreeSet`, `HashSet`), so
    /// the type may participate in mutual recursion.
    pub fn may_recurse(&self) -> bool {
        fn is_leaf_name(name: &str) -> bool {
            matches!(
                name,
                "bool"
                    | "char"
                    | "u8"
                    | "u16"
                    | "u32"
                    | "u64"
                    | "u128"
                    | "usize"
                    | "i8"
                    | "i16"
                    | "i32"
                    | "i64"
                    | "i128"
                    | "isize"
                    | "f32"
                    | "f64"
                    | "String"
                    | "str"
                    | "Duration"
                    | "SystemTime"
                    | "IpAddr"
                    | "Ipv4Addr"
                    | "Ipv6Addr"
                    | "SocketAddr"
                    | "SocketAddrV4"
                    | "SocketAddrV6"
                    | "PathBuf"
                    | "Rest"
                    | "Raw"
                    | "TextAt"
                    | "DateTime"
                    | "ObjectId"
                    | "Decimal128"
                    | "Uuid"
                    | "Binary"
                    | "Regex"
                    | "Timestamp"
                    | "NonZeroU8"
                    | "NonZeroU16"
                    | "NonZeroU32"
                    | "NonZeroU64"
                    | "NonZeroU128"
                    | "NonZeroUsize"
                    | "NonZeroI8"
                    | "NonZeroI16"
                    | "NonZeroI32"
                    | "NonZeroI64"
                    | "NonZeroI128"
                    | "NonZeroIsize"
            )
        }

        fn is_wrapper_name(name: &str) -> bool {
            matches!(
                name,
                "Option"
                    | "Cow"
                    | "Wrapping"
                    | "Saturating"
                    | "Reverse"
                    | "Cell"
                    | "Spanned"
                    | "WithRaw"
            )
        }

        fn is_indirection(name: &str) -> Option<usize> {
            match name {
                "Box" | "Vec" | "Rc" | "Arc" | "VecDeque" | "BTreeSet" | "HashSet" => Some(1),
                "BTreeMap" | "HashMap" => Some(2),
                _ => None,
            }
        }

        fn ty_may_recurse(ty: &syn::Type, under_indirection: bool) -> bool {
            match ty {
                syn::Type::Path(p) if p.qself.is_none() => {
                    let Some(seg) = p.path.segments.last() else {
                        return under_indirection;
                    };
                    let name = seg.ident.to_string();
                    if name == "PhantomData" {
                        return false;
                    }
                    if is_leaf_name(&name) {
                        return false;
                    }
                    let type_args = |max: usize| -> bool {
                        match &seg.arguments {
                            syn::PathArguments::AngleBracketed(a) => a
                                .args
                                .iter()
                                .filter_map(|arg| match arg {
                                    syn::GenericArgument::Type(t) => Some(t),
                                    _ => None,
                                })
                                .take(max)
                                .any(|t| ty_may_recurse(t, true)),
                            _ => false,
                        }
                    };
                    if let Some(arity) = is_indirection(&name) {
                        return type_args(arity);
                    }
                    if is_wrapper_name(&name) {
                        return match &seg.arguments {
                            syn::PathArguments::AngleBracketed(a) => a.args.iter().any(|arg| match arg {
                                syn::GenericArgument::Type(t) => ty_may_recurse(t, under_indirection),
                                _ => false,
                            }),
                            _ => under_indirection,
                        };
                    }
                    if let syn::PathArguments::AngleBracketed(a) = &seg.arguments {
                        if a.args.iter().any(|arg| match arg {
                            syn::GenericArgument::Type(t) => ty_may_recurse(t, under_indirection),
                            _ => false,
                        }) {
                            return true;
                        }
                    }
                    under_indirection
                }
                syn::Type::Reference(r) => ty_may_recurse(&r.elem, under_indirection),
                syn::Type::Slice(s) => ty_may_recurse(&s.elem, under_indirection),
                syn::Type::Array(a) => ty_may_recurse(&a.elem, under_indirection),
                syn::Type::Tuple(t) => t.elems.iter().any(|e| ty_may_recurse(e, under_indirection)),
                syn::Type::Paren(p) => ty_may_recurse(&p.elem, under_indirection),
                syn::Type::Group(g) => ty_may_recurse(&g.elem, under_indirection),
                _ => under_indirection,
            }
        }

        if self.holds_itself() {
            return true;
        }
        let fields: Vec<&Field> = match &self.body {
            Body::Struct { shape, .. } => shape.fields().iter().collect(),
            Body::Enum { vars, .. } => vars.iter().flat_map(|v| v.shape.fields()).collect(),
        };
        fields.iter().filter(|f| !f.skip()).any(|f| ty_may_recurse(&f.ty, false))
    }
}

/// The one field a `transparent` struct, or one of one field, is:
/// [`check`]'s, which runs before [`parse`] applies a direction, of
/// the fields not `skip`ped either way.
fn only_field(c: &Container) -> Option<&Field> {
    let Body::Struct { shape, .. } = &c.body else { return None };
    let mut read = shape.fields().iter().filter(|f| !f.skip());
    let one = read.next()?;
    read.next().is_none().then_some(one)
}

/// The field a struct is read and written as, before a direction is
/// applied: `transparent`, or a tuple of one field not `skip`ped
/// either way — [`check`]'s view, the recursion it refuses held of.
fn the_newtype(c: &Container) -> Option<&Field> {
    let Body::Struct { shape, .. } = &c.body else { return None };
    let one = match shape {
        Shape::Tuple(f) => f.iter().filter(|f| !f.skip()).count() == 1,
        _ => c.said.has("transparent"),
    };
    one.then(|| only_field(c)).flatten()
}

// ---- parsing the attributes ------------------------------------------

/// Where an attribute stands, which decides what it may say.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Place {
    Container,
    Field,
    Variant,
}

impl Place {
    fn shown(self) -> &'static str {
        match self {
            Place::Container => "a struct or an enum",
            Place::Field => "a field",
            Place::Variant => "a variant",
        }
    }
}

/// What a key's value is parsed as.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    Flag,
    Str,
    Int,
    Path,
    Type,
    /// A flag, or `= <expr>`.
    FlagOrExpr,
}

/// Every key this crate reads, where it may stand and what it holds.
const KEYS: &[(&str, &[Place], Kind)] = &[
    ("rename_all", &[Place::Container, Place::Variant], Kind::Str),
    ("rename_all_fields", &[Place::Container], Kind::Str),
    ("deny_unknown", &[Place::Container], Kind::Flag),
    ("default", &[Place::Container, Place::Field, Place::Variant], Kind::FlagOrExpr),
    ("transparent", &[Place::Container], Kind::Flag),
    ("from", &[Place::Container, Place::Field], Kind::Type),
    ("try_from", &[Place::Container, Place::Field], Kind::Type),
    ("into", &[Place::Container, Place::Field], Kind::Type),
    ("bound", &[Place::Container], Kind::Str),
    ("read_bound", &[Place::Container], Kind::Str),
    ("write_bound", &[Place::Container], Kind::Str),
    ("alias_all", &[Place::Container, Place::Variant], Kind::Str),
    ("crate", &[Place::Container], Kind::Path),
    ("tag", &[Place::Container], Kind::Str),
    ("content", &[Place::Container], Kind::Str),
    ("tag_alias", &[Place::Container], Kind::Str),
    ("content_alias", &[Place::Container], Kind::Str),
    ("untagged", &[Place::Container], Kind::Flag),
    ("array", &[Place::Container], Kind::Flag),
    ("repr", &[Place::Container], Kind::Flag),
    ("expecting", &[Place::Container], Kind::Str),
    ("allow_undecided", &[Place::Container], Kind::Flag),
    ("name", &[Place::Field, Place::Variant], Kind::Str),
    ("alias", &[Place::Field, Place::Variant], Kind::Str),
    ("skip", &[Place::Field, Place::Variant], Kind::Flag),
    ("skip_read", &[Place::Field], Kind::Flag),
    ("skip_write", &[Place::Field], Kind::Flag),
    ("skip_if", &[Place::Field], Kind::Path),
    ("keep_none", &[Place::Field], Kind::Flag),
    ("required", &[Place::Field], Kind::Flag),
    ("as", &[Place::Field], Kind::Type),
    ("validate", &[Place::Container, Place::Field], Kind::Path),
    ("flatten", &[Place::Field], Kind::Flag),
    ("prefix", &[Place::Field], Kind::Str),
    ("key", &[Place::Field], Kind::Int),
    ("rest", &[Place::Field], Kind::Flag),
    ("index", &[Place::Variant], Kind::Int),
    ("other", &[Place::Variant], Kind::Flag),
    ("ext", &[Place::Container], Kind::Int),
];

/// A key a format's derive reads in its own namespace beside these:
/// XML's `attr`, `text`; DER's `explicit = 0`. Its value, where it has
/// one, is an expression.
pub struct OwnKey {
    pub key: &'static str,
    pub places: &'static [Place],
    /// Whether it takes `= value`.
    pub valued: bool,
}

/// One `key` or `key = value` of an attribute, parsed.
#[derive(Clone)]
pub struct Said {
    pub key: String,
    pub span: Span,
    pub value: Value,
    /// Whether it was said in the format's own namespace.
    pub own: bool,
}

#[derive(Clone)]
pub enum Value {
    None,
    Str(syn::LitStr),
    /// The integer, and where its digits stand.
    Int(i64, Span),
    Path(syn::Path),
    Type(syn::Type),
    Expr(syn::Expr),
    /// `rename_all(read = "…", write = "…")`: a convention each way.
    Split(Option<syn::LitStr>, Option<syn::LitStr>),
}

/// The keys of the shared namespace and of the format's on `attrs`, in
/// the order they are to be applied: the shared first, the format's
/// after, so that the format's win. The format is its [`Spec`], its
/// own namespace and keys among what it says.
pub fn said(attrs: &[syn::Attribute], spec: &'static Spec, place: Place) -> syn::Result<Vec<Said>> {
    let mut shared = Vec::new();
    let mut mine = Vec::new();
    for a in attrs {
        let ns = if a.path().is_ident("parso") {
            false
        } else if a.path().is_ident(spec.ns) {
            true
        } else {
            continue;
        };
        let list = match &a.meta {
            syn::Meta::List(l) => l,
            _ => {
                return Err(syn::Error::new_spanned(
                    a,
                    format!("write it as `#[{}(...)]`, a list of what it says", if ns { spec.ns } else { "parso" }),
                ));
            }
        };
        let parser = |input: ParseStream| -> syn::Result<Vec<Said>> {
            let mut out = Vec::new();
            while !input.is_empty() {
                out.push(one(input, spec, place, ns)?);
                if input.is_empty() {
                    break;
                }
                input.parse::<Token![,]>()?;
            }
            Ok(out)
        };
        let parsed = parser.parse2(list.tokens.clone())?;
        // Another format's alone key in the shared namespace is passed
        // over; in the format's own it is an error, made in `one`.
        let parsed = parsed.into_iter().filter(|s| ns || !spec.passes.iter().any(|(k, _, _)| *k == s.key));
        if ns { mine.extend(parsed) } else { shared.extend(parsed) }
    }
    shared.extend(mine);
    Ok(shared)
}

fn one(input: ParseStream, spec: &'static Spec, place: Place, ns: bool) -> syn::Result<Said> {
    let key = Ident::parse_any(input)?;
    let name = key.unraw().to_string();
    let span = key.span();
    // `crate = path` is the format's own key: how the emitted code
    // names that format's crate. One path would be one crate for every
    // format at once, which the shared namespace is, so it is refused
    // there, said where the format's own namespace is.
    if !ns && name == "crate" {
        return Err(syn::Error::new(
            span,
            format!(
                "`crate` names one format's crate, so it goes in that format's own \
                 namespace, `#[{}(...)]`, and not in `#[parso(...)]`, which every format reads",
                spec.ns
            ),
        ));
    }
    let valued = input.peek(Token![=]);
    // A key both own and shared is the shared one where the own is not said.
    let shared = KEYS.iter().any(|(k, _, _)| *k == name);
    if ns && let Some(o) = spec.own_keys.iter().find(|o| o.key == name && (o.places.contains(&place) || !shared)) {
        if !o.places.contains(&place) {
            return Err(misplaced(&name, span, place, o.places));
        }
        let value = if valued {
            input.parse::<Token![=]>()?;
            Value::Expr(input.parse()?)
        } else if o.valued {
            return Err(syn::Error::new(span, format!("`{name}` takes a value: `{name} = …`")));
        } else {
            Value::None
        };
        return Ok(Said { key: name, span, value, own: ns });
    }
    let Some(&(_, places, kind)) = KEYS.iter().find(|(k, _, _)| *k == name) else {
        let mut known: Vec<&str> = KEYS.iter().filter(|(_, p, _)| p.contains(&place)).map(|(k, _, _)| *k).collect();
        if ns {
            known.extend(spec.own_keys.iter().filter(|o| o.places.contains(&place)).map(|o| o.key));
        }
        let near = parso_core::error::nearest(&name, &known).map(|n| format!(" (did you mean `{n}`?)")).unwrap_or_default();
        return Err(syn::Error::new(
            span,
            format!("`{name}` is no attribute of {} here{near}; it may be one of: {}", place.shown(), known.join(", ")),
        ));
    };
    // A shared key that is another format's alone is that format's, in
    // its own namespace or the shared one: here it is refused, said
    // with whose it is.
    if ns && let Some(&(_, owner, owner_ns)) = spec.passes.iter().find(|(k, _, _)| *k == name) {
        return Err(syn::Error::new(
            span,
            format!(
                "`{name}` is {owner}'s alone; `#[{}(...)]` has no such key: say it in `#[{owner_ns}(...)]`, or in `#[parso(...)]`, which the other formats' derives pass over",
                spec.ns
            ),
        ));
    }
    if !places.contains(&place) {
        return Err(misplaced(&name, span, place, places));
    }
    if matches!(name.as_str(), "rename_all" | "rename_all_fields") && input.peek(syn::token::Paren) {
        let inner;
        syn::parenthesized!(inner in input);
        let (mut read, mut write) = (None, None);
        while !inner.is_empty() {
            let way = Ident::parse_any(&inner)?;
            inner.parse::<Token![=]>()?;
            let lit: syn::LitStr = inner.parse()?;
            match way.to_string().as_str() {
                "read" => read = Some(lit),
                "write" => write = Some(lit),
                _ => return Err(syn::Error::new(way.span(), format!("`{name}(read = \"…\", write = \"…\")` says a convention each way"))),
            }
            if !inner.is_empty() {
                inner.parse::<Token![,]>()?;
            }
        }
        if !spec.by_name {
            return Err(syn::Error::new(span, format!("{} reads and writes one name: `{name} = \"…\"`", spec.shown)));
        }
        return Ok(Said { key: name, span, value: Value::Split(read, write), own: ns });
    }
    let value = match (kind, valued) {
        (Kind::Flag, false) | (Kind::FlagOrExpr, false) => Value::None,
        (Kind::Flag, true) => return Err(syn::Error::new(span, format!("`{name}` takes no value: write `{name}` alone"))),
        (_, false) => {
            let what = match kind {
                Kind::Str => "a string",
                Kind::Int => "an integer",
                Kind::Path => "a path",
                Kind::Type => "a type",
                _ => "a value",
            };
            return Err(syn::Error::new(span, format!("`{name}` takes {what}: `{name} = …`")));
        }
        (kind, true) => {
            input.parse::<Token![=]>()?;
            match kind {
                Kind::Str => Value::Str(input.parse().map_err(|e| {
                    syn::Error::new(e.span(), format!("`{name}` takes a string: `{name} = \"…\"`"))
                })?),
                Kind::Int => {
                    let neg = input.parse::<Option<Token![-]>>()?.is_some();
                    let lit: syn::LitInt = input.parse().map_err(|e| {
                        syn::Error::new(e.span(), format!("`{name}` takes an integer: `{name} = 1`"))
                    })?;
                    let n: i64 = lit.base10_parse()?;
                    Value::Int(if neg { -n } else { n }, lit.span())
                }
                Kind::Path => Value::Path(
                    path_or_str(input).map_err(|_| syn::Error::new(span, format!("`{name}` takes a path: `{name} = path::to`")))?,
                ),
                Kind::Type => Value::Type(
                    if input.peek(syn::LitStr) { input.parse::<syn::LitStr>()?.parse() } else { input.parse() }
                        .map_err(|_| syn::Error::new(span, format!("`{name}` takes a type: `{name} = Type`")))?,
                ),
                Kind::FlagOrExpr => Value::Expr(
                    input
                        .parse()
                        .map_err(|_| syn::Error::new(span, format!("`{name}` takes an expression after `=`: `{name} = …`, or nothing")))?,
                ),
                Kind::Flag => unreachable!("refused above"),
            }
        }
    };
    if let Some((_, _, reason)) = spec.refuses.iter().find(|(at, keys, _)| at.contains(&place) && keys.contains(&name.as_str())) {
        return Err(syn::Error::new(span, format!("`{name}` is not read from {}{reason}", spec.shown)));
    }
    Ok(Said { key: name, span, value, own: ns })
}

fn path_or_str(input: ParseStream) -> syn::Result<syn::Path> {
    if input.peek(syn::LitStr) {
        input.parse::<syn::LitStr>()?.parse()
    } else {
        input.parse()
    }
}

fn misplaced(name: &str, span: Span, place: Place, places: &[Place]) -> syn::Error {
    let goes: Vec<&str> = places.iter().map(|p| p.shown()).collect();
    syn::Error::new(span, format!("`{name}` goes on {}, not on {}", goes.join(" or "), place.shown()))
}

fn str_of(v: &Value) -> String {
    match v {
        Value::Str(s) => s.value(),
        _ => unreachable!("parsed as a string"),
    }
}

fn str_lit(v: &Value) -> &syn::LitStr {
    match v {
        Value::Str(s) => s,
        _ => unreachable!("parsed as a string"),
    }
}

/// `Default::default()`, what `default` alone is.
fn default_expr() -> syn::Expr {
    syn::parse_quote! { ::core::default::Default::default() }
}

// ---- the model -------------------------------------------------------

/// `Wrapper<Inner>` for the named wrapper, as the type spells it. A
/// type held through a `$t:ty`, or written parenthesized, is a
/// `Group` or a `Paren` around what it spells, and is peeled to it.
pub fn inside<'t>(ty: &'t syn::Type, wrapper: &str) -> Option<&'t syn::Type> {
    let mut ty = ty;
    loop {
        ty = match ty {
            syn::Type::Group(g) => &g.elem,
            syn::Type::Paren(p) => &p.elem,
            _ => break,
        };
    }
    if let syn::Type::Path(p) = ty
        && let Some(seg) = p.path.segments.last()
        && seg.ident == wrapper
        && let syn::PathArguments::AngleBracketed(args) = &seg.arguments
        && args.args.len() == 1
        && let Some(syn::GenericArgument::Type(inner)) = args.args.first()
    {
        return Some(inner);
    }
    None
}

/// The conventions a `rename_all` or `rename_all_fields` says, as read
/// and as written.
fn cases_of(value: &Value) -> syn::Result<(Option<Case>, Option<Case>)> {
    Ok(match value {
        Value::Split(read, write) => (read.as_ref().map(case_of_lit).transpose()?, write.as_ref().map(case_of_lit).transpose()?),
        v => {
            let c = case_of(v)?;
            (Some(c), Some(c))
        }
    })
}

/// The convention an `alias_all`, `rename_all` or `rename_all_fields` says.
fn case_of(value: &Value) -> syn::Result<Case> {
    case_of_lit(str_lit(value))
}

fn case_of_lit(lit: &syn::LitStr) -> syn::Result<Case> {
    parse_case(&lit.value()).ok_or_else(|| {
        syn::Error::new_spanned(
            lit,
            "unknown rename_all convention (expected lowercase, UPPERCASE, PascalCase, camelCase, \
             snake_case, SCREAMING_SNAKE_CASE, kebab-case, SCREAMING-KEBAB-CASE)",
        )
    })
}

/// A field's or variant's own name under `rename_all`.
fn spelled(ident: &Ident, case: Option<Case>, what: &str) -> syn::Result<String> {
    let own = ident.unraw().to_string();
    match case {
        None => Ok(own),
        Some(c) => {
            let name = if what == "variant" { c.variant(&own) } else { c.field(&own) };
            if name.is_empty() {
                return Err(syn::Error::new(
                    ident.span(),
                    format!("the {what} name converts to nothing under `rename_all` (name it with `#[parso(name = \"…\")]`)"),
                ));
            }
            Ok(name)
        }
    }
}

/// The conventions a field's or a variant's name is spelt by: as read,
/// as written, and one more name read beside them (`alias_all`).
#[derive(Clone, Copy, Default)]
struct Naming {
    read: Option<Case>,
    write: Option<Case>,
    alias: Option<Case>,
}

impl Naming {
    fn of((read, write): (Option<Case>, Option<Case>), alias: Option<Case>) -> Naming {
        Naming { read, write, alias }
    }

    /// `ident`'s name as read, as written where that is another, and
    /// its alias where that is another.
    fn names(self, ident: &Ident, what: &str) -> syn::Result<(String, Option<String>, Option<String>)> {
        let name = spelled(ident, self.read, what)?;
        let write = Some(spelled(ident, self.write, what)?).filter(|w| *w != name);
        let alias = self.alias.map(|a| spelled(ident, Some(a), what)).transpose()?.filter(|a| *a != name);
        Ok((name, write, alias))
    }
}

/// What another conversion's key beside a field's is refused with, at
/// the key that says it: the keys a read is by, and those a write is.
const ONE_READ: &str = "a field is read by one conversion: `as`, `from` or `try_from`, not two of them";
const ONE_WRITE: &str = "a field is written by one conversion: `as` or `into`, not both";

fn parse_field(
    f: &syn::Field,
    place: usize,
    naming: Naming,
    spec: &'static Spec,
) -> syn::Result<Field> {
    let (member, ident) = match &f.ident {
        Some(id) => (syn::Member::Named(id.clone()), id.clone()),
        None => (syn::Member::Unnamed(syn::Index::from(place)), quote::format_ident!("__{}", place)),
    };
    let (mut name, mut write_name, all_alias) = match &f.ident {
        Some(id) => naming.names(id, "field")?,
        None => (place.to_string(), None, None),
    };
    let mut field = Field {
        member,
        ident,
        name: String::new(),
        key: None,
        aliases: Vec::new(),
        default: None,
        role: Role::Keyed,
        skip_if: None,
        keep_none: false,
        required: false,
        skip_read: false,
        skip_write: false,
        read: Via::Own,
        write: Via::Own,
        validate: None,
        write_name: None,
        ty: f.ty.clone(),
        inner_ty: inside(&f.ty, "Option").cloned(),
        span: f.span(),
        said: Keys::default(),
    };
    let mut own_aliases: Option<Vec<String>> = None;
    let mut aliases = Vec::new();
    let mut key = None;
    let mut prefix = None;
    let (mut keep_none_at, mut validate_at) = (None, None);
    let (mut skip, mut flatten, mut rest) = (false, false, false);
    field.said = Keys(said(&f.attrs, spec, Place::Field)?);
    for s in field.said.0.clone() {
        match s.key.as_str() {
            "name" => {
                let v = str_of(&s.value);
                if v.is_empty() {
                    return Err(syn::Error::new_spanned(str_lit(&s.value), "a name cannot be empty"));
                }
                name = v;
                write_name = None;
            }
            "alias" => {
                let v = str_of(&s.value);
                if v.is_empty() {
                    return Err(syn::Error::new_spanned(str_lit(&s.value), "a name cannot be empty"));
                }
                if s.own {
                    own_aliases.get_or_insert_with(Vec::new).push(v);
                } else {
                    aliases.push(v);
                }
            }
            "default" => {
                field.default = Some(match s.value {
                    Value::Expr(e) => e,
                    _ => default_expr(),
                })
            }
            "skip" => skip = true,
            "skip_read" => field.skip_read = true,
            "skip_write" => field.skip_write = true,
            "skip_if" => {
                if let Value::Path(p) = s.value {
                    field.skip_if = Some(p)
                }
            }
            "keep_none" => {
                field.keep_none = true;
                keep_none_at = Some(s.span);
            }
            "required" => {
                if !field.optional() {
                    return Err(syn::Error::new(s.span, "`required` is said of an `Option` field, which is otherwise `None` when absent"));
                }
                if !spec.null {
                    return Err(syn::Error::new(s.span, format!("{} has no null to write a required `None` as", spec.shown)));
                }
                // Written as null when `None`, so that it is there to read.
                field.required = true;
                field.keep_none = true;
                keep_none_at = Some(s.span);
            }
            // One conversion a direction, each key parsed into the
            // direction's one `Via`: another conversion's key beside
            // it is refused where it stands (`Via::beside`), the same
            // key again taking the later, as a key's does — the
            // format's own namespace over the shared. `as` is both
            // directions', so it stands beside neither's other key.
            "as" => {
                if let Value::Type(t) = s.value {
                    if field.read.beside("as") {
                        return Err(syn::Error::new(s.span, ONE_READ));
                    }
                    if field.write.beside("as") {
                        return Err(syn::Error::new(s.span, ONE_WRITE));
                    }
                    field.write = Via::As(t.clone());
                    field.read = Via::As(t);
                }
            }
            "from" | "try_from" => {
                if field.read.beside(&s.key) {
                    return Err(syn::Error::new(s.span, ONE_READ));
                }
                if let Value::Type(t) = s.value {
                    field.read = if s.key == "try_from" { Via::TryFrom(t) } else { Via::From(t) };
                }
            }
            "into" => {
                if field.write.beside("into") {
                    return Err(syn::Error::new(s.span, ONE_WRITE));
                }
                if let Value::Type(t) = s.value {
                    field.write = Via::Into(t);
                }
            }
            "validate" => {
                validate_at = Some(s.span);
                if let Value::Path(p) = s.value {
                    field.validate = Some(p);
                }
            }
            "flatten" => flatten = true,
            "prefix" => prefix = Some((str_of(&s.value), s.span)),
            "key" => {
                if let Value::Int(n, _) = s.value {
                    key = Some(n)
                }
            }
            "rest" => rest = true,
            _ => {}
        }
    }
    // A field of `PhantomData<…>`, nothing said of it, is absent and
    // not required: neither read nor written, as `skip` says of one,
    // for it holds nothing of the format's — a parameter the type is
    // of. Before, it was a field as any other: written as `()` is and
    // asked of the input, `{"marker":null}` for `marker: PhantomData<u8>`.
    if !skip && !flatten && !rest && inside(&field.ty, "PhantomData").is_some() {
        skip = true;
    }
    field.aliases = own_aliases.unwrap_or(aliases);
    if let Some(n) = key {
        write_name = None;
        if spec.int_keys {
            field.key = Some(n);
        } else {
            // A format whose keys are text says the integer's digits.
            name = n.to_string();
        }
    }
    if let Some(a) = all_alias.filter(|a| *a != name && !field.aliases.contains(a)) {
        field.aliases.push(a);
    }
    field.name = name;
    field.write_name = write_name;
    if let Some((_, span)) = &prefix
        && !flatten
    {
        return Err(syn::Error::new(*span, "`prefix` is said of a `flatten` field, the names of whose fields it begins"));
    }
    if let Some(span) = validate_at.filter(|_| flatten || rest || skip) {
        return Err(syn::Error::new(span, "`validate` checks a value read by its type, `from` or `try_from`: a `flatten`, `rest` or `skip` field is not read so"));
    }
    if field.skip_if.is_some() && (flatten || rest) {
        let span = field.said.get("skip_if").map(|s| s.span).unwrap_or(field.span);
        return Err(syn::Error::new(
            span,
            "`skip_if` is not said of a `flatten` or `rest` field: those write many pairs of their own, and no one pair is the field's to leave out",
        ));
    }
    if let Via::As(as_ty) = &field.read {
        let span = field.said.get("as").map(|s| s.span).unwrap_or(field.span);
        // `from` and `into` were refused where they stood (ONE_READ,
        // ONE_WRITE); the text still names them, an adapter being beside
        // neither.
        if field.validate.is_some() || flatten || rest {
            return Err(syn::Error::new(
                span,
                "a field is read and written by its adapter, `as`, alone: not beside `from`, `into`, `validate`, `flatten` or `rest`",
            ));
        }
        // The containers an adapter composes, one `Option` stripped from
        // both sides: an `Option` field's adapter is one of an `Option`
        // (the null is the read's own wrapper), and after that strip a
        // `Vec` field's one of a `Vec`.
        if field.optional() && inside(as_ty, "Option").is_none() {
            return Err(syn::Error::new(span, "an `Option` field's adapter is one of an `Option`: `as = Option<…>`"));
        }
        if field.adapted().is_some_and(|(a, t)| inside(t, "Vec").is_some() && inside(a, "Vec").is_none()) {
            return Err(syn::Error::new(span, "a `Vec` field's adapter is one of a `Vec`: `as = Vec<…>`"));
        }
    }
    if spec.by_name && f.ident.is_none() && field.default.is_some() && !skip {
        let span = field.said.get("default").map(|s| s.span).unwrap_or(field.span);
        return Err(syn::Error::new(
            span,
            "`default` is said of a field read by its name or key, which can be absent: a field read by its place is always there, the array's count being exact",
        ));
    }
    if field.nested() {
        if !spec.null {
            let shown = spec.shown;
            return Err(syn::Error::new_spanned(&field.ty, format!("{shown} has no null to tell `Some(None)` from a field left out")));
        }
        if let Some(span) = keep_none_at {
            return Err(syn::Error::new(span, "a `None` written as null (`keep_none`, `required`) is read back as `Some(None)` of an `Option<Option<_>>`"));
        }
    }
    if let Some(span) = keep_none_at {
        if !field.optional() {
            return Err(syn::Error::new(span, "`keep_none` is said of an `Option` field"));
        }
        if !spec.null {
            return Err(syn::Error::new(span, format!("{} has no null to write a `None` as", spec.shown)));
        }
    }
    // An `Option` field with a `default` keeps its `None`, written as
    // null and not left out: a `None` left out is an absent field, and
    // an absent field reads back as the default. A format with no null
    // to write it as refuses the combination at the `default` key.
    if spec.by_name && field.optional() && field.default.is_some() && !(skip || flatten || rest) {
        if !spec.null {
            let span = field.said.get("default").map(|s| s.span).unwrap_or(field.span);
            return Err(syn::Error::new(
                span,
                format!("{} has no null: `None` beside a `default` would read back as the default", spec.shown),
            ));
        }
        field.keep_none = true;
    }
    field.role = match (skip, flatten, rest) {
        (false, false, false) => Role::Keyed,
        (true, false, false) => Role::Skip { placed: false },
        (false, true, false) => Role::Flatten(prefix.map(|(p, _)| p).unwrap_or_default()),
        (false, false, true) => Role::Rest,
        _ => return Err(syn::Error::new(field.span, "a field is one of `flatten`, `rest` and `skip`, not more")),
    };
    if rest && !spec.keeps_rest {
        return Err(syn::Error::new(field.span, format!("{} keeps no fields as their bytes: `rest` is for JSON, MessagePack, CBOR and BSON", spec.shown)));
    }
    Ok(field)
}

fn parse_fields(fields: &Fields, naming: Naming, spec: &'static Spec) -> syn::Result<Shape> {
    Ok(match fields {
        Fields::Named(n) => Shape::Named(
            n.named.iter().enumerate().map(|(i, f)| parse_field(f, i, naming, spec)).collect::<syn::Result<_>>()?,
        ),
        Fields::Unnamed(u) => Shape::Tuple(
            u.unnamed.iter().enumerate().map(|(i, f)| parse_field(f, i, Naming::default(), spec)).collect::<syn::Result<_>>()?,
        ),
        Fields::Unit => Shape::Unit,
    })
}

/// A variant, named under the enum's `rename_all`; its fields under its
/// own `rename_all`, or else the enum's `rename_all_fields`, as serde's.
fn parse_variant(
    v: &syn::Variant,
    naming: Naming,
    mut fields_naming: Naming,
    spec: &'static Spec,
) -> syn::Result<Var> {
    let (mut name, mut write_name, all_alias) = naming.names(&v.ident, "variant")?;
    let mut aliases = Vec::new();
    let mut own_aliases: Option<Vec<String>> = None;
    let mut index = None;
    let mut other = false;
    let mut skip = false;
    let mut default = false;
    let said = Keys(said(&v.attrs, spec, Place::Variant)?);
    for s in said.0.iter().cloned() {
        match s.key.as_str() {
            "name" => {
                let n = str_of(&s.value);
                if n.is_empty() {
                    return Err(syn::Error::new_spanned(str_lit(&s.value), "a name cannot be empty"));
                }
                name = n;
                write_name = None;
            }
            "alias" => {
                let n = str_of(&s.value);
                if n.is_empty() {
                    return Err(syn::Error::new_spanned(str_lit(&s.value), "a name cannot be empty"));
                }
                if s.own { own_aliases.get_or_insert_with(Vec::new).push(n) } else { aliases.push(n) }
            }
            "index" => {
                if let Value::Int(n, _) = s.value {
                    index = Some(n)
                }
            }
            "rename_all" => (fields_naming.read, fields_naming.write) = cases_of(&s.value)?,
            "alias_all" => fields_naming.alias = Some(case_of(&s.value)?),
            "skip" => skip = true,
            "default" => {
                if matches!(s.value, Value::Expr(_)) {
                    return Err(syn::Error::new(s.span, "a variant is `default` alone, what a map without the tag reads as"));
                }
                default = true
            }
            "other" => {
                if !matches!(&v.fields, Fields::Unit) && !matches!(&v.fields, Fields::Unnamed(u) if u.unnamed.len() == 1) {
                    return Err(syn::Error::new(
                        s.span,
                        "`other` is said of a variant of no fields, what a name none of the others has reads as, or of one that holds the name, `Other(String)`",
                    ));
                }
                other = true
            }
            _ => {}
        }
    }
    let shape = parse_fields(&v.fields, fields_naming, spec)?;
    // A variant's `rename_all` names its fields; one of fields by place
    // has none.
    if let (Shape::Tuple(_), Some(s)) = (&shape, said.get("rename_all")) {
        return Err(syn::Error::new(s.span, "`rename_all` on a variant names its fields: a variant of fields by place has none"));
    }
    for f in shape.fields() {
        if f.rest() {
            return Err(syn::Error::new(f.span, "`flatten` and `rest` are said of a struct's fields, not a variant's"));
        }
    }
    let mut aliases = own_aliases.unwrap_or(aliases);
    if let Some(a) = all_alias.filter(|a| *a != name && !aliases.contains(a)) {
        aliases.push(a);
    }
    Ok(Var { ident: v.ident.clone(), name, write_name, aliases, index, other, skip, default, shape, span: v.span(), said })
}

/// The container read off `input` for `fmt`, in the direction `dir`:
/// every attribute parsed, what cannot be read back refused, and the
/// direction applied — a field `skip_read` or `skip_write` in it
/// alone a `skip`, the write names the names a write sees. The format
/// is its [`Spec`], as the crate that derives it owns it.
pub fn parse(input: &DeriveInput, spec: &'static Spec, dir: Direction) -> syn::Result<Container> {
    let (mut rename_all, mut rename_all_fields, mut alias_all) = ((None, None), None, None);
    let mut c = Container {
        input: input.clone(),
        spec,
        ident: input.ident.clone(),
        rename_all: None,
        deny_unknown: false,
        read: Via::Own,
        write: Via::Own,
        validate: None,
        bound: None,
        read_bound: None,
        write_bound: None,
        krate: None,
        expecting: None,
        allow_undecided: false,
        said: Keys::default(),
        body: Body::Struct { shape: Shape::Unit, layout: Layout::Map, default: None },
        untagged: Vec::new(),
    };
    let (mut tag, mut untagged, mut content) = (None, None, None::<(String, proc_macro2::Span)>);
    let (mut tag_aliases, mut content_aliases, mut default) = (Vec::new(), Vec::new(), None);
    let mut alias_at: Option<(String, Span)> = None;
    c.said = Keys(said(&input.attrs, spec, Place::Container)?);
    for s in c.said.0.clone() {
        match s.key.as_str() {
            "rename_all" => rename_all = cases_of(&s.value)?,
            "rename_all_fields" => rename_all_fields = Some((cases_of(&s.value)?, s.span)),
            "alias_all" => alias_all = Some(case_of(&s.value)?),
            "read_bound" | "write_bound" => {
                let lit = str_lit(&s.value);
                let preds = syn::punctuated::Punctuated::<syn::WherePredicate, Token![,]>::parse_terminated
                    .parse_str(&lit.value())
                    .map_err(|e| syn::Error::new_spanned(lit, format!("`{}` is where-clause bounds, `\"T: Clone\"`: {e}", s.key)))?;
                let preds = Some(preds.into_iter().collect());
                if s.key == "read_bound" { c.read_bound = preds } else { c.write_bound = preds }
            }
            "crate" => c.krate = if let Value::Path(p) = s.value { Some(p) } else { None },
            "deny_unknown" => c.deny_unknown = true,
            "default" => {
                default = Some(match s.value {
                    Value::Expr(e) => e,
                    _ => default_expr(),
                })
            }
            // One conversion a direction, as a field's: `from` beside
            // `try_from` refused at the second, into the type's one
            // `Via` each.
            "from" | "try_from" => {
                if c.read.beside(&s.key) {
                    return Err(syn::Error::new(s.span, "a type is read `from` one type or `try_from` one, not both"));
                }
                if let Value::Type(t) = s.value {
                    c.read = if s.key == "try_from" { Via::TryFrom(t) } else { Via::From(t) };
                }
            }
            "into" => {
                if let Value::Type(t) = s.value {
                    c.write = Via::Into(t);
                }
            }
            "validate" => c.validate = if let Value::Path(p) = s.value { Some(p) } else { None },
            "bound" => {
                let lit = str_lit(&s.value);
                let preds = syn::punctuated::Punctuated::<syn::WherePredicate, Token![,]>::parse_terminated
                    .parse_str(&lit.value())
                    .map_err(|e| syn::Error::new_spanned(lit, format!("`bound` is where-clause bounds, `\"T: Clone\"`: {e}")))?;
                c.bound = Some(preds.into_iter().collect());
            }
            "tag" => {
                let lit = str_lit(&s.value);
                if lit.value().is_empty() {
                    return Err(syn::Error::new_spanned(lit, "the tag key cannot be empty"));
                }
                tag = Some((lit.value(), s.span));
            }
            "untagged" => untagged = Some(s.span),
            "content" => {
                let lit = str_lit(&s.value);
                if lit.value().is_empty() {
                    return Err(syn::Error::new_spanned(lit, "the content key cannot be empty"));
                }
                content = Some((lit.value(), s.span));
            }
            "tag_alias" | "content_alias" => {
                let lit = str_lit(&s.value);
                if lit.value().is_empty() {
                    return Err(syn::Error::new_spanned(lit, "a key cannot be empty"));
                }
                if s.key == "tag_alias" { tag_aliases.push(lit.value()) } else { content_aliases.push(lit.value()) }
                alias_at.get_or_insert((s.key.clone(), s.span));
            }
            "expecting" => c.expecting = Some(str_of(&s.value)),
            "allow_undecided" => c.allow_undecided = true,
            // `transparent`, `array`, `repr` and the format's own keys
            // are the body's and the derive's, read from `said` where
            // they stand.
            _ => {}
        }
    }
    c.rename_all = rename_all.0;
    for (aliases, of, what) in [
        (&tag_aliases, tag.is_some(), "tag"),
        (&content_aliases, content.is_some(), "content"),
    ] {
        if !aliases.is_empty() && !of {
            let span = alias_at.as_ref().map_or(input.ident.span(), |(_, span)| *span);
            return Err(syn::Error::new(span, format!("`{what}_alias` is another key of the {what}: say `{what} = \"…\"` too")));
        }
    }
    let tagged_at = tag.as_ref().map(|(_, span)| *span).or(untagged);
    // The tag or `untagged` said: the enum named, which a `repr`'s
    // discriminants are not told by.
    let named = tag.is_some() || untagged.is_some();
    let tagging = match (tag, untagged) {
        (Some(_), Some(span)) => {
            return Err(syn::Error::new(
                span,
                "an enum cannot be both `untagged` and `tag = \"…\"`: untagged dispatches on the payload's shape, `tag` on a key",
            ));
        }
        (Some((t, _)), None) => match content {
            Some((ct, span)) if ct == t => return Err(syn::Error::new(span, "the content key is the tag's: the two are keys of one map")),
            Some((ct, _)) => Tagging::Adjacent(t, ct),
            None => Tagging::Internal(t),
        },
        (None, Some(_)) | (None, None) if content.is_some() => {
            let span = content.map(|(_, span)| span).expect("said");
            return Err(syn::Error::new(span, "`content` is the key of what a variant holds beside its `tag = \"…\"`: say the tag too"));
        }
        (None, Some(_)) => Tagging::Untagged,
        (None, None) => Tagging::External,
    };
    c.body = match &input.data {
        Data::Struct(s) => {
            if let Some(span) = tagged_at.or(rename_all_fields.map(|(_, span)| span)) {
                return Err(syn::Error::new(span, "`tag`, `untagged` and `rename_all_fields` are said of an enum"));
            }
            Body::Struct {
                shape: parse_fields(&s.fields, Naming::of(rename_all, alias_all), spec)?,
                // `direct`, of the direction's skips, computes it.
                layout: Layout::Map,
                default,
            }
        }
        Data::Enum(e) => {
            if e.variants.is_empty() && !spec.empty_enum {
                return Err(syn::Error::new(input.ident.span(), "an enum of no variants has no value to read or write"));
            }
            if let Some(s) = c.said.get("transparent") {
                return Err(syn::Error::new(s.span, "`transparent` is said of a struct of one field"));
            }
            // `array` and `default` say what a struct's fields are: an
            // enum has none of its own, its variants told apart another
            // way (a variant's own `default` is what a map without the
            // `tag` reads as).
            if let Some(s) = c.said.get("array") {
                return Err(syn::Error::new(
                    s.span,
                    "`array` writes a struct as an array of its fields in order: it is said of a struct, not an enum",
                ));
            }
            if let Some(s) = c.said.get("default") {
                return Err(syn::Error::new(
                    s.span,
                    "`default` on a container is the `Default` a struct's absent fields take from: an enum has no fields of its own (a variant's `default` is what a map without the `tag` reads as)",
                ));
            }
            let fields_naming = Naming::of(rename_all_fields.map_or((None, None), |(cv, _)| cv), None);
            let vars = e
                .variants
                .iter()
                .map(|v| parse_variant(v, Naming::of(rename_all, alias_all), fields_naming, spec))
                .collect::<syn::Result<_>>()?;
            let repr = match c.said.get("repr") {
                // The units-only and no-tag check below is of it.
                Some(_) => Repr::Discriminant,
                None => Repr::Tagged { tagging, tag_aliases, content_aliases },
            };
            Body::Enum { vars, repr, skipped: Vec::new() }
        }
        Data::Union(_) => return Err(syn::Error::new(input.ident.span(), "a union is not derived: a struct or an enum is")),
    };
    // Under a `tag`, a variant that holds one value has that value's
    // fields beside the tag: its one field is flattened.
    if spec.by_name
        && let Body::Enum { vars, repr: Repr::Tagged { tagging: Tagging::Internal(_), .. }, .. } = &mut c.body
    {
        for v in vars.iter_mut().filter(|v| !v.other) {
            if let Shape::Tuple(fields) = &mut v.shape
                && let [one] = &mut fields[..]
                && one.is_keyed()
            {
                one.role = Role::Flatten(String::new());
                v.shape = Shape::Named(std::mem::take(fields));
            }
        }
    }
    if let Some(s) = c.said.get("repr") {
        let units = matches!(&c.body, Body::Enum { vars, .. } if vars.iter().all(|v| matches!(v.shape, Shape::Unit) && !v.other));
        if !units || named || !c.read.is_own() || !c.write.is_own() {
            return Err(syn::Error::new(s.span, "`repr` is said of an enum of unit variants, each read and written as its discriminant, by no name, tag or conversion"));
        }
    }
    if spec.by_name {
        check(&mut c)?;
    }
    let c = c.direct(dir);
    // A `&'static` reference a read makes of the input would outlive
    // it: refused here, in plain words, where the compiler would say
    // of `'i` and `'static` inside the expansion.
    if dir == Direction::Read {
        for f in c.every_field().iter().filter(|f| !f.skip() && f.read.is_own()) {
            let (ty, member) = (&f.ty, &f.member);
            if static_reference(ty) {
                return Err(syn::Error::new_spanned(
                    ty,
                    format!(
                        "`{}` is a `&'static` reference, and a read borrows from its input, which lives `'i`: nothing outliving the input \
                         reads into it; a `String`, or a reference of the type's own lifetime (`&'a str`, `Cow<'a, str>`), reads",
                        quote! { #member }
                    ),
                ));
            }
        }
    }
    Ok(c)
}

/// What cannot be read back as written is refused, and the untagged
/// pairs found ([`crate::untagged::pairs`]).
fn check(c: &mut Container) -> syn::Result<()> {
    // An `Option` field under the container's `default` keeps its
    // `None`, written as null and not left out: left out, it is an
    // absent field, and an absent field reads back as the default. A
    // format with no null to write it as refuses the combination at
    // the `default` key. Set before the untagged pairs are found, for
    // a kept `None` is a key always written.
    if let Body::Struct { default: Some(_), shape, .. } = &mut c.body
        && shape.fields().iter().any(|f| f.optional() && f.is_keyed())
    {
        if !c.spec.null {
            let span = c.said.get("default").map(|s| s.span).unwrap_or_else(|| c.ident.span());
            return Err(syn::Error::new(
                span,
                format!("{} has no null: `None` beside a `default` would read back as the default", c.spec.shown),
            ));
        }
        for f in shape.fields_mut().iter_mut().filter(|f| f.optional() && f.is_keyed()) {
            f.keep_none = true;
        }
    }
    match &c.body {
        Body::Struct { shape, .. } => {
            distinct_fields(&c.ident, shape.fields())?;
            if let Some(f) = the_newtype(c)
                && holds_only(&f.ty, &c.ident)
            {
                return Err(syn::Error::new_spanned(&f.ty, "this type holds only itself: reading it would never end"));
            }
            if let Some(s) = c.said.get("transparent").filter(|_| only_field(c).is_none()) {
                return Err(syn::Error::new(s.span, "`transparent` is said of a struct of one field (others `skip`ped)"));
            }
            // `transparent` stands alone: the struct is read and written
            // as its one field, and nothing the container says beside it
            // holds of it.
            if c.said.has("transparent") {
                for (key, why) in [
                    ("array", "the struct would be written as an array of its fields and as its one field, and it cannot be both"),
                    ("rename_all", "the struct is read and written as its one field, so no key of its own is there to rename"),
                    ("deny_unknown", "the struct is read and written as its one field, so no key of its own is there to be unknown"),
                    ("default", "the struct is read and written as its one field, so no field of its own is left absent to fill"),
                ] {
                    if let Some(s) = c.said.get(key) {
                        return Err(syn::Error::new(s.span, format!("`{key}` is beside `transparent`: {why}")));
                    }
                }
            }
            let rests = shape.fields().iter().filter(|f| f.rest()).count();
            if rests > 1 {
                return Err(syn::Error::new(c.ident.span(), "a struct keeps its unknown fields in one `rest` field"));
            }
            let flat = shape.fields().iter().find(|f| !f.is_keyed() && !f.skip());
            if let Some(f) = flat {
                if !matches!(shape, Shape::Named(_)) {
                    return Err(syn::Error::new(f.span, "`flatten` and `rest` are said of the fields of a struct of named fields"));
                }
                if c.array() {
                    return Err(syn::Error::new(f.span, "a struct written as an array has no keys to `flatten` or keep in `rest`"));
                }
            }
        }
        Body::Enum { vars, .. } => {
            let mut seen = std::collections::BTreeMap::new();
            for v in vars {
                for n in v.read_names() {
                    if let Some(prev) = seen.insert(n.to_owned(), v.ident.clone()) {
                        return Err(syn::Error::new(
                            v.ident.span(),
                            format!("`{}` has two variants named `{n}`: `{prev}` and `{}`", c.ident, v.ident),
                        ));
                    }
                }
                if let Shape::Named(fields) = &v.shape {
                    distinct_fields(&v.ident, fields)?;
                }
                // The one value is the variant's: its `None` would be written
                // as nothing. Under a `tag` it was flattened beside the tag.
                let mut kept = v.shape.fields().iter().filter(|f| !f.skip());
                if let (Shape::Tuple(_), Some(one), None, false) = (&v.shape, kept.next(), kept.next(), c.spec.null)
                    && one.optional()
                {
                    return Err(syn::Error::new_spanned(&one.ty, format!("{} has no null to write this variant's `None` as", c.spec.shown)));
                }
            }
            let mut idx = std::collections::BTreeMap::new();
            for v in vars {
                if let Some(i) = v.index
                    && let Some(prev) = idx.insert(i, v.ident.clone())
                {
                    return Err(syn::Error::new(v.span, format!("`{prev}` and `{}` have one index, {i}", v.ident)));
                }
            }
            // Where a variant's `index` is the value of the tag
            // (`Spec::int_tag`), the format's keys no integers, the
            // tag is a number and of every variant's `index` or
            // none's.
            if c.spec.int_tag
                && let Some(v) = vars.iter().find(|v| v.index.is_some())
            {
                if !matches!(c.tagging(), Tagging::Internal(_) | Tagging::Adjacent(..)) {
                    return Err(syn::Error::new(v.span, format!("in {} a variant's `index` is the value of its `tag`: it is of an enum with `tag = \"…\"`", c.spec.shown)));
                }
                if let Some(w) = vars.iter().find(|w| !w.other && w.index.is_none()) {
                    return Err(syn::Error::new(w.span, format!("in {} the tag is a number where a variant has an `index`, so each has one: `{}` has none", c.spec.shown, w.ident)));
                }
            }
            // An `other` that holds the name is read where the tag is
            // text: an `index` — an integer key, or where `int_tag`,
            // the tag's value — names a variant by no text it could
            // hold. The model refuses it, the write derive's check as
            // the read's.
            if matches!(c.tagging(), Tagging::Internal(_) | Tagging::Adjacent(..))
                && (c.spec.int_tag || c.spec.int_keys)
                && vars.iter().any(|v| v.index.is_some())
                && let Some(o) = vars.iter().find(|o| Container::holds_name(o))
            {
                return Err(syn::Error::new(o.span, "an `other` that holds the name is read where the tag is text, not an `index`"));
            }
            let defaults: Vec<&Var> = vars.iter().filter(|v| v.default).collect();
            if let Some(v) = defaults.first()
                && !matches!(c.tagging(), Tagging::Internal(_) | Tagging::Adjacent(..))
            {
                return Err(syn::Error::new(v.span, "a `default` variant is what a map without the `tag` reads as: it is of an enum with `tag`"));
            }
            if defaults.len() > 1 {
                return Err(syn::Error::new(defaults[1].span, "one variant is `default`, what a map without the tag reads as"));
            }
            let others: Vec<&Var> = vars.iter().filter(|v| v.other).collect();
            if others.len() > 1 {
                return Err(syn::Error::new(others[1].span, "one variant is `other`, what an unknown name reads as"));
            }
            if let Tagging::Internal(_) = c.tagging() {
                for v in vars {
                    if let Shape::Tuple(_) = &v.shape
                        && !Container::holds_name(v)
                    {
                        return Err(syn::Error::new(
                            v.ident.span(),
                            "an enum with `tag` writes its variants' fields beside the tag: a variant of fields by \
                             place has none to write there (make it a struct variant, or one of one value whose fields are written)",
                        ));
                    }
                }
            }
            // One set of the keys the tag, and the content, are read
            // by: a field read or written by one of them would be read
            // where that key is and written twice.
            let mut held: Vec<(&str, &str)> = Vec::new();
            if let Tagging::Internal(tag) | Tagging::Adjacent(tag, _) = c.tagging() {
                held.extend(std::iter::once(tag.as_str()).chain(c.tag_aliases().iter().map(String::as_str)).map(|k| (k, "tag")));
            }
            if let Tagging::Adjacent(_, content) = c.tagging() {
                held.extend(std::iter::once(content.as_str()).chain(c.content_aliases().iter().map(String::as_str)).map(|k| (k, "content")));
            }
            for v in vars {
                for f in v.shape.fields() {
                    for (k, what) in &held {
                        if f.read_names().any(|n| n == *k) || f.write_name.as_deref() == Some(*k) {
                            return Err(syn::Error::new(
                                f.span,
                                format!(
                                    "the {what} key `{k}` collides with a field of variant `{}`: the {what} would be read \
                                     where the field is and written twice; rename the field or the {what}",
                                    v.ident
                                ),
                            ));
                        }
                    }
                }
            }
            if c.tagging() == &Tagging::Untagged {
                for v in vars {
                    if v.other {
                        return Err(syn::Error::new(v.span, "an untagged enum has no names, so none is `other`"));
                    }
                }
                let mut seen: Vec<(String, &Ident)> = Vec::new();
                for v in vars {
                    let written = written_as(&v.shape);
                    if let Some((_, prev)) = seen.iter().find(|(w, _)| *w == written) {
                        return Err(syn::Error::new(
                            v.ident.span(),
                            format!(
                                "untagged variant `{}` is unreachable: it holds what `{prev}` holds, so what it writes \
                                 reads back as `{prev}` (make the two hold different types)",
                                v.ident
                            ),
                        ));
                    }
                    seen.push((written, &v.ident));
                }
            }
        }
    }
    // The untagged pairs, found last, so the refusals above are said
    // first.
    c.untagged = crate::untagged::pairs(c);
    Ok(())
}

/// What a variant of an untagged enum is written as, spelt: two alike
/// are written alike, and the later never reads back.
fn written_as(shape: &Shape) -> String {
    let fields = shape.fields().iter().filter(|f| !f.skip()).map(|f| {
        let (as_ty, ty) = (match &f.read { Via::As(a) => Some(quote! { #a }.to_string()), _ => None }, &f.ty);
        format!("{:?} {:?} {as_ty:?} {}", f.name, f.key, quote! { #ty })
    });
    let fields = fields.collect::<Vec<_>>().join(", ");
    match shape {
        Shape::Unit => "()".into(),
        Shape::Tuple(_) => format!("({fields})"),
        Shape::Named(_) => format!("{{{fields}}}"),
    }
}

/// Whether `ty`, its `Option`, `Box`, `Rc` and `Arc` peeled, is the type
/// `of` itself: a newtype of it reads itself before reading any byte.
fn holds_only(ty: &syn::Type, of: &Ident) -> bool {
    let syn::Type::Path(p) = ty else { return false };
    let Some(last) = p.path.segments.last().filter(|_| p.qself.is_none()) else { return false };
    match &last.arguments {
        _ if last.ident == "Self" || last.ident == *of => true,
        syn::PathArguments::AngleBracketed(a) if ["Option", "Box", "Rc", "Arc"].iter().any(|w| last.ident == w) => {
            matches!(&a.args.first(), Some(syn::GenericArgument::Type(t)) if a.args.len() == 1 && holds_only(t, of))
        }
        _ => false,
    }
}

/// Two fields of one name could not both be read; two written by one
/// name, or one key, would be one pair written twice. A field skipped
/// one way alone is checked only the other way.
fn distinct_fields(of: &Ident, fields: &[Field]) -> syn::Result<()> {
    let mut seen = std::collections::BTreeSet::new();
    let mut keys = std::collections::BTreeSet::new();
    for f in fields.iter().filter(|f| f.is_keyed() && !f.skip_read) {
        for n in f.read_names() {
            if !seen.insert(n) {
                return Err(syn::Error::new(f.span, format!("`{of}` has two fields named `{n}`")));
            }
        }
        if let Some(k) = f.key
            && !keys.insert(k)
        {
            return Err(syn::Error::new(f.span, format!("`{of}` has two fields of the key {k}")));
        }
    }
    let mut written = std::collections::BTreeMap::new();
    let mut wkeys = std::collections::BTreeSet::new();
    for f in fields.iter().filter(|f| f.is_keyed() && !f.skip_write) {
        let w = match f.key {
            Some(k) => {
                if !wkeys.insert(k) {
                    return Err(syn::Error::new(f.span, format!("`{of}` writes two fields of the key {k}")));
                }
                continue;
            }
            None => f.write_name.as_deref().unwrap_or(&f.name),
        };
        if let Some(first) = written.insert(w, &f.ident) {
            return Err(syn::Error::new(f.span, format!("`{of}` writes two fields as `{w}`: `{first}` and `{}`", f.ident)));
        }
    }
    Ok(())
}

// ---- what an impl is said with ---------------------------------------
//
// The input's lifetime is `'i`, and a type's own lifetimes are said
// against it one of two ways. A lifetime a field not skipped names —
// `'a` of `a: &'a str` — is the input's own: the field borrows from
// the input, and `&'a str` reads as `&'i str` does only where the two
// are one, so `'i: 'a` and `'a: 'i` are both said. A lifetime no field
// names is `PhantomData`'s and takes nothing of the input: it is bound
// by the input's alone, `'b: 'i`, so a `Marks<'static, 'static>` of
// such lifetimes reads from any input. A type of one lifetime alone
// has it stand in for `'i`, as before. A `&'static` reference a field
// holds is refused at parse ([`static_reference`]): it would outlive
// every input.

/// The lifetime a reading trait takes, the input's: the type's own
/// when it has exactly one, so its fields may borrow, and `'i`
/// otherwise.
pub fn trait_lifetime(generics: &syn::Generics) -> syn::Lifetime {
    match generics.lifetimes().collect::<Vec<_>>().as_slice() {
        [only] => only.lifetime.clone(),
        _ => syn::Lifetime::new("'i", Span::call_site()),
    }
}

/// The type's lifetimes a read takes from the input: each that a
/// field not skipped names, as [`crate::emit::where_clause`] bounds a
/// type parameter a field names.
pub fn named_lifetimes(c: &Container) -> Vec<syn::Lifetime> {
    c.input
        .generics
        .lifetimes()
        .filter(|l| {
            let id = &l.lifetime.ident;
            let named = |f: &&Field| {
                let ty = &f.ty;
                quote! { #ty }.into_iter().any(|tt| crate::emit::named_in(&tt, id))
            };
            c.every_field().iter().filter(|f| !f.skip()).any(named)
        })
        .map(|l| l.lifetime.clone())
        .collect()
}

/// The type's own parameters but the lifetime `life`, each as an
/// `impl` header declares it: a lifetime bound by the input's beside
/// its own bounds (`'a: 'b + 'i`), a type or a const as it says itself.
pub fn echoed_params(generics: &syn::Generics, life: &syn::Lifetime) -> Vec<TokenStream2> {
    generics
        .params
        .iter()
        .filter_map(|param| match param {
            syn::GenericParam::Lifetime(l) => (l.lifetime != *life).then(|| {
                let (id, bounds) = (&l.lifetime, &mut l.bounds.clone());
                bounds.push(life.clone());
                quote! { #id: #bounds }
            }),
            syn::GenericParam::Type(t) => {
                let (id, bounds) = (&t.ident, &t.bounds);
                Some(if bounds.is_empty() { quote! { #id } } else { quote! { #id: #bounds } })
            }
            syn::GenericParam::Const(c) => {
                let (id, ty) = (&c.ident, &c.ty);
                Some(quote! { const #id: #ty })
            }
        })
        .collect()
}

/// The `impl<…>` of a read's impls — `Read<'i, F>`, `Fields<'i, F>`,
/// `FromTextKey<'i>` and the untagged order's consts: the input's
/// lifetime, [`trait_lifetime`]'s, bound by each lifetime a field names
/// (`'i: 'a + 'b`), then the type's parameters as [`echoed_params`]
/// says them, each named lifetime bound by the input's in turn.
pub fn impl_header(c: &Container, life: &syn::Lifetime) -> TokenStream2 {
    let mut named = named_lifetimes(c);
    named.retain(|l| l != life);
    let mut bounds: Vec<TokenStream2> = named.iter().map(|l| quote! { #l }).collect();
    if let Some(existing) = c.input.generics.lifetimes().find(|l| l.lifetime == *life) {
        for b in &existing.bounds {
            bounds.push(quote! { #b });
        }
    }
    let head = match bounds.as_slice() {
        [] => quote! { #life },
        [only] => quote! { #life: #only },
        _ => quote! { #life: #(#bounds)+* },
    };
    let echoed = echoed_params(&c.input.generics, life);
    quote! { impl<#head #(, #echoed)*> }
}

/// Whether `ty` holds a `&'static` reference, at any depth of the
/// std spellings the derive reads through: a reference, a path's type
/// arguments (`Option<&'static str>`, `Vec<&'static [u8]>`), an
/// array's, a slice's, a tuple's item. A lifetime argument of a path
/// (`Cow<'static, str>`) is not looked at: whether such a type borrows
/// is its own `Read`'s to say.
fn static_reference(ty: &syn::Type) -> bool {
    match ty {
        syn::Type::Reference(r) => r.lifetime.as_ref().is_some_and(|l| l.ident == "static") || static_reference(&r.elem),
        syn::Type::Path(p) => {
            p.path.segments.iter().any(|s| match &s.arguments {
                syn::PathArguments::AngleBracketed(a) => a.args.iter().any(|arg| matches!(arg, syn::GenericArgument::Type(t) if static_reference(t))),
                _ => false,
            })
        }
        syn::Type::Array(a) => static_reference(&a.elem),
        syn::Type::Slice(s) => static_reference(&s.elem),
        syn::Type::Paren(p) => static_reference(&p.elem),
        syn::Type::Group(g) => static_reference(&g.elem),
        syn::Type::Tuple(t) => t.elems.iter().any(static_reference),
        _ => false,
    }
}

/// The eight formats' specs, as their crates own them: copies, held
/// by this crate's tests — the crates themselves are its dependents,
/// so their specs cannot be imported here. The refusal table runs
/// against these, the same texts their crates' suites hold theirs to.
#[cfg(test)]
pub(crate) mod fixtures {
    use super::{OwnKey, Place, Spec};

    /// `text_key`, as JSON's, TOML's and BSON's specs have it.
    const TEXT_KEY: OwnKey = OwnKey { key: "text_key", places: &[Place::Container], valued: false };

    pub(crate) const JSON: Spec = Spec {
        ns: "json",
        shown: "JSON",
        null: true,
        int_keys: false,
        int_tag: true,
        sorted_keys: false,
        keeps_rest: true,
        nests_on_thread: true,
        by_name: true,
        empty_enum: false,
        own_keys: &[TEXT_KEY],
        refuses: &[],
        passes: &[("ext", "MessagePack", "msgpack")],
    };

    pub(crate) const MSGPACK: Spec = Spec {
        ns: "msgpack",
        shown: "MessagePack",
        null: true,
        int_keys: true,
        int_tag: false,
        sorted_keys: false,
        keeps_rest: true,
        nests_on_thread: true,
        by_name: true,
        empty_enum: false,
        own_keys: &[],
        refuses: &[],
        passes: &[],
    };

    pub(crate) const CBOR: Spec = Spec {
        ns: "cbor",
        shown: "CBOR",
        null: true,
        int_keys: true,
        int_tag: false,
        sorted_keys: true,
        keeps_rest: true,
        nests_on_thread: true,
        by_name: true,
        empty_enum: false,
        own_keys: &[],
        refuses: &[],
        // as the real spec has it (M2b2's twin had drifted: `ext` said
        // in `#[parso(...)]` is MessagePack's alone, passed over here)
        passes: &[("ext", "MessagePack", "msgpack")],
    };

    pub(crate) const BSON: Spec = Spec {
        ns: "bson",
        shown: "BSON",
        null: true,
        int_keys: false,
        int_tag: false,
        sorted_keys: false,
        keeps_rest: true,
        nests_on_thread: false,
        by_name: true,
        empty_enum: false,
        own_keys: &[TEXT_KEY],
        refuses: &[(&[Place::Variant], &["index"], ": a variant is named by an integer in MessagePack and CBOR, and under a `tag` in JSON")],
        passes: &[("ext", "MessagePack", "msgpack")],
    };

    pub(crate) const TOML: Spec = Spec {
        ns: "toml",
        shown: "TOML",
        null: false,
        int_keys: false,
        int_tag: false,
        sorted_keys: false,
        keeps_rest: false,
        nests_on_thread: false,
        by_name: true,
        empty_enum: false,
        own_keys: &[TEXT_KEY],
        refuses: &[
            (&[Place::Variant], &["index"], ": a variant is named by an integer in MessagePack and CBOR, and under a `tag` in JSON"),
        ],
        passes: &[("ext", "MessagePack", "msgpack")],
    };

    pub(crate) const XML: Spec = Spec {
        ns: "xml",
        shown: "XML",
        null: false,
        int_keys: false,
        int_tag: false,
        sorted_keys: false,
        keeps_rest: false,
        nests_on_thread: false,
        by_name: false,
        empty_enum: false,
        own_keys: &[
            OwnKey { key: "attr", places: &[Place::Field], valued: false },
            OwnKey { key: "text", places: &[Place::Field], valued: false },
            OwnKey { key: "ns", places: &[Place::Container], valued: true },
        ],
        refuses: &[
            (&[Place::Container], &["rename_all_fields", "default", "transparent", "from", "try_from", "into", "bound", "read_bound", "write_bound", "alias_all", "tag", "content", "tag_alias", "content_alias", "untagged", "array", "repr", "expecting", "allow_undecided", "validate"], "; `deny_unknown`, `rename_all` and `ns` are"),
            (&[Place::Field], &["default", "from", "try_from", "into", "alias", "skip", "skip_read", "skip_write", "skip_if", "keep_none", "required", "as", "validate", "flatten", "prefix", "key", "rest"], ": a field is named, an attribute or the text"),
            (&[Place::Variant], &["rename_all", "alias_all", "alias", "skip", "default", "index", "other"], ": a field is named, an attribute or the text"),
        ],
        passes: &[("ext", "MessagePack", "msgpack")],
    };

    pub(crate) const DER: Spec = Spec {
        ns: "der",
        shown: "DER",
        null: false,
        int_keys: false,
        int_tag: false,
        sorted_keys: false,
        keeps_rest: false,
        nests_on_thread: false,
        by_name: false,
        empty_enum: false,
        own_keys: &[
            OwnKey { key: "explicit", places: &[Place::Field, Place::Variant], valued: true },
            OwnKey { key: "implicit", places: &[Place::Field, Place::Variant], valued: true },
            OwnKey { key: "oid", places: &[Place::Variant], valued: true },
        ],
        refuses: &[
            (&[Place::Container], &["rename_all", "rename_all_fields", "deny_unknown", "default", "transparent", "from", "try_from", "into", "bound", "read_bound", "write_bound", "alias_all", "tag", "content", "tag_alias", "content_alias", "untagged", "array", "repr", "expecting", "allow_undecided", "validate"], DER_READS_NOTHING),
            (&[Place::Field], &["from", "try_from", "into", "name", "alias", "skip", "skip_read", "skip_write", "skip_if", "keep_none", "required", "validate", "flatten", "prefix", "key", "rest"], DER_READS_NOTHING),
            (&[Place::Variant], &["rename_all", "alias_all", "name", "alias", "skip", "default", "index", "other"], DER_READS_NOTHING),
        ],
        passes: &[("ext", "MessagePack", "msgpack")],
    };

    /// Why a shared key DER does not read is refused: it reads
    /// `default` and `as` on a field (an `as` field's adapter not yet
    /// called by its derive).
    const DER_READS_NOTHING: &str = ": a field is under its own tag, `explicit = n` or `implicit = n`, and may have a `default`; a variant may be chosen by its `oid`";

    pub(crate) const PROTO: Spec = Spec {
        ns: "proto",
        shown: "protobuf",
        null: false,
        int_keys: true,
        int_tag: false,
        sorted_keys: false,
        keeps_rest: false,
        nests_on_thread: false,
        by_name: false,
        empty_enum: true,
        own_keys: &[
            OwnKey { key: "oneof", places: &[Place::Field], valued: false },
            OwnKey { key: "unpacked", places: &[Place::Field], valued: false },
            OwnKey { key: "key", places: &[Place::Variant], valued: true },
        ],
        refuses: &[
            (&[Place::Container], &["rename_all", "rename_all_fields", "deny_unknown", "default", "transparent", "from", "try_from", "into", "bound", "read_bound", "write_bound", "alias_all", "tag", "content", "tag_alias", "content_alias", "untagged", "array", "repr", "expecting", "allow_undecided", "validate"], PROTO_READS_A_KEY),
            (&[Place::Field], &["default", "from", "try_from", "into", "name", "alias", "skip", "skip_read", "skip_write", "skip_if", "keep_none", "required", "as", "validate", "flatten", "prefix", "rest"], PROTO_READS_A_KEY),
            (&[Place::Variant], &["rename_all", "alias_all", "name", "alias", "skip", "default", "index", "other"], PROTO_READS_A_KEY),
        ],
        passes: &[("ext", "MessagePack", "msgpack")],
    };

    /// Why a shared key protobuf does not read is refused: it reads
    /// one, `key` on a field.
    const PROTO_READS_A_KEY: &str = ": a field is numbered, `key = n`, a `oneof`, or `unpacked`";
}

#[cfg(test)]
mod tests {
    use super::fixtures::{BSON, CBOR, DER, JSON, MSGPACK, PROTO, TOML, XML};
    use super::*;

    fn refusal(src: &str, spec: &'static Spec) -> String {
        match parse(&syn::parse_str(src).unwrap(), spec, Direction::Read) {
            Ok(_) => panic!("accepted: {src}"),
            Err(e) => e.to_string(),
        }
    }

    fn parsed(src: &str, spec: &'static Spec) -> Container {
        parse(&syn::parse_str(src).unwrap(), spec, Direction::Read).unwrap_or_else(|e| panic!("{src}: {e}"))
    }

    #[test]
    fn the_format_s_own_namespace_wins() {
        let c = parsed("struct S { #[parso(name = \"a\")] #[json(name = \"b\")] #[cbor(key = 1)] x: u8 }", &JSON);
        assert_eq!(c.fields()[0].name, "b");
        assert_eq!(c.fields()[0].key, None);
        let c = parsed("struct S { #[parso(name = \"a\")] #[json(name = \"b\")] #[cbor(key = 1)] x: u8 }", &CBOR);
        assert_eq!((c.fields()[0].name.as_str(), c.fields()[0].key), ("a", Some(1)));
        // The shared integer key is its digits where keys are text.
        let c = parsed("struct S { #[parso(key = 7)] x: u8 }", &TOML);
        assert_eq!(c.fields()[0].name, "7");
    }

    /// A container is one direction's, made so at parse: a
    /// `rename_all(read = …, write = …)`'s write name is the name the
    /// write direction sees, its read name the read's.
    #[test]
    fn a_container_is_one_direction_s_from_parse() {
        let src = "#[parso(rename_all(write = \"camelCase\"))] struct S { a_b: u8 }";
        let c = parse(&syn::parse_str(src).unwrap(), &JSON, Direction::Write).unwrap();
        assert_eq!(c.fields()[0].name, "aB");
        let c = parse(&syn::parse_str(src).unwrap(), &JSON, Direction::Read).unwrap();
        assert_eq!(c.fields()[0].name, "a_b");
    }

    /// A field read by its place, skipped in the read direction alone,
    /// is `placed`: its value read and dropped, the places after it
    /// theirs. A plain `skip` beside a one-way key is a skip both ways,
    /// as the plain one says, and a field read by its name holds no
    /// place to consume.
    #[test]
    fn a_by_place_skip_one_way_alone_is_placed() {
        let field = |src: &str, dir: Direction| {
            let c = parse(&syn::parse_str(src).unwrap(), &JSON, dir).unwrap();
            let f = &c.fields()[0];
            (f.skip(), f.placed())
        };
        assert_eq!(field("struct S(#[parso(skip_read)] u8);", Direction::Read), (true, true), "read and drop");
        assert_eq!(field("struct S(#[parso(skip_read)] u8);", Direction::Write), (false, false), "written");
        assert_eq!(field("struct S(#[parso(skip_write)] u8);", Direction::Read), (false, false), "read");
        assert_eq!(field("struct S(#[parso(skip_write)] u8);", Direction::Write), (true, false), "unwritten, no value consumed");
        assert_eq!(field("struct S(#[parso(skip, skip_read)] u8);", Direction::Read), (true, false), "a plain `skip` beside a one-way key: both ways");
        assert_eq!(field("struct S { #[parso(skip_read)] a: u8 }", Direction::Read), (true, false), "by its name: its default");
    }

    /// A field of `PhantomData<…>`, nothing said of it, is a skip both
    /// ways, as `#[parso(skip)]` says: never read, never written, no
    /// place in a tuple, and a parameter only it names bound by
    /// nothing. What is said of it stands.
    #[test]
    fn a_phantom_data_field_is_skipped_by_its_spelling() {
        let field = |src: &str, dir: Direction| {
            let c = parse(&syn::parse_str(src).unwrap(), &JSON, dir).unwrap();
            let f = &c.fields()[0];
            (f.skip(), f.placed(), f.is_keyed())
        };
        for dir in [Direction::Read, Direction::Write] {
            assert_eq!(field("struct S { m: PhantomData<u8> }", dir), (true, false, false));
            assert_eq!(field("struct S { m: std::marker::PhantomData<u8> }", dir), (true, false, false));
            assert_eq!(field("struct S { m: ::core::marker::PhantomData<&'static str> }", dir), (true, false, false));
            assert_eq!(field("struct S(PhantomData<u8>, u8);", dir), (true, false, false), "no place held");
            // Said of it: a flatten is a flatten, and the spelling
            // alone is no wrapper — `Option<PhantomData<u8>>` is a field.
            assert_eq!(field("struct S { #[parso(flatten)] m: PhantomData<u8> }", dir), (false, false, false));
            assert_eq!(field("struct S { m: Option<PhantomData<u8>> }", dir), (false, false, true));
        }
        // A tuple of a value and a marker is the value's newtype; the
        // parameter only the marker names is bound by nothing.
        let c = parse(&syn::parse_str("struct S<T, U>(u8, PhantomData<(T, U)>);").unwrap(), &JSON, Direction::Read).unwrap();
        assert!(matches!(&c.body, Body::Struct { layout: Layout::Newtype(0), .. }), "the value's newtype");
        let c = parse(&syn::parse_str("struct S<T> { a: u8, m: PhantomData<T> }").unwrap(), &JSON, Direction::Read).unwrap();
        assert_eq!(crate::emit::where_clause(&c, |_| quote! { X }).to_string(), "");
    }

    #[test]
    fn defaults_are_expressions() {
        let c = parsed("struct S { #[parso(default)] a: u8, #[parso(default = 8080)] b: u16, #[parso(default = Self::port())] c: u16 }", &JSON);
        let shown: Vec<String> = c.fields().iter().map(|f| f.absent(false).unwrap().to_string()).collect();
        assert_eq!(shown, [":: core :: default :: Default :: default ()", "8080", "Self :: port ()"]);
    }

    #[test]
    fn what_is_wrong_is_said_in_plain_words() {
        for (src, want) in [
            ("struct S { #[parso(nmae = \"x\")] a: u8 }", "`nmae` is no attribute of a field here (did you mean `name`?)"),
            ("struct S { #[parso(flatten = 1)] a: u8 }", "`flatten` takes no value: write `flatten` alone"),
            ("struct S { #[parso(name)] a: u8 }", "`name` takes a string: `name = …`"),
            ("#[parso(other)] struct S { a: u8 }", "`other` goes on a variant, not on a struct or an enum"),
            ("struct S { #[parso(tag = \"t\")] a: u8 }", "`tag` goes on a struct or an enum, not on a field"),
            ("struct S { a: u8, #[parso(name = \"a\")] b: u8 }", "`S` has two fields named `a`"),
            ("struct S { a: u8, #[parso(alias = \"a\")] b: u8 }", "`S` has two fields named `a`"),
            ("enum E { A, #[parso(name = \"A\")] B }", "`E` has two variants named `A`: `A` and `B`"),
            ("#[parso(tag = \"t\", untagged)] enum E { A }", "an enum cannot be both `untagged` and `tag = \"…\"`"),
            ("#[parso(tag = \"\")] enum E { A }", "the tag key cannot be empty"),
            ("struct S { #[parso(alias = \"\")] a: u8 }", "a name cannot be empty"),
            ("enum E { #[parso(alias = \"\")] A }", "a name cannot be empty"),
            ("#[parso(tag = \"kind\")] enum E { V { kind: u8 } }", "the tag key `kind` collides"),
            ("#[parso(tag = \"t\")] enum E { V(u8, u8) }", "an enum with `tag`"),
            ("#[parso(tag = \"t\")] enum E { V(u8, u8) }", "an enum with `tag`"),
            ("#[parso(tag = \"t\")] enum E { V { #[parso(alias = \"t\")] kind: u8 } }", "the tag key `t` collides"),
            ("#[parso(tag)] enum E { A }", "`tag` takes a string"),
            ("struct S { #[parso(prefix = \"a_\")] a: u8 }", "`prefix` is said of a `flatten` field"),
            ("struct S { #[toml(keep_none)] a: Option<u8> }", "TOML has no null"),
            ("struct S { #[parso(keep_none)] a: u8 }", "`keep_none` is said of an `Option` field"),
            ("#[parso(transparent)] struct S { a: u8, b: u8 }", "`transparent` is said of a struct of one field"),
            ("struct S { #[parso(rest)] a: u8 }", "TOML keeps no fields as their bytes"),
            ("enum E { #[parso(other)] A(u8, u8) }", "`other` is said of a variant of no fields"),
            ("#[parso(array)] struct S { #[parso(flatten)] a: u8 }", "a struct written as an array"),
            ("enum E { V(Option<u8>) }", "TOML has no null to write this variant's `None` as"),
            ("struct S(Box<S>);", "this type holds only itself: reading it would never end"),
            ("#[parso(transparent)] struct S { a: Option<std::rc::Rc<Self>>, #[parso(skip)] b: u8 }", "this type holds only itself"),
            ("#[parso(untagged)] enum E { V(Option<u8>, #[parso(skip)] u8), W(String) }", "TOML has no null to write this variant's `None` as"),
            ("#[parso] struct S { a: u8 }", "write it as `#[parso(...)]`"),
            ("#[parso(crate = \"x\")] struct S { a: u8 }", "`crate` names one format's crate, so it goes in that format's own namespace, `#[toml(...)]`"),
            ("#[parso(rename_all = \"Title\")] struct S { a: u8 }", "unknown rename_all convention"),
            // Two fields written by one name: one key written twice.
            (
                "#[parso(rename_all(read = \"lowercase\", write = \"camelCase\"))] struct S { foo_bar: u8, fooBar: u8 }",
                "`S` writes two fields as `fooBar`: `foo_bar` and `fooBar`",
            ),
            (
                "#[parso(rename_all_fields(read = \"lowercase\", write = \"camelCase\"))] enum E { V { foo_bar: u8, fooBar: u8 } }",
                "`V` writes two fields as `fooBar`",
            ),
            // One set of the keys the tag, and the content, are read by.
            ("#[parso(tag = \"t\", content = \"c\")] enum E { V { c: u8 } }", "the content key `c` collides with a field of variant `V`"),
            (
                "#[parso(rename_all_fields(read = \"UPPERCASE\", write = \"camelCase\"), tag = \"kind\")] enum E { V { kind: u8 } }",
                "the tag key `kind` collides with a field of variant `V`",
            ),
            // `array` and `default` are a struct's, a container's.
            ("#[parso(array)] enum E { A }", "`array` writes a struct as an array of its fields in order"),
            ("#[parso(default)] enum E { A }", "`default` on a container is the `Default` a struct's absent fields take from"),
            // `transparent` stands alone: the struct is its one field.
            ("#[parso(transparent, array)] struct S { a: u8 }", "`array` is beside `transparent`"),
            ("#[parso(transparent, rename_all = \"camelCase\")] struct S { a: u8 }", "`rename_all` is beside `transparent`"),
            ("#[parso(transparent, deny_unknown)] struct S { a: u8 }", "`deny_unknown` is beside `transparent`"),
            ("#[parso(transparent, default)] struct S { a: u8 }", "`default` is beside `transparent`"),
            // A field read by its place is always there: the count is exact.
            ("struct S(#[parso(default)] u8);", "`default` is said of a field read by its name or key"),
            // A variant of fields by place has no fields to rename.
            ("enum E { #[parso(rename_all = \"camelCase\")] V(u8) }", "`rename_all` on a variant names its fields"),
            // `skip_if` leaves one pair out; a `flatten` or `rest` field
            // writes pairs of its own.
            ("struct S { #[parso(skip_if = f, flatten)] a: Flat }", "`skip_if` is not said of a `flatten` or `rest` field"),
            // TOML has no null to keep a `None` beside a `default` as.
            ("struct S { #[parso(default = 1)] a: Option<u8> }", "TOML has no null: `None` beside a `default` would read back as the default"),
            ("#[parso(default)] struct S { a: Option<u8> }", "TOML has no null: `None` beside a `default` would read back as the default"),
        ] {
            let got = refusal(src, &TOML);
            assert!(got.contains(want), "{src}: {got}");
        }
        // An `other` that holds the name, where a variant's `index` is
        // the tag: the model refuses it, the write derive's check as
        // the read's.
        for (src, fmt) in [
            ("#[parso(tag = \"t\")] enum E { #[parso(index = 1)] A, #[parso(other)] Other(String) }", &JSON),
            ("#[parso(tag = \"t\")] enum E { #[parso(index = 1)] A, #[parso(other)] Other(String) }", &MSGPACK),
        ] {
            let got = refusal(src, fmt);
            assert!(got.contains("an `other` that holds the name is read where the tag is text, not an `index`"), "{src}: {got}");
        }
        // A `rest` field is JSON's, MessagePack's, CBOR's and BSON's:
        // `skip_if` beside one is refused where one can stand.
        for (src, fmt, want) in [
            ("struct S { #[parso(skip_if = f, rest)] a: Rest }", &JSON, "`skip_if` is not said of a `flatten` or `rest` field"),
            ("struct S { #[parso(as = A, flatten)] a: Flat }", &JSON, "a field is read and written by its adapter, `as`, alone: not beside `from`, `into`, `validate`, `flatten` or `rest`"),
        ] {
            let got = refusal(src, fmt);
            assert!(got.contains(want), "{src}: {got}");
        }
    }

    /// A `&'static` reference a field holds — through `Option`, `Vec`,
    /// an array — is refused of a read, in plain words where the
    /// compiler said of `'i` and `'static` inside the expansion; written
    /// it is, as any reference is. A skipped `PhantomData` holding one,
    /// a lifetime argument of a path (`Cow<'static, str>`: its own
    /// `Read` says whether it borrows), and a field read through an
    /// adapter, which may make a `'static` of its own, are not refused.
    #[test]
    fn a_static_reference_is_refused_of_a_read_alone() {
        let said = |of: &str| {
            format!("`{of}` is a `&'static` reference, and a read borrows from its input, which lives `'i`: nothing outliving the input reads into it; a `String`, or a reference of the type's own lifetime (`&'a str`, `Cow<'a, str>`), reads")
        };
        for (src, of) in [
            ("struct S { s: &'static str }", "s"),
            ("struct S(Option<&'static [u8]>);", "0"),
            ("enum E { V { v: Vec<&'static str> } }", "v"),
            ("struct S { s: [&'static u8; 2] }", "s"),
        ] {
            let want = said(of);
            let got = refusal(src, &JSON);
            assert!(got.contains(&want), "{src}: {got}");
            for fmt in [&MSGPACK, &CBOR, &BSON, &TOML] {
                assert!(refusal(src, fmt).contains("`&'static` reference"), "{src}: {}", fmt.shown);
            }
        }
        for (src, dir) in [
            ("struct S { s: &'static str }", Direction::Write),
            ("struct S { #[parso(skip)] m: std::marker::PhantomData<&'static ()>, a: u8 }", Direction::Read),
            ("struct S { c: std::borrow::Cow<'static, str> }", Direction::Read),
            ("struct S { #[parso(as = A)] s: &'static str }", Direction::Read),
        ] {
            parse(&syn::parse_str(src).unwrap(), &JSON, dir).unwrap_or_else(|e| panic!("{src}: {e}"));
        }
    }

    /// The `impl<…>` of a read: the input's lifetime, bound by each
    /// lifetime a field names (`'i: 'a + 'b`), then each lifetime bound
    /// by the input's beside its own bounds, each type and const as the
    /// type says them; a type of one lifetime has it stand in for `'i`,
    /// and one no field names takes nothing of the input but `'b: 'i`.
    #[test]
    fn an_impl_header_says_each_lifetime_against_the_input() {
        let flat = |ts: TokenStream2| ts.to_string().split_whitespace().collect::<Vec<_>>().join(" ");
        let header = |src: &str| {
            let c = parsed(src, &JSON);
            flat(impl_header(&c, &trait_lifetime(&c.input.generics)))
        };
        assert_eq!(header("struct Two<'a, 'b> { a: &'a str, b: &'b str }"), "impl < 'i : 'a + 'b , 'a : 'i , 'b : 'i >");
        assert_eq!(header("enum E<'a, 'b> { A(&'a str), B { b: &'b str } }"), "impl < 'i : 'a + 'b , 'a : 'i , 'b : 'i >");
        assert_eq!(
            header("struct P<'a, 'b, T: Clone, const N: usize> where T: Copy { a: &'a str, #[parso(skip)] m: std::marker::PhantomData<&'b ()>, t: [T; N] }"),
            "impl < 'i : 'a , 'a : 'i , 'b : 'i , T : Clone , const N : usize >"
        );
        assert_eq!(header("struct M<'a, 'b> { n: u8, #[parso(skip)] m: std::marker::PhantomData<(&'a (), &'b ())> }"), "impl < 'i , 'a : 'i , 'b : 'i >");
        assert_eq!(header("struct S<'a: 'b, 'b> { a: &'a str }"), "impl < 'i : 'a , 'a : 'b + 'i , 'b : 'i >");
        assert_eq!(header("struct One<'a> { a: &'a str }"), "impl < 'a >");
        assert_eq!(header("struct Phantom<'a> { a: u8 }"), "impl < 'a >");
        assert_eq!(header("struct Plain { a: u8 }"), "impl < 'i >");
        // Each named, read through a path the derive sees into.
        assert_eq!(header("struct S<'a, 'b> { a: Option<Vec<&'a str>>, b: &'b str, #[parso(skip)] m: std::marker::PhantomData<&'b ()> }"), "impl < 'i : 'a + 'b , 'a : 'i , 'b : 'i >");
    }

    /// An `as` field's adapter is the field's alone, one `Option`
    /// stripped from both; what it may not be is refused in plain
    /// words. An adapter that is none for the field's type is the
    /// trait's to refuse, E0277 (the `AsWrong` row of the refusals):
    /// the model hands the pair to the emission.
    #[test]
    fn an_as_field_s_adapter_is_the_field_s_alone() {
        for (src, want) in [
            (
                "struct S { #[parso(as = A, validate = v)] a: u32 }",
                "a field is read and written by its adapter, `as`, alone: not beside `from`, `into`, `validate`, `flatten` or `rest`",
            ),
            (
                "struct S { #[parso(as = A, flatten)] a: Flat }",
                "a field is read and written by its adapter, `as`, alone: not beside `from`, `into`, `validate`, `flatten` or `rest`",
            ),
            (
                "struct S { #[parso(as = A, rest)] a: Rest }",
                "a field is read and written by its adapter, `as`, alone: not beside `from`, `into`, `validate`, `flatten` or `rest`",
            ),
            ("struct S { #[parso(as = A)] a: Option<u32> }", "an `Option` field's adapter is one of an `Option`: `as = Option<…>`"),
            ("struct S { #[parso(as = A)] a: Vec<u32> }", "a `Vec` field's adapter is one of a `Vec`: `as = Vec<…>`"),
            ("struct S { #[parso(as = Option<A>)] a: Option<Vec<u32>> }", "a `Vec` field's adapter is one of a `Vec`: `as = Vec<…>`"),
            ("struct S { #[parso(as)] a: u32 }", "`as` takes a type: `as = …`"),
        ] {
            let got = refusal(src, &JSON);
            assert!(got.contains(want), "{src}: {got}");
        }
        // The pair the emission reads through, one `Option` stripped
        // from both: `as = A` of a `T`, `as = Option<A>` of an
        // `Option<T>`. A wrong pair is not the model's to see.
        let c = parsed(
            "struct S { #[parso(as = Option<A>)] a: Option<u32>, #[parso(as = Vec<Text<ByFromStr>>)] b: u32 }",
            &JSON,
        );
        let (a, t) = c.fields()[0].adapted().expect("the pair");
        assert_eq!((quote! { #a }.to_string(), quote! { #t }.to_string()), ("A".to_string(), "u32".to_string()));
        let (a, _) = c.fields()[1].adapted().expect("the pair");
        assert_eq!(quote! { #a }.to_string(), "Vec < Text < ByFromStr > >");
    }

    /// One conversion a direction: a field is read by one of `as`,
    /// `from` and `try_from` and written by one of `as` and `into`, a
    /// type by one of `from` and `try_from` — another conversion's key
    /// beside it is refused where it stands, so each direction holds
    /// the one `Via` and a field read two ways is no state the model
    /// has. The key that says it again takes the later, as every
    /// key's does. The parent held the four as separate `Option`s and
    /// cross-checked them after the loop, `as` beside `from`/`into`
    /// said at the `as`.
    #[test]
    fn a_field_is_converted_once_a_direction() {
        let read = "a field is read by one conversion: `as`, `from` or `try_from`, not two of them";
        let written = "a field is written by one conversion: `as` or `into`, not both";
        for (src, want) in [
            ("struct S { #[parso(as = A, from = u8)] a: u32 }", read),
            ("struct S { #[parso(from = u8, as = A)] a: u32 }", read),
            ("struct S { #[parso(as = A, try_from = i64)] a: u32 }", read),
            ("struct S { #[parso(try_from = i64, as = A)] a: u32 }", read),
            ("struct S { #[parso(from = u8, try_from = i64)] a: u32 }", read),
            ("struct S { #[parso(as = A, into = u32)] a: u32 }", written),
            ("struct S { #[parso(into = u32, as = A)] a: u32 }", written),
            // The format's own namespace is read after the shared one.
            ("struct S { #[parso(from = u8)] #[json(as = A)] a: u32 }", read),
            ("struct S { #[parso(as = A)] #[json(into = u32)] a: u32 }", written),
        ] {
            let got = refusal(src, &JSON);
            assert!(got.contains(want), "{src}: {got}");
        }
        // The refusal is the key's alone, said at the second key: the
        // parse goes no further than it, a third conversion unmet.
        let e = parse(&syn::parse_str("struct S { #[parso(as = A, from = u8, into = u32)] a: u32 }").unwrap(), &JSON, Direction::Read)
            .err()
            .expect("refused");
        assert_eq!(e.to_string(), read);
        // One each way stands, and each direction's `Via` holds its own:
        // `as` both, a `From` with an `Into`, a `TryFrom` alone.
        let c = parsed("struct S { #[parso(as = A)] a: u32, #[parso(from = u8, into = u32)] b: u16, #[parso(try_from = i64)] c: i8 }", &JSON);
        let fields = c.fields();
        assert!(matches!((&fields[0].read, &fields[0].write), (Via::As(_), Via::As(_))), "`as` is both directions'");
        assert!(matches!((&fields[1].read, &fields[1].write), (Via::From(_), Via::Into(_))), "a `from` beside an `into`: one each way");
        assert!(matches!(&fields[2].read, Via::TryFrom(_)) && fields[2].write.is_own());
        // The same key again takes the later: the format's own over the
        // shared, and the shared's own last word.
        let spelled = |v: &Via| match v {
            Via::As(t) | Via::From(t) | Via::TryFrom(t) | Via::Into(t) => quote! { #t }.to_string(),
            Via::Own => "own".to_owned(),
        };
        let c = parsed("struct S { #[parso(from = u8)] #[json(from = u16)] a: u32, #[parso(as = A, as = B)] b: u32, #[parso(into = A, into = B)] c: u32 }", &JSON);
        let fields = c.fields();
        assert_eq!((spelled(&fields[0].read), spelled(&fields[0].write)), ("u16".into(), "own".into()));
        assert_eq!((spelled(&fields[1].read), spelled(&fields[1].write)), ("B".into(), "B".into()));
        assert_eq!((spelled(&fields[2].read), spelled(&fields[2].write)), ("own".into(), "B".into()));
        // A type's: one read, refused at the second key as a field's,
        // the same key again the later's.
        assert_eq!(
            refusal("#[parso(from = i64, try_from = u64)] struct S(i64);", &JSON),
            "a type is read `from` one type or `try_from` one, not both"
        );
        let c = parsed("#[parso(from = i64, from = u64, into = Wide)] struct S(i64);", &JSON);
        assert!(matches!((&c.read, &c.write), (Via::From(t), Via::Into(_)) if quote! { #t }.to_string() == "u64"));
    }

    /// A variant whose one value is an `Option` is written as null where
    /// it is `None`: refused where the format has none, but under a `tag`,
    /// where the value's fields stand beside the tag.
    #[test]
    fn a_variant_of_an_option_is_written_where_there_is_null() {
        parsed("enum E { V(Option<u8>) }", &MSGPACK);
        parsed("#[parso(tag = \"t\")] enum E { V(Option<I>) }", &TOML);
    }

    /// A type that holds itself beside another field ends where that
    /// field's value is read; a newtype of itself never would.
    #[test]
    fn a_type_holds_itself_beside_another_field() {
        parsed("struct N { next: Option<Box<N>>, v: u8 }", &TOML);
        parsed("struct S(Vec<S>);", &TOML);
    }

    /// `ext` is MessagePack's: passed over in `#[parso(...)]` by every
    /// other format, refused in another format's own namespace.
    #[test]
    fn a_key_of_one_format_is_passed_over_by_the_others() {
        for spec in [&JSON, &TOML, &CBOR, &BSON, &XML, &DER, &PROTO] {
            parsed("#[parso(ext = 7)] struct S(Vec<u8>);", spec);
        }
        assert_eq!(
            refusal("#[json(ext = 7)] struct S(Vec<u8>);", &JSON),
            "`ext` is MessagePack's alone; `#[json(...)]` has no such key: say it in `#[msgpack(...)]`, or in `#[parso(...)]`, which the other formats' derives pass over"
        );
        assert!(refusal("struct S { #[parso(ext = 7)] a: u8 }", &JSON).starts_with("`ext` goes on a struct or an enum"));
    }

    /// XML, DER and protobuf read few of the shared keys, and refuse
    /// the others where they stand, on a type as on a field.
    #[test]
    fn a_shared_key_a_format_does_not_read_is_refused() {
        let refused = |src: &str, fmt| match parse(&syn::parse_str(src).unwrap(), fmt, Direction::Read) {
            Ok(_) => panic!("accepted: {src}"),
            Err(e) => e.to_string(),
        };
        for (src, fmt, want) in [
            ("#[parso(transparent)] struct S(u64);", &DER, "`transparent` is not read from DER: a field is under its own tag"),
            ("#[parso(rename_all = \"camelCase\")] struct S { a_b: u8 }", &PROTO, "`rename_all` is not read from protobuf"),
            ("#[parso(deny_unknown)] struct S { a: u8 }", &DER, "`deny_unknown` is not read from DER"),
            ("#[parso(tag = \"t\")] enum E { A }", &XML, "`tag` is not read from XML; `deny_unknown`, `rename_all` and `ns` are"),
            ("struct S { #[parso(alias = \"b\")] a: u8 }", &XML, "`alias` is not read from XML: a field is named"),
            ("struct S { #[parso(name = \"b\")] a: u8 }", &DER, "`name` is not read from DER"),
            ("enum E { #[parso(index = 1)] A }", &JSON, "in JSON a variant's `index` is the value of its `tag`"),
            ("enum E { #[bson(index = 1)] A }", &BSON, "`index` is not read from BSON: a variant is named by an integer"),
            ("struct S { #[parso(bytes)] a: Vec<u8> }", &JSON, "`bytes` is no attribute of a field here; it may be one of"),
            ("struct S { #[toml(bytes)] a: Vec<u8> }", &TOML, "`bytes` is no attribute of a field here; it may be one of"),
            ("#[parso(untagged)] enum E { A(u8), B(String), C(u8) }", &MSGPACK, "untagged variant `C` is unreachable: it holds what `A` holds"),
            ("#[parso(untagged)] enum E { A { x: u8, #[parso(skip)] y: u8 }, B { x: u8 } }", &BSON, "untagged variant `B` is unreachable"),
            ("#[parso(untagged)] enum E { A, B }", &TOML, "untagged variant `B` is unreachable"),
        ] {
            let got = refused(src, fmt);
            assert!(got.starts_with(want), "{src}: {got}");
        }
        let c = parsed("#[parso(rename_all = \"kebab-case\", deny_unknown)] struct S { a_b: u8 }", &XML);
        assert_eq!(c.fields()[0].name, "a-b");
    }

    /// The pairs of an untagged enum the structure does not already
    /// tell apart, and where their payloads meet: the keys the later
    /// variant writes — under its `write_name`, and not a field it does
    /// write not — against the names the earlier one reads by. A pair
    /// the structure tells apart (an earlier variant's required key the
    /// later does not write) is left out.
    #[test]
    fn the_untagged_pairs_and_where_the_payloads_meet() {
        // Two struct variants that share no key both always have: their
        // objects may be empty, one leaf of two maps.
        let c = parsed("#[parso(untagged)] enum E { A { a: Option<u8> }, B { b: u8 } }", &MSGPACK);
        assert_eq!(c.untagged.len(), 1);
        let p = &c.untagged[0];
        assert!(p.earlier == "A" && p.later == "B", "the pair's variants, in order");
        assert!(
            matches!(&p.leaves[..], [(crate::untagged::Leaf::Map, crate::untagged::Leaf::Map, key)] if key.is_empty()),
            "the empty object: {:?}",
            p.leaves.len()
        );
        // A key both have, as what each holds there.
        let c = parsed("#[parso(untagged)] enum E { A { a: Option<u8> }, B { a: u8 } }", &MSGPACK);
        let leaves = &c.untagged[0].leaves;
        assert!(matches!(&leaves[..], [(crate::untagged::Leaf::Ty(_), crate::untagged::Leaf::Ty(_), key)] if key == "a"));
        // A field the later variant does not write is not one of its
        // written keys; the earlier one's required key told apart by the
        // later's writes leaves no pair at all.
        let c = parsed(
            "#[parso(untagged, deny_unknown)] enum E { A { a: u8 }, B { a: u8, #[parso(skip_write)] b: u8 } }",
            &MSGPACK,
        );
        assert!(!c.untagged.iter().any(|p| p.leaves.is_empty()), "B writes only `a`, which A reads");
        let c = parsed("#[parso(untagged)] enum E { A { x: u8 }, B { y: u8 } }", &MSGPACK);
        assert!(c.untagged.is_empty(), "A requires `x`, which B does not write");
        // The write name, not the read one.
        let c = parsed(
            "#[parso(untagged, rename_all_fields(read = \"lowercase\", write = \"UPPERCASE\"))] enum E { A { x: u8 }, B { x: u8, y: u8 } }",
            &MSGPACK,
        );
        assert!(c.untagged.is_empty(), "B writes `X` and `Y`, and A reads `x`");
        // Values meet as one leaf, or place by place; a `flatten` field
        // leaves the pair undecided; a `skip`ped variant is no pair's.
        let c = parsed("#[parso(untagged)] enum E { U(u64), F(f64) }", &MSGPACK);
        assert!(matches!(&c.untagged[0].leaves[..], [(crate::untagged::Leaf::Ty(_), crate::untagged::Leaf::Ty(_), key)] if key.is_empty()));
        // A `Vec<u8>` field meets as one leaf, its kinds the format's
        // by its type — the bytes kind, an `Option` of one a null too.
        let c = parsed("#[parso(untagged)] enum E { A(u8), B(Vec<u8>) }", &MSGPACK);
        assert!(
            matches!(&c.untagged[0].leaves[..], [(crate::untagged::Leaf::Ty(_), crate::untagged::Leaf::Ty(_), key)] if key.is_empty()),
            "a byte string is one value: {:?}",
            c.untagged[0].leaves.len()
        );
        let c = parsed("#[parso(untagged)] enum E { A(u8), B(Option<Vec<u8>>) }", &MSGPACK);
        assert!(matches!(&c.untagged[0].leaves[..], [(crate::untagged::Leaf::Ty(_), _, _)]));
        let c = parsed("#[parso(untagged)] enum E { P(u8, bool), Q(u8, i64) }", &MSGPACK);
        assert_eq!(c.untagged[0].leaves.len(), 2, "place by place");
        let c = parsed("#[parso(untagged)] enum E { P(u8, u8), Q(u8) }", &MSGPACK);
        assert!(
            matches!(&c.untagged[0].leaves[..], [(crate::untagged::Leaf::Ty(_), crate::untagged::Leaf::Array, key)] if key.is_empty()),
            "a value against an array of two: {:?}",
            c.untagged[0].leaves.len()
        );
        let c = parsed("#[parso(untagged)] enum E { P(u8, u8, u8), Q(u8, i64) }", &MSGPACK);
        assert!(c.untagged.is_empty(), "an array of three is never one of two");
        let c = parsed("#[parso(untagged)] enum E { A { #[parso(flatten)] a: Flat }, B(u8) }", &MSGPACK);
        assert!(c.untagged.len() == 1 && c.untagged[0].leaves.is_empty(), "a flatten field is undecided");
        let c = parsed("#[parso(untagged)] enum E { A(u8), #[parso(skip)] B(i64), C(String) }", &MSGPACK);
        assert_eq!(c.untagged.len(), 1, "the skipped variant is no pair's");
    }

    /// An enum's `rename_all` names its variants and not their fields, as
    /// serde's: the fields are named by `rename_all_fields`, or the
    /// variant's own `rename_all` over it.
    #[test]
    fn an_enum_s_rename_all_names_its_variants_alone() {
        let names = |src: &str| {
            let Body::Enum { vars, .. } = parsed(src, &JSON).body else { unreachable!() };
            vars.iter().map(|v| (v.name.clone(), v.shape.fields().iter().map(|f| f.name.clone()).collect())).collect::<Vec<(String, Vec<String>)>>()
        };
        let pair = |v: &str, f: &str| (v.to_string(), vec![f.to_string()]);
        assert_eq!(
            names("#[parso(rename_all = \"camelCase\")] enum E { ButtonPress { button_id: u8 } }"),
            [pair("buttonPress", "button_id")]
        );
        assert_eq!(
            names("#[parso(rename_all_fields = \"kebab-case\")] enum E { ButtonPress { button_id: u8 }, #[parso(rename_all = \"UPPERCASE\")] Key { key_code: u8 } }"),
            [pair("ButtonPress", "button-id"), pair("Key", "KEY_CODE")]
        );
        assert!(refusal("#[parso(rename_all_fields = \"camelCase\")] struct S { a_b: u8 }", &JSON)
            .starts_with("`tag`, `untagged` and `rename_all_fields` are said of an enum"));
    }

    #[test]
    fn another_format_s_namespace_is_not_read() {
        let c = parsed("struct S { #[xml(nonsense)] #[cbor(key = 1)] a: u8 }", &JSON);
        assert_eq!(c.fields()[0].name, "a");
    }

    /// The model names no format: every source of the crate, before its
    /// `#[cfg(test)]` modules, holds no `Fmt::` — a format's derive
    /// says what its format is in the `Spec` it owns, and the model
    /// reads only that.
    #[test]
    fn the_model_names_no_format() {
        let src = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut files: Vec<std::path::PathBuf> = std::fs::read_dir(&src)
            .expect("the crate's src")
            .filter_map(|e| e.ok())
            .map(|e| e.path())
            .filter(|p| p.extension().is_some_and(|e| e == "rs"))
            .collect();
        files.sort();
        for path in files {
            let text = std::fs::read_to_string(&path).unwrap();
            // What stands before the first `#[cfg(test)]` is the
            // crate's own, not its tests'.
            let before = text.split("#[cfg(test)]").next().unwrap();
            let said = path.file_name().unwrap().to_string_lossy();
            assert_eq!(
                before.matches("Fmt::").count(),
                0,
                "{said} names a format the model does not read a `Spec` for",
            );
        }
    }

    /// A format no crate here is, said as a `Spec` alone: the model
    /// reads the spec's fields and nothing else, so a ninth format —
    /// no null, its fields by place, no rest — parses and refuses as
    /// its fields say, with no edit to the model.
    #[test]
    fn a_ninth_format_is_its_spec_alone() {
        const NINTH: Spec = Spec {
            ns: "yaml",
            shown: "YAML",
            null: false,
            int_keys: false,
            int_tag: false,
            sorted_keys: false,
            keeps_rest: false,
            nests_on_thread: false,
            by_name: false,
            empty_enum: false,
            own_keys: &[OwnKey { key: "anchor", places: &[Place::Field], valued: false }],
            refuses: &[(&[Place::Container], &["tag"], ": YAML's variants are told apart by what they hold")],
            passes: &[("ext", "MessagePack", "msgpack")],
        };
        let ninth = |src: &str| parse(&syn::parse_str(src).unwrap(), &NINTH, Direction::Read);
        // A field by place takes a `default`; a field of the format's
        // own namespace is said and read; two of one name are the
        // derive's to tell apart, not the model's, its fields by place.
        let c = ninth("struct S(#[yaml(anchor)] u8, #[parso(default)] u8);").unwrap();
        assert_eq!((c.fields()[0].name.as_str(), c.fields()[0].said.has("anchor"), c.fields()[1].default.is_some()), ("0", true, true));
        ninth("struct S { #[parso(name = \"a\")] x: u8, #[parso(name = \"a\")] y: u8 }").unwrap();
        // What the spec says the model refuses, in the spec's words.
        for (src, want) in [
            ("struct S { #[parso(keep_none)] a: Option<u8> }", "YAML has no null to write a `None` as"),
            ("struct S { #[parso(rest)] a: Rest }", "YAML keeps no fields as their bytes: `rest` is for JSON, MessagePack, CBOR and BSON"),
            ("#[parso(tag = \"t\")] enum E { A }", "`tag` is not read from YAML: YAML's variants are told apart by what they hold"),
            ("enum E {}", "an enum of no variants has no value to read or write"),
            ("#[parso(rename_all(read = \"camelCase\"))] struct S { a_b: u8 }", "YAML reads and writes one name"),
        ] {
            let got = match ninth(src) {
                Ok(_) => panic!("accepted: {src}"),
                Err(e) => e.to_string(),
            };
            assert!(got.contains(want), "{src}: {got}");
        }
        // What another format alone owns: passed over where shared,
        // refused where this format's own.
        ninth("#[parso(ext = 7)] struct S(Vec<u8>);").unwrap();
        let got = match ninth("#[yaml(ext = 7)] struct S(Vec<u8>);") {
            Ok(_) => panic!("accepted"),
            Err(e) => e.to_string(),
        };
        assert_eq!(
            got,
            "`ext` is MessagePack's alone; `#[yaml(...)]` has no such key: say it in `#[msgpack(...)]`, or in `#[parso(...)]`, which the other formats' derives pass over"
        );
    }

}

/// Which names a [`crate::emit::keys`] call is of: the names a struct's fields are
/// read by, with their aliases — a read offers each — or the one name
/// each is written by, no alias among them, so what is written reads
/// back. The tag is read by its aliases and written by itself alone.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Names {
    Read,
    Write,
}

/// The checks of an enum's struct variants that have a `flatten` field,
/// each variant's alone: only one variant is ever read or written, so
/// the keys' checks are each variant's, and not the union of them all
/// (two variants may take one key, and `tag = "…"`'s `Fields` holds
/// that union only to offer it). And under a `tag`, that the tag is
/// none of a variant's flattened field's unprefixed keys — a variant
/// of one value under a `tag` is its one value's fields beside the tag,
/// so a key of theirs that is the tag's would be read where the tag is
/// and written twice. `tag` is the enum's under internal tagging, else
/// `None`; the rest of the arguments are [`crate::emit::keys`]'.
///
/// A variant is no type, so no impl holds its keys: they are said
/// where they are checked, the checks of an enum with no parameters at
/// all constants beside the impl and those of one with parameters a
/// statement for its `read` or `write`. Returned are the two.
#[allow(clippy::too_many_arguments)]
pub fn variant_keys(
    c: &Container,
    vars: &[Var],
    private: &TokenStream2,
    life: &TokenStream2,
    of: impl Fn(&syn::Type, &TokenStream2) -> TokenStream2,
    ints: bool,
    tag: Option<&str>,
    names: Names,
) -> (TokenStream2, TokenStream2) {
    // A variant is no type, so no impl holds its keys: an enum with no
    // parameters at all has them said with `'static` — nameable beside
    // the impl, where its checks are constants — and one with
    // parameters a statement for its `read` or `write`, where they and
    // the impl's lifetime are in scope.
    let concrete = c.input.generics.params.is_empty();
    let at = match concrete {
        true => quote! { 'static },
        false => life.clone(),
    };
    // A variant's own keyed names, and its flattened fields with their
    // prefixes and the paths of their `KEYS`s, named with `at`.
    #[allow(clippy::type_complexity)]
    let mut variants: Vec<(Ident, Vec<String>, Vec<(&Field, &str, TokenStream2)>)> = Vec::new();
    for v in vars.iter().filter(|v| v.shape.fields().iter().any(|f| f.flatten().is_some())) {
        let mut own = Vec::new();
        let mut flat = Vec::new();
        for f in v.shape.fields() {
            if f.is_keyed() {
                own.push(match (ints, f.key) {
                    (true, Some(n)) => format!("\0{n}"),
                    _ => f.name.clone(),
                });
                if names == Names::Read {
                    for alias in &f.aliases {
                        own.push(alias.clone());
                    }
                }
            }
            if let Some(prefix) = f.flatten() {
                let of = of(&f.ty, &at);
                flat.push((f, prefix, of));
            }
        }
        variants.push((v.ident.clone(), own, flat));
    }
    if variants.is_empty() {
        return (quote! {}, quote! {});
    }
    let written = names == Names::Write;
    // The variant's keys as a value, what `Keys::refused` is asked of,
    // spelled where it is checked.
    let mut checks: Vec<TokenStream2> = Vec::new();
    for (_v, own, flat) in &variants {
        let pairs = flat.iter().map(|(f, prefix, of)| {
            quote::quote_spanned! { f.member.span()=> (#prefix, &#of::KEYS) }
        });
        let keys = quote! { #private::Keys { own: &[#(#own,)*], flat: &[#(#pairs,)*], rest: false, all: false } };
        for (i, (f, _, _)) in flat.iter().enumerate() {
            checks.push(quote::quote_spanned! { f.member.span()=>
                if let ::core::option::Option::Some(__m) = #private::Keys::refused(&#keys, #i, #written) {
                    ::core::panic!("{}", __m.as_str())
                }
            });
        }
    }
    // The tag is none of a flattened field's unprefixed keys: a variant
    // of one value under a `tag` is its one value's fields beside the
    // tag, flattened with no prefix, so a key of theirs that is the
    // tag's would be read where the tag is and written twice.
    if let Some(tag) = tag {
        let (what, held) = match written {
            false => ("read", "the tag would be read where the field is and written twice"),
            true => ("written", "the tag would be written twice"),
        };
        for (v, _, flat) in &variants {
            for (_f, _prefix, of) in flat.iter().filter(|(_, prefix, _)| prefix.is_empty()) {
                let check_tag = |t: &str| {
                    let msg = format!(
                        "the tag key `{t}` is {what} by a flattened field of variant `{v}` too: {held}; \
                         rename the field or the tag"
                    );
                    quote::quote_spanned! { v.span()=>
                        ::core::assert!(!#private::Keys::has_text(&#of::KEYS, #t), #msg)
                    }
                };
                checks.push(check_tag(tag));
                if names == Names::Read {
                    for alias in c.tag_aliases() {
                        checks.push(check_tag(alias));
                    }
                }
            }
        }
    }
    // Said beside the impl they are constants of their own; said in
    // the fn they are the statements of one `const` block, which the
    // fn's parameters are in scope of and a constant item — a separate
    // item — would not be.
    match concrete {
        true => {
            let items = checks.into_iter().map(|c| quote::quote_spanned! { c.span()=> const _: () = #c; });
            (quote! { #(#items)* }, quote! {})
        }
        false => (quote! {}, quote! { const { #(#checks)* }; }),
    }
}
