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

/// The formats a derive here is for, by the namespace of their
/// attributes, and what each can say.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Fmt {
    Json,
    Toml,
    Msgpack,
    Cbor,
    Bson,
    Xml,
    Der,
    Proto,
}

impl Fmt {
    /// The namespace of the format's own attributes.
    pub fn ns(self) -> &'static str {
        match self {
            Fmt::Json => "json",
            Fmt::Toml => "toml",
            Fmt::Msgpack => "msgpack",
            Fmt::Cbor => "cbor",
            Fmt::Bson => "bson",
            Fmt::Xml => "xml",
            Fmt::Der => "der",
            Fmt::Proto => "proto",
        }
    }

    /// The format's name as a message says it.
    pub fn shown(self) -> &'static str {
        match self {
            Fmt::Json => "JSON",
            Fmt::Toml => "TOML",
            Fmt::Msgpack => "MessagePack",
            Fmt::Cbor => "CBOR",
            Fmt::Bson => "BSON",
            Fmt::Xml => "XML",
            Fmt::Der => "DER",
            Fmt::Proto => "protobuf",
        }
    }

    /// Whether the format has a null to write a `None` as.
    pub fn has_null(self) -> bool {
        matches!(self, Fmt::Json | Fmt::Msgpack | Fmt::Cbor | Fmt::Bson)
    }

    /// Whether a map's key may be an integer.
    pub fn int_keys(self) -> bool {
        matches!(self, Fmt::Msgpack | Fmt::Cbor | Fmt::Proto)
    }

    /// Whether a struct's keys are written in the order of their
    /// encodings' bytes, fixed at expansion: CBOR's deterministic order
    /// (RFC 8949 §4.2.1), what a map whose fields are known costs nothing
    /// to be in.
    pub fn sorts_keys(self) -> bool {
        matches!(self, Fmt::Cbor)
    }

    /// Whether a derived write counts its nesting on the thread
    /// (`parso_format::nest`): a format whose writer is a bare
    /// buffer. The others' writers count what they have open, and
    /// protobuf's write cannot fail.
    pub fn nests_on_thread(self) -> bool {
        matches!(self, Fmt::Json | Fmt::Msgpack | Fmt::Cbor)
    }

    /// Whether a type spelt as bytes, `Vec<u8>` and the like, is written
    /// as the format's byte string.
    pub fn has_bytes(self) -> bool {
        matches!(self, Fmt::Msgpack | Fmt::Cbor | Fmt::Bson)
    }

    /// Whether unknown fields can be kept as their bytes and written back.
    pub fn keeps_rest(self) -> bool {
        matches!(self, Fmt::Json | Fmt::Msgpack | Fmt::Cbor | Fmt::Bson)
    }

    /// Whether a struct is a record of its fields by name or key, and an
    /// enum's variants are told apart by their names, as the model has
    /// them: not XML's elements and attributes, DER's sequences and
    /// choices, or protobuf's numbered fields, whose derives say their own.
    fn by_name(self) -> bool {
        !matches!(self, Fmt::Xml | Fmt::Der | Fmt::Proto)
    }

    /// Whether the format's derive reads a shared key where it stands;
    /// one it does not is refused, said with what the format reads.
    /// `crate` is excepted: every format's own key, refused only in the
    /// shared namespace (see `one`), never its own.
    fn reads(self, key: &str, place: Place) -> Result<(), &'static str> {
        if key == "crate" {
            return Ok(());
        }
        let (read, instead) = match self {
            Fmt::Xml if place == Place::Container => {
                (matches!(key, "deny_unknown" | "rename_all"), "; `deny_unknown`, `rename_all` and `ns` are")
            }
            Fmt::Xml => (key == "name", ": a field is named, an attribute or the text"),
            Fmt::Der => (
                place == Place::Field && key == "default",
                ": a field is under its own tag, `explicit = n` or `implicit = n`, and may have a `default`; a variant may be chosen by its `oid`",
            ),
            Fmt::Proto => (place == Place::Field && key == "key", ": a field is numbered, `key = n`, a `oneof`, or `unpacked`"),
            _ => match key {
                "index" => (
                    self.int_keys() || self == Fmt::Json,
                    ": a variant is named by an integer in MessagePack and CBOR, and under a `tag` in JSON",
                ),
                "bytes" => (self.has_bytes(), ", which has no byte string: `bytes` is for MessagePack, CBOR and BSON"),
                _ => (true, ""),
            },
        };
        if read { Ok(()) } else { Err(instead) }
    }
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
    /// [`Container::directed`] makes it the name.
    pub write_name: Option<String>,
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
    /// [`Container::directed`] makes a `skip` of.
    pub skip_read: bool,
    pub skip_write: bool,
    /// Read by `module::read` and written by `module::write`.
    pub with: Option<syn::Path>,
    /// Read as another type and made this one, `From` or `TryFrom`, the
    /// second `true` for `try_from`.
    pub from: Option<(syn::Type, bool)>,
    /// Written as another type, `Into` of a clone.
    pub into: Option<syn::Type>,
    /// Checked once read, `path(&value)`, an `Err` refusing it at its span.
    pub validate: Option<syn::Path>,
    /// A byte string, where the format has them.
    pub bytes: bool,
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
    /// Neither read nor written: it is its default.
    Skip,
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
        self.role == Role::Skip
    }

    pub fn rest(&self) -> bool {
        self.role == Role::Rest
    }

    /// Whether a read keeps a slot for it: read by its key, or flattened.
    pub fn slotted(&self) -> bool {
        !matches!(self.role, Role::Skip | Role::Rest)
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
    pub write_name: Option<String>,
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

#[derive(Clone)]
pub enum Body {
    Struct(Shape),
    Enum(Vec<Var>),
}

/// The type a derive is for, as the attributes describe it.
#[derive(Clone)]
pub struct Container {
    pub input: DeriveInput,
    pub fmt: Fmt,
    pub ident: Ident,
    pub rename_all: Option<Case>,
    pub deny_unknown: bool,
    /// `default` on the container: the value an absent field takes its
    /// default from, the type's `Default`.
    pub default: Option<syn::Expr>,
    /// Where `transparent` was said.
    pub transparent: Option<Span>,
    pub from: Option<syn::Type>,
    pub try_from: Option<syn::Type>,
    pub into: Option<syn::Type>,
    /// Checked once read, `path(&value)`, an `Err` refusing it at its span.
    pub validate: Option<syn::Path>,
    /// `bound = "…"`: the bounds the impl has, in place of the derive's.
    pub bound: Option<Vec<syn::WherePredicate>>,
    /// `read_bound`, `write_bound`: `bound` of one direction, which
    /// [`Container::directed`] makes it.
    pub read_bound: Option<Vec<syn::WherePredicate>>,
    pub write_bound: Option<Vec<syn::WherePredicate>>,
    /// `crate = path`: the format's crate as the emitted code names it.
    pub krate: Option<syn::Path>,
    pub tagging: Tagging,
    /// Other keys the tag, and the content, are read by: `tag_alias`,
    /// `content_alias`.
    pub tag_aliases: Vec<String>,
    pub content_aliases: Vec<String>,
    /// Where `array` was said.
    pub array: Option<Span>,
    /// Where `repr` was said: an enum of unit variants read and written
    /// as their discriminants, `E::A as i64`.
    pub repr: Option<Span>,
    /// `expecting = "…"`: what an error says was expected where the value
    /// is of a kind the type does not read.
    pub expecting: Option<String>,
    pub allow_undecided: bool,
    pub said: Keys,
    pub body: Body,
    /// The pairs of variants of an untagged enum the structure does not
    /// already tell apart, and where their payloads meet:
    /// [`crate::untagged`]'s, found by [`check`].
    pub untagged: Vec<crate::untagged::Pair>,
    /// The variants `skip`ped, taken out of `body` by [`Container::directed`].
    pub skipped: Vec<Ident>,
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

    /// The container as a read (`read`) or a write sees it: a field
    /// `skip_read` or `skip_write` in that direction is a `skip`.
    pub fn directed(mut self, read: bool) -> Container {
        // A skipped variant is none of the enum's here; a write of one is
        // refused by [`Container::skipped_arms`].
        if let Body::Enum(vars) = &mut self.body {
            self.skipped = vars.iter().filter(|v| v.skip).map(|v| v.ident.clone()).collect();
            vars.retain(|v| !v.skip);
        }
        let shapes: Vec<&mut Shape> = match &mut self.body {
            Body::Struct(s) => vec![s],
            Body::Enum(vars) => vars.iter_mut().map(|v| &mut v.shape).collect(),
        };
        for f in shapes.into_iter().flat_map(Shape::fields_mut) {
            if (read && f.skip_read) || (!read && f.skip_write) {
                f.role = Role::Skip;
            }
            if let Some(w) = f.write_name.take().filter(|_| !read) {
                f.name = w;
            }
        }
        if let (Body::Enum(vars), false) = (&mut self.body, read) {
            for v in vars {
                if let Some(w) = v.write_name.take() {
                    v.name = w;
                }
            }
        }
        if let Some(b) = if read { self.read_bound.take() } else { self.write_bound.take() } {
            self.bound = Some(b);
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
        let arms = self.skipped.iter().map(|v| {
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
        let Body::Enum(vars) = &self.body else { return quote! {} };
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
    fn every_field(&self) -> Vec<&Field> {
        match &self.body {
            Body::Struct(s) => s.fields().iter().collect(),
            Body::Enum(vars) => vars.iter().flat_map(|v| v.shape.fields()).collect(),
        }
    }

    pub fn fields(&self) -> &[Field] {
        match &self.body {
            Body::Struct(s) => s.fields(),
            Body::Enum(_) => &[],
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
            Body::Struct(s) => s.fields().iter().collect(),
            Body::Enum(vars) => vars.iter().flat_map(|v| v.shape.fields()).collect(),
        };
        fields.iter().any(|f| names(quote::ToTokens::to_token_stream(&f.ty), &self.ident))
    }

    /// The one field a `transparent` struct, or one of one field, is.
    pub fn only_field(&self) -> Option<&Field> {
        let mut read = self.fields().iter().filter(|f| !f.skip());
        let one = read.next()?;
        read.next().is_none().then_some(one)
    }

    /// The field a struct is read and written as, being `transparent` or
    /// a tuple of one field (others `skip`ped).
    pub fn newtype(&self) -> Option<&Field> {
        let one = match &self.body {
            Body::Struct(Shape::Tuple(f)) => f.iter().filter(|f| !f.skip()).count() == 1,
            _ => false,
        };
        (self.transparent.is_some() || one).then(|| self.only_field()).flatten()
    }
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
    ("with", &[Place::Field], Kind::Path),
    ("validate", &[Place::Container, Place::Field], Kind::Path),
    ("flatten", &[Place::Field], Kind::Flag),
    ("prefix", &[Place::Field], Kind::Str),
    ("key", &[Place::Field], Kind::Int),
    ("rest", &[Place::Field], Kind::Flag),
    ("bytes", &[Place::Field], Kind::Flag),
    ("index", &[Place::Variant], Kind::Int),
    ("other", &[Place::Variant], Kind::Flag),
    ("ext", &[Place::Container], Kind::Int),
];

/// The shared keys that say how a value is encoded in one format alone,
/// and that format: in `#[parso(...)]` another format's derive passes
/// them over, the value being its own there (a newtype of bytes is its
/// bytes); in another format's own namespace they are an error, said
/// where nothing would read them.
///
/// Every other shared key says what is read or written, and a format
/// that cannot do what it says refuses it: one dropped in silence would
/// have two formats of one type disagree on its data.
const ONE_FORMATS: &[(&str, Fmt)] = &[("ext", Fmt::Msgpack)];

/// The format whose alone `key` is, where it is one of [`ONE_FORMATS`].
fn one_format(key: &str) -> Option<Fmt> {
    ONE_FORMATS.iter().find(|(k, _)| *k == key).map(|&(_, f)| f)
}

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

/// The keys of the shared namespace and of `fmt`'s on `attrs`, in the
/// order they are to be applied: the shared first, the format's after,
/// so that the format's win.
pub fn said(attrs: &[syn::Attribute], fmt: Fmt, place: Place, own: &[OwnKey]) -> syn::Result<Vec<Said>> {
    let mut shared = Vec::new();
    let mut mine = Vec::new();
    for a in attrs {
        let ns = if a.path().is_ident("parso") {
            false
        } else if a.path().is_ident(fmt.ns()) {
            true
        } else {
            continue;
        };
        let list = match &a.meta {
            syn::Meta::List(l) => l,
            _ => {
                return Err(syn::Error::new_spanned(
                    a,
                    format!("write it as `#[{}(...)]`, a list of what it says", if ns { fmt.ns() } else { "parso" }),
                ));
            }
        };
        let parser = |input: ParseStream| -> syn::Result<Vec<Said>> {
            let mut out = Vec::new();
            while !input.is_empty() {
                out.push(one(input, fmt, place, own, ns)?);
                if input.is_empty() {
                    break;
                }
                input.parse::<Token![,]>()?;
            }
            Ok(out)
        };
        let parsed = parser.parse2(list.tokens.clone())?;
        // Another format's key in the shared namespace is passed over.
        let parsed = parsed.into_iter().filter(|s| one_format(&s.key).is_none_or(|f| f == fmt));
        if ns { mine.extend(parsed) } else { shared.extend(parsed) }
    }
    shared.extend(mine);
    Ok(shared)
}

fn one(input: ParseStream, fmt: Fmt, place: Place, own: &[OwnKey], ns: bool) -> syn::Result<Said> {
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
                fmt.ns()
            ),
        ));
    }
    let valued = input.peek(Token![=]);
    // A key both own and shared is the shared one where the own is not said.
    let shared = KEYS.iter().any(|(k, _, _)| *k == name);
    if ns && let Some(o) = own.iter().find(|o| o.key == name && (o.places.contains(&place) || !shared)) {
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
            known.extend(own.iter().filter(|o| o.places.contains(&place)).map(|o| o.key));
        }
        let near = nearest(&name, &known).map(|n| format!(" (did you mean `{n}`?)")).unwrap_or_default();
        return Err(syn::Error::new(
            span,
            format!("`{name}` is no attribute of {} here{near}; it may be one of: {}", place.shown(), known.join(", ")),
        ));
    };
    if ns && let Some(theirs) = one_format(&name).filter(|&f| f != fmt) {
        return Err(syn::Error::new(
            span,
            format!(
                "`{name}` is {}'s alone; `#[{}(...)]` has no such key: say it in `#[{}(...)]`, or in `#[parso(...)]`, which the other formats' derives pass over",
                theirs.shown(),
                fmt.ns(),
                theirs.ns()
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
        if !fmt.by_name() {
            return Err(syn::Error::new(span, format!("{} reads and writes one name: `{name} = \"…\"`", fmt.shown())));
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
    if one_format(&name).is_none()
        && let Err(instead) = fmt.reads(&name, place)
    {
        return Err(syn::Error::new(span, format!("`{name}` is not read from {}{instead}", fmt.shown())));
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

/// The closest of `among` to `name`, where one is close: what a "did
/// you mean" says. The same measure as the readers' own.
pub fn nearest<'a>(name: &str, among: &[&'a str]) -> Option<&'a str> {
    // Edits in characters, two side by side swapped being one.
    let distance = |a: &str, b: &str| -> usize {
        let (a, b): (Vec<char>, Vec<char>) = (a.chars().collect(), b.chars().collect());
        let mut d = vec![vec![0usize; b.len() + 1]; a.len() + 1];
        for (i, row) in d.iter_mut().enumerate() {
            row[0] = i;
        }
        for j in 0..=b.len() {
            d[0][j] = j;
        }
        for i in 1..=a.len() {
            for j in 1..=b.len() {
                let cost = usize::from(a[i - 1] != b[j - 1]);
                d[i][j] = (d[i - 1][j] + 1).min(d[i][j - 1] + 1).min(d[i - 1][j - 1] + cost);
                if i > 1 && j > 1 && a[i - 1] == b[j - 2] && a[i - 2] == b[j - 1] {
                    d[i][j] = d[i][j].min(d[i - 2][j - 2] + 1);
                }
            }
        }
        d[a.len()][b.len()]
    };
    among
        .iter()
        .map(|c| (distance(name, c), *c))
        .filter(|(d, c)| *d <= (c.len().max(name.len()) / 3).max(1))
        .min_by_key(|(d, _)| *d)
        .map(|(_, c)| c)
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

/// `Wrapper<Inner>` for the named wrapper, as the type spells it.
pub fn inside<'t>(ty: &'t syn::Type, wrapper: &str) -> Option<&'t syn::Type> {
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

/// Whether `ty` is `u8`.
fn is_u8(ty: &syn::Type) -> bool {
    matches!(ty, syn::Type::Path(p) if p.qself.is_none() && p.path.is_ident("u8"))
}

/// Whether a type is a byte string by its spelling: `Vec<u8>`, `[u8; N]`,
/// `&[u8]`, `Cow<[u8]>`, `Box<[u8]>`.
pub fn is_bytes(ty: &syn::Type) -> bool {
    match ty {
        syn::Type::Array(a) => is_u8(&a.elem),
        syn::Type::Reference(r) => matches!(&*r.elem, syn::Type::Slice(s) if is_u8(&s.elem)),
        syn::Type::Path(p) => {
            let Some(seg) = p.path.segments.last() else { return false };
            let syn::PathArguments::AngleBracketed(args) = &seg.arguments else { return false };
            let Some(syn::GenericArgument::Type(arg)) = args.args.iter().rev().find(|a| matches!(a, syn::GenericArgument::Type(_))) else {
                return false;
            };
            match seg.ident.to_string().as_str() {
                "Vec" => is_u8(arg),
                "Cow" | "Box" => matches!(arg, syn::Type::Slice(s) if is_u8(&s.elem)),
                _ => false,
            }
        }
        _ => false,
    }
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

fn parse_field(
    f: &syn::Field,
    place: usize,
    naming: Naming,
    fmt: Fmt,
    own: &[OwnKey],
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
        with: None,
        from: None,
        into: None,
        validate: None,
        write_name: None,
        bytes: false,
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
    field.said = Keys(said(&f.attrs, fmt, Place::Field, own)?);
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
                if !fmt.has_null() {
                    return Err(syn::Error::new(s.span, format!("{} has no null to write a required `None` as", fmt.shown())));
                }
                // Written as null when `None`, so that it is there to read.
                field.required = true;
                field.keep_none = true;
                keep_none_at = Some(s.span);
            }
            "with" => {
                if let Value::Path(p) = s.value {
                    field.with = Some(p)
                }
            }
            "from" | "try_from" => {
                if field.from.is_some() {
                    return Err(syn::Error::new(s.span, "a field is read `from` one type or `try_from` one, not both"));
                }
                if let Value::Type(t) = s.value {
                    field.from = Some((t, s.key == "try_from"));
                }
            }
            "into" => {
                if let Value::Type(t) = s.value {
                    field.into = Some(t);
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
            "bytes" => field.bytes = true,
            _ => {}
        }
    }
    field.aliases = own_aliases.unwrap_or(aliases);
    if let Some(n) = key {
        write_name = None;
        if fmt.int_keys() {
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
    if fmt.has_bytes() && (is_bytes(&field.ty) || field.inner_ty.as_ref().is_some_and(is_bytes)) {
        field.bytes = true;
    }
    if let Some((_, span)) = &prefix
        && !flatten
    {
        return Err(syn::Error::new(*span, "`prefix` is said of a `flatten` field, the names of whose fields it begins"));
    }
    if let Some(span) = validate_at.filter(|_| field.with.is_some() || field.bytes || flatten || rest || skip) {
        return Err(syn::Error::new(span, "`validate` checks a value read by its type, `from` or `try_from`: a `with` module checks its own, and a `flatten`, `rest`, `skip` or `bytes` field is not read so"));
    }
    if field.skip_if.is_some() && (flatten || rest) {
        let span = field.said.get("skip_if").map(|s| s.span).unwrap_or(field.span);
        return Err(syn::Error::new(
            span,
            "`skip_if` is not said of a `flatten` or `rest` field: those write many pairs of their own, and no one pair is the field's to leave out",
        ));
    }
    if field.with.is_some() && flatten {
        let span = field.said.get("with").map(|s| s.span).unwrap_or(field.span);
        return Err(syn::Error::new(
            span,
            "a field is read and written by its `with` module, or flattened into its parent's keys, not both",
        ));
    }
    if field.with.is_some() && (field.from.is_some() || field.into.is_some()) {
        return Err(syn::Error::new_spanned(&field.ty, "a field is read and written by its `with` module, or `from` and `into` another type, not both"));
    }
    if fmt.by_name() && f.ident.is_none() && field.default.is_some() && !skip {
        let span = field.said.get("default").map(|s| s.span).unwrap_or(field.span);
        return Err(syn::Error::new(
            span,
            "`default` is said of a field read by its name or key, which can be absent: a field read by its place is always there, the array's count being exact",
        ));
    }
    if field.nested() && field.with.is_none() {
        if !fmt.has_null() {
            let shown = fmt.shown();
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
        if !fmt.has_null() {
            return Err(syn::Error::new(span, format!("{} has no null to write a `None` as", fmt.shown())));
        }
    }
    // An `Option` field with a `default` keeps its `None`, written as
    // null and not left out: a `None` left out is an absent field, and
    // an absent field reads back as the default. A format with no null
    // to write it as refuses the combination at the `default` key.
    if fmt.by_name() && field.optional() && field.default.is_some() && !(skip || flatten || rest) {
        if !fmt.has_null() {
            let span = field.said.get("default").map(|s| s.span).unwrap_or(field.span);
            return Err(syn::Error::new(
                span,
                format!("{} has no null: `None` beside a `default` would read back as the default", fmt.shown()),
            ));
        }
        field.keep_none = true;
    }
    field.role = match (skip, flatten, rest) {
        (false, false, false) => Role::Keyed,
        (true, false, false) => Role::Skip,
        (false, true, false) => Role::Flatten(prefix.map(|(p, _)| p).unwrap_or_default()),
        (false, false, true) => Role::Rest,
        _ => return Err(syn::Error::new(field.span, "a field is one of `flatten`, `rest` and `skip`, not more")),
    };
    if rest && !fmt.keeps_rest() {
        return Err(syn::Error::new(field.span, format!("{} keeps no fields as their bytes: `rest` is for JSON, MessagePack, CBOR and BSON", fmt.shown())));
    }
    Ok(field)
}

fn parse_fields(fields: &Fields, naming: Naming, fmt: Fmt, own: &[OwnKey]) -> syn::Result<Shape> {
    Ok(match fields {
        Fields::Named(n) => Shape::Named(
            n.named.iter().enumerate().map(|(i, f)| parse_field(f, i, naming, fmt, own)).collect::<syn::Result<_>>()?,
        ),
        Fields::Unnamed(u) => Shape::Tuple(
            u.unnamed.iter().enumerate().map(|(i, f)| parse_field(f, i, Naming::default(), fmt, own)).collect::<syn::Result<_>>()?,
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
    fmt: Fmt,
    own: &[OwnKey],
) -> syn::Result<Var> {
    let (mut name, mut write_name, all_alias) = naming.names(&v.ident, "variant")?;
    let mut aliases = Vec::new();
    let mut own_aliases: Option<Vec<String>> = None;
    let mut index = None;
    let mut other = false;
    let mut skip = false;
    let mut default = false;
    let said = Keys(said(&v.attrs, fmt, Place::Variant, own)?);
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
    let shape = parse_fields(&v.fields, fields_naming, fmt, own)?;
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

/// The container read off `input` for `fmt`: every attribute parsed,
/// and what cannot be read back refused. `own` are the keys of the
/// format's own namespace that are its alone.
pub fn parse(input: &DeriveInput, fmt: Fmt, own: &[OwnKey]) -> syn::Result<Container> {
    let (mut rename_all, mut rename_all_fields, mut alias_all) = ((None, None), None, None);
    let mut c = Container {
        input: input.clone(),
        fmt,
        ident: input.ident.clone(),
        rename_all: None,
        deny_unknown: false,
        default: None,
        transparent: None,
        from: None,
        try_from: None,
        into: None,
        validate: None,
        bound: None,
        read_bound: None,
        write_bound: None,
        krate: None,
        tagging: Tagging::External,
        tag_aliases: Vec::new(),
        content_aliases: Vec::new(),
        array: None,
        repr: None,
        expecting: None,
        allow_undecided: false,
        said: Keys::default(),
        body: Body::Struct(Shape::Unit),
        untagged: Vec::new(),
        skipped: Vec::new(),
    };
    let (mut tag, mut untagged, mut content) = (None, None, None::<(String, proc_macro2::Span)>);
    let mut alias_at: Option<(String, Span)> = None;
    c.said = Keys(said(&input.attrs, fmt, Place::Container, own)?);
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
                c.default = Some(match s.value {
                    Value::Expr(e) => e,
                    _ => default_expr(),
                })
            }
            "transparent" => c.transparent = Some(s.span),
            "from" => c.from = if let Value::Type(t) = s.value { Some(t) } else { None },
            "try_from" => c.try_from = if let Value::Type(t) = s.value { Some(t) } else { None },
            "into" => c.into = if let Value::Type(t) = s.value { Some(t) } else { None },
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
                if s.key == "tag_alias" { c.tag_aliases.push(lit.value()) } else { c.content_aliases.push(lit.value()) }
                alias_at.get_or_insert((s.key.clone(), s.span));
            }
            "array" => c.array = Some(s.span),
            "repr" => c.repr = Some(s.span),
            "expecting" => c.expecting = Some(str_of(&s.value)),
            "allow_undecided" => c.allow_undecided = true,
            // MessagePack's `ext`, and the format's own keys, are the
            // derive's to read from `said`.
            _ => {}
        }
    }
    c.rename_all = rename_all.0;
    for (aliases, of, what) in [(&c.tag_aliases, tag.is_some(), "tag"), (&c.content_aliases, content.is_some(), "content")] {
        if !aliases.is_empty() && !of {
            let span = alias_at.as_ref().map_or(input.ident.span(), |(_, span)| *span);
            return Err(syn::Error::new(span, format!("`{what}_alias` is another key of the {what}: say `{what} = \"…\"` too")));
        }
    }
    let tagged_at = tag.as_ref().map(|(_, span)| *span).or(untagged);
    c.tagging = match (tag, untagged) {
        (Some(_), Some(span)) => {
            return Err(syn::Error::new(
                span,
                "an enum cannot be both `untagged` and `tag = \"…\"`: untagged dispatches on the payload's shape, `tag` on a key",
            ));
        }
        (Some((t, _)), None) => match content {
            Some((c, span)) if c == t => return Err(syn::Error::new(span, "the content key is the tag's: the two are keys of one map")),
            Some((c, _)) => Tagging::Adjacent(t, c),
            None => Tagging::Internal(t),
        },
        (None, Some(_)) | (None, None) if content.is_some() => {
            let span = content.map(|(_, span)| span).expect("said");
            return Err(syn::Error::new(span, "`content` is the key of what a variant holds beside its `tag = \"…\"`: say the tag too"));
        }
        (None, Some(_)) => Tagging::Untagged,
        (None, None) => Tagging::External,
    };
    if c.from.is_some() && c.try_from.is_some() {
        return Err(syn::Error::new(input.ident.span(), "a type is read `from` one type or `try_from` one, not both"));
    }
    c.body = match &input.data {
        Data::Struct(s) => {
            if let Some(span) = tagged_at.or(rename_all_fields.map(|(_, span)| span)) {
                return Err(syn::Error::new(span, "`tag`, `untagged` and `rename_all_fields` are said of an enum"));
            }
            Body::Struct(parse_fields(&s.fields, Naming::of(rename_all, alias_all), fmt, own)?)
        }
        Data::Enum(e) => {
            if e.variants.is_empty() && fmt != Fmt::Proto {
                return Err(syn::Error::new(input.ident.span(), "an enum of no variants has no value to read or write"));
            }
            if let Some(span) = c.transparent {
                return Err(syn::Error::new(span, "`transparent` is said of a struct of one field"));
            }
            // `array` and `default` say what a struct's fields are: an
            // enum has none of its own, its variants told apart another
            // way (a variant's own `default` is what a map without the
            // `tag` reads as).
            if let Some(span) = c.array {
                return Err(syn::Error::new(
                    span,
                    "`array` writes a struct as an array of its fields in order: it is said of a struct, not an enum",
                ));
            }
            if let Some(s) = c.said.get("default") {
                return Err(syn::Error::new(
                    s.span,
                    "`default` on a container is the `Default` a struct's absent fields take from: an enum has no fields of its own (a variant's `default` is what a map without the `tag` reads as)",
                ));
            }
            let fields_naming = Naming::of(rename_all_fields.map_or((None, None), |(c, _)| c), None);
            Body::Enum(e.variants.iter().map(|v| parse_variant(v, Naming::of(rename_all, alias_all), fields_naming, fmt, own)).collect::<syn::Result<_>>()?)
        }
        Data::Union(_) => return Err(syn::Error::new(input.ident.span(), "a union is not derived: a struct or an enum is")),
    };
    // Under a `tag`, a variant that holds one value has that value's
    // fields beside the tag: its one field is flattened.
    if fmt.by_name()
        && let (Body::Enum(vars), Tagging::Internal(_)) = (&mut c.body, &c.tagging)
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
    if let Some(span) = c.repr {
        let units = matches!(&c.body, Body::Enum(vars) if vars.iter().all(|v| matches!(v.shape, Shape::Unit) && !v.other));
        if !units || c.tagging != Tagging::External || c.from.is_some() || c.try_from.is_some() || c.into.is_some() {
            return Err(syn::Error::new(span, "`repr` is said of an enum of unit variants, each read and written as its discriminant, by no name, tag or conversion"));
        }
    }
    if fmt.by_name() {
        check(&mut c)?;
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
    if c.default.is_some()
        && let Body::Struct(shape) = &mut c.body
        && shape.fields().iter().any(|f| f.optional() && f.is_keyed())
    {
        if !c.fmt.has_null() {
            let span = c.said.get("default").map(|s| s.span).unwrap_or_else(|| c.ident.span());
            return Err(syn::Error::new(
                span,
                format!("{} has no null: `None` beside a `default` would read back as the default", c.fmt.shown()),
            ));
        }
        for f in shape.fields_mut().iter_mut().filter(|f| f.optional() && f.is_keyed()) {
            f.keep_none = true;
        }
    }
    // A read and a write count places each on its own side, so a field
    // skipped one way alone would move the places after it the other.
    let shapes: Vec<&Shape> = match &c.body {
        Body::Struct(s) => vec![s],
        Body::Enum(vars) => vars.iter().map(|v| &v.shape).collect(),
    };
    for f in shapes.into_iter().filter(|s| c.array.is_some() || matches!(s, Shape::Tuple(_))).flat_map(Shape::fields) {
        if let Some(s) = f.said.get("skip_read").or(f.said.get("skip_write")).filter(|_| f.skip_read != f.skip_write && !f.skip()) {
            return Err(syn::Error::new(s.span, "a field read by its place is skipped both ways or not at all: `skip`"));
        }
    }
    match &c.body {
        Body::Struct(shape) => {
            distinct_fields(&c.ident, shape.fields())?;
            if let Some(f) = c.newtype()
                && holds_only(&f.ty, &c.ident)
            {
                return Err(syn::Error::new_spanned(&f.ty, "this type holds only itself: reading it would never end"));
            }
            if let Some(span) = c.transparent
                && c.only_field().is_none()
            {
                return Err(syn::Error::new(span, "`transparent` is said of a struct of one field (others `skip`ped)"));
            }
            // `transparent` stands alone: the struct is read and written
            // as its one field, and nothing the container says beside it
            // holds of it.
            if c.transparent.is_some() {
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
                if c.array.is_some() {
                    return Err(syn::Error::new(f.span, "a struct written as an array has no keys to `flatten` or keep in `rest`"));
                }
            }
        }
        Body::Enum(vars) => {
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
                if let (Shape::Tuple(_), Some(one), None, false) = (&v.shape, kept.next(), kept.next(), c.fmt.has_null())
                    && one.optional()
                {
                    return Err(syn::Error::new_spanned(&one.ty, format!("{} has no null to write this variant's `None` as", c.fmt.shown())));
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
            // JSON has no integer keys: there an `index` is the value of a
            // tag, and of every variant's or none's, so the tag is a number.
            if c.fmt == Fmt::Json
                && let Some(v) = vars.iter().find(|v| v.index.is_some())
            {
                if !matches!(c.tagging, Tagging::Internal(_) | Tagging::Adjacent(..)) {
                    return Err(syn::Error::new(v.span, "in JSON a variant's `index` is the value of its `tag`: it is of an enum with `tag = \"…\"`"));
                }
                if let Some(w) = vars.iter().find(|w| !w.other && w.index.is_none()) {
                    return Err(syn::Error::new(w.span, format!("in JSON the tag is a number where a variant has an `index`, so each has one: `{}` has none", w.ident)));
                }
            }
            // An `other` that holds the name is read where the tag is
            // text: an `index` — an integer key, or in JSON the tag's
            // value — names a variant by no text it could hold. The
            // model refuses it, the write derive's check as the read's.
            if matches!(c.tagging, Tagging::Internal(_) | Tagging::Adjacent(..))
                && (c.fmt == Fmt::Json || c.fmt.int_keys())
                && vars.iter().any(|v| v.index.is_some())
                && let Some(o) = vars.iter().find(|o| Container::holds_name(o))
            {
                return Err(syn::Error::new(o.span, "an `other` that holds the name is read where the tag is text, not an `index`"));
            }
            let defaults: Vec<&Var> = vars.iter().filter(|v| v.default).collect();
            if let Some(v) = defaults.first()
                && !matches!(c.tagging, Tagging::Internal(_) | Tagging::Adjacent(..))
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
            if let Tagging::Internal(_) = &c.tagging {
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
            if let Tagging::Internal(tag) | Tagging::Adjacent(tag, _) = &c.tagging {
                held.extend(std::iter::once(tag.as_str()).chain(c.tag_aliases.iter().map(String::as_str)).map(|k| (k, "tag")));
            }
            if let Tagging::Adjacent(_, content) = &c.tagging {
                held.extend(std::iter::once(content.as_str()).chain(c.content_aliases.iter().map(String::as_str)).map(|k| (k, "content")));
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
            if c.tagging == Tagging::Untagged {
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
        let (with, ty) = (f.with.as_ref().map(|p| quote! { #p }.to_string()), &f.ty);
        format!("{:?} {:?} {with:?} {} {}", f.name, f.key, f.bytes, quote! { #ty })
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

/// The lifetime a reading trait takes, the input's: the type's own
/// when it has exactly one, so its fields may borrow, and `'i` otherwise.
pub fn trait_lifetime(generics: &syn::Generics) -> syn::Lifetime {
    match generics.lifetimes().collect::<Vec<_>>().as_slice() {
        [only] => only.lifetime.clone(),
        _ => syn::Lifetime::new("'i", Span::call_site()),
    }
}

/// The type's own parameters but its lifetimes, each as an `impl`
/// header declares it.
pub fn echoed_params(generics: &syn::Generics) -> Vec<TokenStream2> {
    generics
        .params
        .iter()
        .filter_map(|param| match param {
            syn::GenericParam::Lifetime(_) => None,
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

/// The body of a `Read` impl's `read` for a type read `from` or
/// `try_from` another, or `None` for one read as itself: `at` is the
/// reader's position in the format's spelling, `span` the span from
/// `__at` to where the other type's read ended.
pub fn read_via(c: &Container, read_trait: &TokenStream2, error: &TokenStream2, at: &TokenStream2, span: &TokenStream2) -> Option<TokenStream2> {
    if let (Some(_), Body::Enum(vars)) = (c.repr, &c.body) {
        let (name, ids) = (&c.ident, vars.iter().map(|v| &v.ident));
        return Some(quote! {
            let __at = #at;
            let __n = <i64 as #read_trait>::read(cur)?;
            #(if __n == Self::#ids as i64 { return ::core::result::Result::Ok(Self::#ids); })*
            ::core::result::Result::Err(#error::custom(::std::format!("{__n} is the discriminant of no variant of `{}`", ::core::stringify!(#name))).with_span(#span))
        });
    }
    if let Some(from) = &c.from {
        return Some(quote! { <#from as #read_trait>::read(cur).map(::core::convert::From::from) });
    }
    let from = c.try_from.as_ref()?;
    Some(quote! {
        let __at = #at;
        let __v = <#from as #read_trait>::read(cur)?;
        ::core::convert::TryFrom::try_from(__v).map_err(|e| #error::custom(e).with_span(#span))
    })
}

/// The body of a `Write` impl's `write` for a `repr` enum, `write` the
/// format's write of a value: its discriminant written. `None` for
/// another.
pub fn repr_write(c: &Container, write: &TokenStream2, error: &TokenStream2) -> Option<TokenStream2> {
    let (Some(_), Body::Enum(vars)) = (c.repr, &c.body) else { return None };
    let ids = vars.iter().map(|v| &v.ident);
    let skipped = c.skipped_arms(error);
    Some(quote! {
        match self {
            #(Self::#ids => #write(&(Self::#ids as i64), out)?,)*
            #skipped
        }
    })
}

/// The body of a `Read` impl's `read`, `body`, its error said by the
/// container's `expecting` and its value checked by its `validate`,
/// where it says them: `at` and `span` as [`read_via`]'s.
pub fn read_validated(c: &Container, body: TokenStream2, read_trait: &TokenStream2, error: &TokenStream2, at: &TokenStream2, span: &TokenStream2) -> TokenStream2 {
    // `expecting`: an error of a value of a kind the type does not read
    // says what it does.
    let body = match &c.expecting {
        None => body,
        Some(what) => quote! {
            let __other = cur.value_kind() & <Self as #read_trait>::KINDS == 0;
            (|| -> ::core::result::Result<Self, #error> { #body })().map_err(|e| if __other { e.expecting(#what) } else { e })
        },
    };
    let Some(check) = &c.validate else { return body };
    quote! {
        let __at = #at;
        let __v: Self = (|| -> ::core::result::Result<Self, #error> { #body })()?;
        #check(&__v).map_err(|e| #error::custom(e).with_span(#span))?;
        ::core::result::Result::Ok(__v)
    }
}

/// A field's value read by its `validate`, where it says one: read as
/// `Spanned` of its type, or of the type it is `from` or `try_from`,
/// converted, checked, a refusal said at its span. `read` makes the
/// read of a type, a `Result`; the expression is a `Result` of the
/// field's type, of what an `Option` holds.
pub fn validated_read(f: &Field, krate: &TokenStream2, read: impl Fn(&syn::Type) -> TokenStream2) -> Option<TokenStream2> {
    let check = f.validate.as_ref()?;
    let held = f.inner_ty.as_ref().unwrap_or(&f.ty);
    let (read_ty, make) = match &f.from {
        None => (held.clone(), quote! { __s.value }),
        Some((from, false)) => (from.clone(), quote! { ::core::convert::From::from(__s.value) }),
        Some((from, true)) => (
            from.clone(),
            quote! { ::core::convert::TryFrom::try_from(__s.value).map_err(|e| #krate::Error::custom(e).with_span(__span.clone()))? },
        ),
    };
    let read = read(&syn::parse_quote! { #krate::Spanned<#read_ty> });
    Some(quote! {
        #read.and_then(|__s| {
            let __span = __s.span;
            let __v: #held = #make;
            #check(&__v).map_err(|e| #krate::Error::custom(e).with_span(__span))?;
            ::core::result::Result::Ok(__v)
        })
    })
}

/// A newtype read (`Container::newtype`): `only` by `read`, an expression
/// of its type, the others their `place_default`.
pub fn newtype_read(c: &Container, only: &Field, read: impl Fn(&Field) -> TokenStream2) -> TokenStream2 {
    let members = c.fields().iter().map(|f| {
        let member = &f.member;
        let value = if f.member == only.member { read(f) } else { f.place_default() };
        quote! { #member: #value }
    });
    quote! { ::core::result::Result::Ok(Self { #(#members),* }) }
}

/// The `where` clause of an impl: the type's own, and for each of its
/// type parameters `bound` of it (`T: Read<'i, Json>`), or in place of
/// those the container's `bound = "…"`.
/// Whether `id` stands in `tt`, at any depth of its groups.
fn named_in(tt: &proc_macro2::TokenTree, id: &Ident) -> bool {
    match tt {
        proc_macro2::TokenTree::Ident(i) => i == id,
        proc_macro2::TokenTree::Group(g) => g.stream().into_iter().any(|tt| named_in(&tt, id)),
        _ => false,
    }
}

pub fn where_clause(c: &Container, bound: impl Fn(&Ident) -> TokenStream2) -> TokenStream2 {
    let own = c.input.generics.where_clause.as_ref().map(|w| {
        let p = &w.predicates;
        quote! { #p }
    });
    let added: Vec<TokenStream2> = match &c.bound {
        Some(preds) => preds.iter().map(|p| quote! { #p }).collect(),
        // A parameter only skipped fields name is bound by nothing here:
        // `PhantomData<T>` skipped asks nothing of `T`.
        None => c
            .input
            .generics
            .type_params()
            .filter(|t| {
                let named = |f: &&Field| {
                    let ty = &f.ty;
                    quote! { #ty }.into_iter().any(|tt| named_in(&tt, &t.ident))
                };
                c.every_field().iter().filter(|f| !f.skip()).any(|f| named(f)) || c.every_field().is_empty()
            })
            .map(|t| {
                let id = &t.ident;
                let b = bound(id);
                quote! { #id: #b }
            })
            .collect(),
    };
    if own.is_none() && added.is_empty() {
        return quote! {};
    }
    let own = own.into_iter();
    quote! { where #(#own,)* #(#added,)* }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn refusal(src: &str, fmt: Fmt) -> String {
        match parse(&syn::parse_str(src).unwrap(), fmt, &[]) {
            Ok(_) => panic!("accepted: {src}"),
            Err(e) => e.to_string(),
        }
    }

    fn parsed(src: &str, fmt: Fmt) -> Container {
        parse(&syn::parse_str(src).unwrap(), fmt, &[]).unwrap_or_else(|e| panic!("{src}: {e}"))
    }

    #[test]
    fn the_format_s_own_namespace_wins() {
        let c = parsed("struct S { #[parso(name = \"a\")] #[json(name = \"b\")] #[cbor(key = 1)] x: u8 }", Fmt::Json);
        assert_eq!(c.fields()[0].name, "b");
        assert_eq!(c.fields()[0].key, None);
        let c = parsed("struct S { #[parso(name = \"a\")] #[json(name = \"b\")] #[cbor(key = 1)] x: u8 }", Fmt::Cbor);
        assert_eq!((c.fields()[0].name.as_str(), c.fields()[0].key), ("a", Some(1)));
        // The shared integer key is its digits where keys are text.
        let c = parsed("struct S { #[parso(key = 7)] x: u8 }", Fmt::Toml);
        assert_eq!(c.fields()[0].name, "7");
    }

    #[test]
    fn defaults_are_expressions() {
        let c = parsed("struct S { #[parso(default)] a: u8, #[parso(default = 8080)] b: u16, #[parso(default = Self::port())] c: u16 }", Fmt::Json);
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
            ("#[parso(array)] struct S { a: u8, #[parso(skip_read)] b: u8, c: u8 }", "a field read by its place is skipped both ways or not at all"),
            ("struct S(u8, #[parso(skip_write)] u8);", "a field read by its place is skipped both ways or not at all"),
            ("enum E { V(u8, #[parso(skip_read)] u8) }", "a field read by its place is skipped both ways or not at all"),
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
            // A field is its `with` module's, or its parent's keys'.
            ("struct S { #[parso(with = w, flatten)] a: Flat }", "a field is read and written by its `with` module, or flattened into its parent's keys, not both"),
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
            let got = refusal(src, Fmt::Toml);
            assert!(got.contains(want), "{src}: {got}");
        }
        // An `other` that holds the name, where a variant's `index` is
        // the tag: the model refuses it, the write derive's check as
        // the read's.
        for (src, fmt) in [
            ("#[parso(tag = \"t\")] enum E { #[parso(index = 1)] A, #[parso(other)] Other(String) }", Fmt::Json),
            ("#[parso(tag = \"t\")] enum E { #[parso(index = 1)] A, #[parso(other)] Other(String) }", Fmt::Msgpack),
        ] {
            let got = refusal(src, fmt);
            assert!(got.contains("an `other` that holds the name is read where the tag is text, not an `index`"), "{src}: {got}");
        }
        // A `rest` field is JSON's, MessagePack's, CBOR's and BSON's:
        // `skip_if` beside one is refused where one can stand.
        for (src, fmt, want) in [
            ("struct S { #[parso(skip_if = f, rest)] a: Rest }", Fmt::Json, "`skip_if` is not said of a `flatten` or `rest` field"),
            ("struct S { #[parso(with = w, flatten)] a: Flat }", Fmt::Json, "a field is read and written by its `with` module, or flattened into its parent's keys, not both"),
        ] {
            let got = refusal(src, fmt);
            assert!(got.contains(want), "{src}: {got}");
        }
    }

    /// A variant whose one value is an `Option` is written as null where
    /// it is `None`: refused where the format has none, but under a `tag`,
    /// where the value's fields stand beside the tag.
    #[test]
    fn a_variant_of_an_option_is_written_where_there_is_null() {
        parsed("enum E { V(Option<u8>) }", Fmt::Msgpack);
        parsed("#[parso(tag = \"t\")] enum E { V(Option<I>) }", Fmt::Toml);
    }

    /// A type that holds itself beside another field ends where that
    /// field's value is read; a newtype of itself never would.
    #[test]
    fn a_type_holds_itself_beside_another_field() {
        parsed("struct N { next: Option<Box<N>>, v: u8 }", Fmt::Toml);
        parsed("struct S(Vec<S>);", Fmt::Toml);
    }

    /// `ext` is MessagePack's: passed over in `#[parso(...)]` by every
    /// other format, refused in another format's own namespace.
    #[test]
    fn a_key_of_one_format_is_passed_over_by_the_others() {
        for fmt in [Fmt::Json, Fmt::Toml, Fmt::Cbor, Fmt::Bson, Fmt::Xml, Fmt::Der, Fmt::Proto] {
            parsed("#[parso(ext = 7)] struct S(Vec<u8>);", fmt);
        }
        assert_eq!(
            refusal("#[json(ext = 7)] struct S(Vec<u8>);", Fmt::Json),
            "`ext` is MessagePack's alone; `#[json(...)]` has no such key: say it in `#[msgpack(...)]`, or in `#[parso(...)]`, which the other formats' derives pass over"
        );
        assert!(refusal("struct S { #[parso(ext = 7)] a: u8 }", Fmt::Json).starts_with("`ext` goes on a struct or an enum"));
    }

    /// XML, DER and protobuf read few of the shared keys, and refuse
    /// the others where they stand, on a type as on a field.
    #[test]
    fn a_shared_key_a_format_does_not_read_is_refused() {
        let refused = |src: &str, fmt| match parse(&syn::parse_str(src).unwrap(), fmt, &[]) {
            Ok(_) => panic!("accepted: {src}"),
            Err(e) => e.to_string(),
        };
        for (src, fmt, want) in [
            ("#[parso(transparent)] struct S(u64);", Fmt::Der, "`transparent` is not read from DER: a field is under its own tag"),
            ("#[parso(rename_all = \"camelCase\")] struct S { a_b: u8 }", Fmt::Proto, "`rename_all` is not read from protobuf"),
            ("#[parso(deny_unknown)] struct S { a: u8 }", Fmt::Der, "`deny_unknown` is not read from DER"),
            ("#[parso(tag = \"t\")] enum E { A }", Fmt::Xml, "`tag` is not read from XML; `deny_unknown`, `rename_all` and `ns` are"),
            ("struct S { #[parso(alias = \"b\")] a: u8 }", Fmt::Xml, "`alias` is not read from XML: a field is named"),
            ("struct S { #[parso(name = \"b\")] a: u8 }", Fmt::Der, "`name` is not read from DER"),
            ("enum E { #[parso(index = 1)] A }", Fmt::Json, "in JSON a variant's `index` is the value of its `tag`"),
            ("enum E { #[bson(index = 1)] A }", Fmt::Bson, "`index` is not read from BSON: a variant is named by an integer"),
            ("struct S { #[parso(bytes)] a: Vec<u8> }", Fmt::Json, "`bytes` is not read from JSON, which has no byte string"),
            ("struct S { #[toml(bytes)] a: Vec<u8> }", Fmt::Toml, "`bytes` is not read from TOML, which has no byte string"),
            ("#[parso(untagged)] enum E { A(u8), B(String), C(u8) }", Fmt::Msgpack, "untagged variant `C` is unreachable: it holds what `A` holds"),
            ("#[parso(untagged)] enum E { A { x: u8, #[parso(skip)] y: u8 }, B { x: u8 } }", Fmt::Bson, "untagged variant `B` is unreachable"),
            ("#[parso(untagged)] enum E { A, B }", Fmt::Toml, "untagged variant `B` is unreachable"),
        ] {
            let got = refused(src, fmt);
            assert!(got.starts_with(want), "{src}: {got}");
        }
        let c = parsed("#[parso(rename_all = \"kebab-case\", deny_unknown)] struct S { a_b: u8 }", Fmt::Xml);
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
        let c = parsed("#[parso(untagged)] enum E { A { a: Option<u8> }, B { b: u8 } }", Fmt::Msgpack);
        assert_eq!(c.untagged.len(), 1);
        let p = &c.untagged[0];
        assert!(p.earlier == "A" && p.later == "B", "the pair's variants, in order");
        assert!(
            matches!(&p.leaves[..], [(crate::untagged::Leaf::Map, crate::untagged::Leaf::Map, key)] if key.is_empty()),
            "the empty object: {:?}",
            p.leaves.len()
        );
        // A key both have, as what each holds there.
        let c = parsed("#[parso(untagged)] enum E { A { a: Option<u8> }, B { a: u8 } }", Fmt::Msgpack);
        let leaves = &c.untagged[0].leaves;
        assert!(matches!(&leaves[..], [(crate::untagged::Leaf::Ty(_), crate::untagged::Leaf::Ty(_), key)] if key == "a"));
        // A field the later variant does not write is not one of its
        // written keys; the earlier one's required key told apart by the
        // later's writes leaves no pair at all.
        let c = parsed(
            "#[parso(untagged, deny_unknown)] enum E { A { a: u8 }, B { a: u8, #[parso(skip_write)] b: u8 } }",
            Fmt::Msgpack,
        );
        assert!(!c.untagged.iter().any(|p| p.leaves.is_empty()), "B writes only `a`, which A reads");
        let c = parsed("#[parso(untagged)] enum E { A { x: u8 }, B { y: u8 } }", Fmt::Msgpack);
        assert!(c.untagged.is_empty(), "A requires `x`, which B does not write");
        // The write name, not the read one.
        let c = parsed(
            "#[parso(untagged, rename_all_fields(read = \"lowercase\", write = \"UPPERCASE\"))] enum E { A { x: u8 }, B { x: u8, y: u8 } }",
            Fmt::Msgpack,
        );
        assert!(c.untagged.is_empty(), "B writes `X` and `Y`, and A reads `x`");
        // Values meet as one leaf, or place by place; a `flatten` field
        // leaves the pair undecided; a `skip`ped variant is no pair's.
        let c = parsed("#[parso(untagged)] enum E { U(u64), F(f64) }", Fmt::Msgpack);
        assert!(matches!(&c.untagged[0].leaves[..], [(crate::untagged::Leaf::Ty(_), crate::untagged::Leaf::Ty(_), key)] if key.is_empty()));
        let c = parsed("#[parso(untagged)] enum E { P(u8, bool), Q(u8, i64) }", Fmt::Msgpack);
        assert_eq!(c.untagged[0].leaves.len(), 2, "place by place");
        let c = parsed("#[parso(untagged)] enum E { P(u8, u8), Q(u8) }", Fmt::Msgpack);
        assert!(
            matches!(&c.untagged[0].leaves[..], [(crate::untagged::Leaf::Ty(_), crate::untagged::Leaf::Array, key)] if key.is_empty()),
            "a value against an array of two: {:?}",
            c.untagged[0].leaves.len()
        );
        let c = parsed("#[parso(untagged)] enum E { P(u8, u8, u8), Q(u8, i64) }", Fmt::Msgpack);
        assert!(c.untagged.is_empty(), "an array of three is never one of two");
        let c = parsed("#[parso(untagged)] enum E { A { #[parso(flatten)] a: Flat }, B(u8) }", Fmt::Msgpack);
        assert!(c.untagged.len() == 1 && c.untagged[0].leaves.is_empty(), "a flatten field is undecided");
        let c = parsed("#[parso(untagged)] enum E { A(u8), #[parso(skip)] B(i64), C(String) }", Fmt::Msgpack);
        assert_eq!(c.untagged.len(), 1, "the skipped variant is no pair's");
    }

    /// An enum's `rename_all` names its variants and not their fields, as
    /// serde's: the fields are named by `rename_all_fields`, or the
    /// variant's own `rename_all` over it.
    #[test]
    fn an_enum_s_rename_all_names_its_variants_alone() {
        let names = |src: &str| {
            let Body::Enum(vars) = parsed(src, Fmt::Json).body else { unreachable!() };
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
        assert!(refusal("#[parso(rename_all_fields = \"camelCase\")] struct S { a_b: u8 }", Fmt::Json)
            .starts_with("`tag`, `untagged` and `rename_all_fields` are said of an enum"));
    }

    #[test]
    fn another_format_s_namespace_is_not_read() {
        let c = parsed("struct S { #[xml(nonsense)] #[cbor(key = 1)] a: u8 }", Fmt::Json);
        assert_eq!(c.fields()[0].name, "a");
    }

    #[test]
    fn byte_strings_are_known_by_their_spelling() {
        for (ty, b) in [("Vec<u8>", true), ("[u8; 4]", true), ("&'a [u8]", true), ("Cow<'a, [u8]>", true), ("Vec<u16>", false), ("String", false)] {
            assert_eq!(is_bytes(&syn::parse_str(ty).unwrap()), b, "{ty}");
        }
    }

    #[test]
    fn bounds_are_added_or_said() {
        let c = parsed("struct S<T> { a: T }", Fmt::Json);
        assert_eq!(where_clause(&c, |_| quote! { X }).to_string(), "where T : X ,");
        let c = parsed("#[parso(bound = \"T: Y\")] struct S<T> where T: Z { a: T }", Fmt::Json);
        assert_eq!(where_clause(&c, |_| quote! { X }).to_string(), "where T : Z , T : Y ,");
    }
}

/// Which names a [`keys`] call is of: the names a struct's fields are
/// read by, with their aliases — a read offers each — or the one name
/// each is written by, no alias among them, so what is written reads
/// back. The tag is read by its aliases and written by itself alone.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Names {
    Read,
    Write,
}

/// A struct's `Fields::KEYS` or its `WriteFields::KEYS` — `names`
/// saying which — and for each field it flattens a check at compile
/// time that the field keeps no `rest` and takes no key another field
/// before it takes (`Keys::refused`). `private` is the format crate's
/// `__private`, `of` names a type's impl over `life`; `ints` says the
/// format's keys may be integers.
///
/// The checks of a struct are constants beside its impl, and those of a
/// struct with type parameters, which no constant outside can name, a
/// statement for the struct's `read`, held where the type is built with its
/// parameters said (`cargo build`, not `cargo check`). Returned are the
/// constant `KEYS`, the checks beside the impl, and the statement.
#[allow(clippy::too_many_arguments)]
pub fn keys(
    c: &Container,
    fields: &[Field],
    private: &TokenStream2,
    life: &TokenStream2,
    of: impl Fn(&syn::Type, &TokenStream2) -> TokenStream2,
    ints: bool,
    tag: Option<&str>,
    names: Names,
) -> (TokenStream2, TokenStream2, TokenStream2) {
    // The keys the tag itself is read or written by, for an enum whose
    // impl is a variant's: the tag and its aliases read, the tag alone
    // written. The fields of a write's container are already its write
    // names, and no alias is written.
    let tag_own: Vec<String> = match (tag, names) {
        (Some(t), Names::Read) => std::iter::once(t.to_owned()).chain(c.tag_aliases.iter().cloned()).collect(),
        (Some(t), Names::Write) => vec![t.to_owned()],
        (None, _) => Vec::new(),
    };
    let read = fields.iter().filter(|f| f.is_keyed());
    let own: Vec<String> = tag_own.into_iter().chain(read
        .flat_map(|f| {
            let first = match (ints, f.key) {
                (true, Some(n)) => format!("\0{n}"),
                _ => f.name.clone(),
            };
            match names {
                Names::Read => std::iter::once(first).chain(f.aliases.iter().cloned()).collect::<Vec<_>>(),
                Names::Write => vec![first],
            }
        }))
        .collect();
    let flat: Vec<(&Field, &str)> = fields.iter().filter_map(|f| Some((f, f.flatten()?))).collect();
    let pairs = flat.iter().map(|(f, prefix)| {
        let of = of(&f.ty, life);
        quote! { (#prefix, &#of::KEYS) }
    });
    let rest = fields.iter().any(Field::rest);
    let konst = quote! {
        const KEYS: #private::Keys = #private::Keys { own: &[#(#own),*], flat: &[#(#pairs),*], rest: #rest, all: false };
    };
    if flat.is_empty() {
        return (konst, quote! {}, quote! {});
    }
    let generics = &c.input.generics;
    let written = names == Names::Write;
    let check = |outer: &TokenStream2, i: usize, f: &Field| {
        quote::quote_spanned! { f.member.span()=>
            if let ::core::option::Option::Some(__m) = #private::Keys::refused(&#outer::KEYS, #i, #written) {
                ::core::panic!("{}", __m.as_str())
            }
        }
    };
    if generics.type_params().next().is_some() || generics.const_params().next().is_some() {
        let outer = of(&syn::parse_quote! { Self }, life);
        let checks = flat.iter().enumerate().map(|(i, (f, _))| check(&outer, i, f));
        return (konst, quote! {}, quote! { const { #(#checks)* }; });
    }
    let name = &c.ident;
    let statics = generics.lifetimes().map(|_| quote! { 'static });
    let outer = of(&syn::parse_quote! { #name<#(#statics),*> }, &quote! { 'static });
    let checks = flat.iter().enumerate().map(|(i, (f, _))| {
        let check = check(&outer, i, f);
        quote::quote_spanned! { f.member.span()=> const _: () = #check; }
    });
    (konst, quote! { #(#checks)* }, quote! {})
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
/// `None`; the rest of the arguments are [`keys`]'.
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
                let msg = format!(
                    "the tag key `{tag}` is {what} by a flattened field of variant `{v}` too: {held}; \
                     rename the field or the tag"
                );
                checks.push(quote::quote_spanned! { v.span()=>
                    ::core::assert!(!#private::Keys::has_text(&#of::KEYS, #tag), #msg)
                });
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

/// The struct put together by `build`, given whether the container's
/// default `__d` is at hand, which is made only when a field that takes
/// from it is missing: a `skip`ped one, or one whose slot of those
/// [`Field::read_alone`] in order, `slots`, is `None`. The default runs
/// no code a document does not ask for.
pub fn with_default(
    default: Option<&syn::Expr>,
    fields: &[Field],
    slots: &[TokenStream2],
    build: impl Fn(bool) -> TokenStream2,
) -> TokenStream2 {
    let Some(e) = default else { return build(false) };
    let mut slots = slots.iter();
    let mut missing = Vec::new();
    for f in fields {
        let slot = f.read_alone().then(|| slots.next().expect("a slot of each field read alone"));
        match (f.default.is_some() || f.rest() || f.flatten().is_some(), slot) {
            (true, _) => {}
            (false, Some(s)) => missing.push(quote! { #s.is_none() }),
            (false, None) => {
                let with = build(true);
                return quote! {{ let __d: Self = #e; #with }};
            }
        }
    }
    if missing.is_empty() {
        return build(false);
    }
    let (with, without) = (build(true), build(false));
    quote! {
        if #(#missing)||* {
            let __d: Self = #e;
            #with
        } else {
            #without
        }
    }
}
