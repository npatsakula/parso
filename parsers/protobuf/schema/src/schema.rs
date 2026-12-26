//! What a set of `.proto` files says: each read by [`crate::syntax`],
//! its imports found and read, every message and enum a [`Def`] under
//! its full name, and every type a field names looked up.
//!
//! A refusal is an [`Error`]: the file it is in and the error, which
//! has its span in that file's text.

use crate::syntax::proto as tree;
use parso_core::error::Error as Said;
use std::collections::HashMap;
use std::ops::Range;
use std::path::{Path, PathBuf};

/// A refusal, in the file it is said of.
#[derive(Debug)]
pub struct Error {
    /// The file's name, as an import or the macro said it; `None` where
    /// the refusal is of no file.
    pub file: Option<String>,
    /// The file's text.
    pub text: String,
    pub error: Said,
}

impl Error {
    fn none(message: impl std::fmt::Display) -> Error {
        Error { file: None, text: String::new(), error: Said::custom(message) }
    }

    /// `path:line:col: message`, and the line drawn under it.
    pub fn render(&self) -> String {
        let Some(name) = &self.file else { return self.error.message() };
        let message = self.error.message();
        let Some(span) = self.error.span() else { return format!("{name}: {message}") };
        let at = parso_core::error::line_col(self.text.as_bytes(), span.start);
        let drawn = parso_core::diagnostic::render(&self.error, &self.text, name, &parso_core::diagnostic::Config::ascii());
        format!("{name}:{}:{}: {message}\n{drawn}", at.line, at.column)
    }
}

/// `proto2` or `proto3`: what a field with no label is, and whether an
/// enum is open.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Syntax {
    Proto2,
    Proto3,
}

/// One file read.
#[derive(Debug)]
pub struct File {
    /// As the import says it, or the macro.
    pub name: String,
    /// Where it was found on disk; `None` for a well-known type's.
    pub path: Option<PathBuf>,
    pub text: String,
    pub syntax: Syntax,
    pub package: Vec<String>,
    /// A well-known type's, whose Rust is `parso_protobuf::wkt`'s and
    /// not made again.
    pub well_known: bool,
    pub services: Vec<Service>,
}

#[derive(Debug)]
pub struct Service {
    pub name: String,
    pub rpcs: Vec<Rpc>,
}

#[derive(Debug)]
pub struct Rpc {
    pub name: String,
    /// A message, [`Ty::Def`] once looked up.
    pub input: Ty,
    pub output: Ty,
    pub client_streaming: bool,
    pub server_streaming: bool,
}

/// A scalar type, by its word in a `.proto`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Scalar {
    Double,
    Float,
    Int32,
    Int64,
    Uint32,
    Uint64,
    Sint32,
    Sint64,
    Fixed32,
    Fixed64,
    Sfixed32,
    Sfixed64,
    Bool,
    String,
    Bytes,
}

impl Scalar {
    fn of(word: &str) -> Option<Scalar> {
        Some(match word {
            "double" => Scalar::Double,
            "float" => Scalar::Float,
            "int32" => Scalar::Int32,
            "int64" => Scalar::Int64,
            "uint32" => Scalar::Uint32,
            "uint64" => Scalar::Uint64,
            "sint32" => Scalar::Sint32,
            "sint64" => Scalar::Sint64,
            "fixed32" => Scalar::Fixed32,
            "fixed64" => Scalar::Fixed64,
            "sfixed32" => Scalar::Sfixed32,
            "sfixed64" => Scalar::Sfixed64,
            "bool" => Scalar::Bool,
            "string" => Scalar::String,
            "bytes" => Scalar::Bytes,
            _ => return None,
        })
    }

    /// Whether it is bytes under a length, never packed.
    pub fn is_len(self) -> bool {
        matches!(self, Scalar::String | Scalar::Bytes)
    }
}

/// What a field holds.
#[derive(Clone, Debug, PartialEq)]
pub enum Ty {
    Scalar(Scalar),
    /// A message or an enum, by its index in [`Schema::defs`], once
    /// looked up.
    Def(usize),
    /// A name not yet looked up, as written, and where.
    Named(String, Range<usize>),
    Map(Scalar, Box<Ty>),
}

/// What a field says of its presence and number.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Label {
    /// proto3 with no label: written where it is not zero.
    Implicit,
    /// `optional`, and `required`, which is written as one where it is
    /// there: the field says whether it is.
    Optional,
    Repeated,
}

#[derive(Clone, Debug)]
pub struct Field {
    pub name: String,
    pub number: u32,
    pub label: Label,
    pub ty: Ty,
    /// `[packed = …]`, where it is said.
    pub packed: Option<bool>,
    pub at: Range<usize>,
}

#[derive(Clone, Debug)]
pub struct Oneof {
    pub name: String,
    pub fields: Vec<Field>,
}

#[derive(Clone, Debug)]
pub struct Message {
    pub fields: Vec<Field>,
    pub oneofs: Vec<Oneof>,
}

#[derive(Clone, Debug)]
pub struct Enum {
    /// Each name and its number, aliases after the name they alias.
    pub values: Vec<(String, i32)>,
    /// proto2's: a number it has no name for is refused.
    pub closed: bool,
}

#[derive(Clone, Debug)]
pub enum Kind {
    Message(Message),
    Enum(Enum),
}

/// A message or an enum, at its full name.
#[derive(Clone, Debug)]
pub struct Def {
    /// `.pkg.Outer.Inner`.
    pub full: String,
    /// Its name.
    pub name: String,
    pub file: usize,
    /// The names it is nested in from the package down: the messages
    /// around it.
    pub outer: Vec<String>,
    pub kind: Kind,
    pub at: Range<usize>,
}

/// Every file read and every message and enum in them.
#[derive(Debug, Default)]
pub struct Schema {
    pub files: Vec<File>,
    pub defs: Vec<Def>,
    /// The files [`Schema::load`] was asked for, by index.
    pub roots: Vec<usize>,
}

/// The well-known types, `import "google/protobuf/….proto"`, which are
/// `parso_protobuf::wkt`'s: their text, by the name an import says.
pub const WELL_KNOWN: &[(&str, &str)] = &[
    ("google/protobuf/any.proto", include_str!("../proto/google/protobuf/any.proto")),
    ("google/protobuf/duration.proto", include_str!("../proto/google/protobuf/duration.proto")),
    ("google/protobuf/empty.proto", include_str!("../proto/google/protobuf/empty.proto")),
    ("google/protobuf/field_mask.proto", include_str!("../proto/google/protobuf/field_mask.proto")),
    ("google/protobuf/struct.proto", include_str!("../proto/google/protobuf/struct.proto")),
    ("google/protobuf/timestamp.proto", include_str!("../proto/google/protobuf/timestamp.proto")),
    ("google/protobuf/wrappers.proto", include_str!("../proto/google/protobuf/wrappers.proto")),
];

/// Where the files are looked for.
pub struct Paths {
    /// Directories an import is looked for in, after the importing
    /// file's own and the root file's.
    pub include: Vec<PathBuf>,
}

impl Schema {
    /// Reads `root`, a path on disk, and every file it imports, each
    /// looked for beside the file that imports it, beside the root, then
    /// in each of `paths.include`; a well-known type's import is
    /// `parso_protobuf::wkt`'s. `shown` is what the root is called in
    /// a refusal.
    pub fn load(root: &Path, shown: &str, paths: &Paths) -> Result<Schema, Error> {
        let mut schema = Schema::default();
        let text = std::fs::read_to_string(root).map_err(|e| Error::none(format!("cannot read `{}`: {e}", root.display())))?;
        let index = schema.read(shown.to_string(), Some(root.to_path_buf()), text, false, paths)?;
        schema.roots.push(index);
        schema.resolve()?;
        Ok(schema)
    }

    /// The well-known types alone, each file a root: what
    /// `parso_protobuf::wkt` is made of.
    pub fn well_known() -> Result<Schema, Error> {
        let mut schema = Schema::default();
        let paths = Paths { include: Vec::new() };
        for (name, text) in WELL_KNOWN {
            let index = schema.read(name.to_string(), None, text.to_string(), false, &paths)?;
            schema.roots.push(index);
        }
        schema.resolve()?;
        Ok(schema)
    }

    /// Reads one file and what it imports: its index.
    fn read(&mut self, name: String, path: Option<PathBuf>, text: String, well_known: bool, paths: &Paths) -> Result<usize, Error> {
        let index = self.files.len();
        let parsed = match tree::parse(&text) {
            Ok(parsed) => parsed,
            Err(error) => return Err(Error { file: Some(name), text, error }),
        };
        let at = |error: Said| Error { file: Some(name.clone()), text: text.clone(), error };
        let mut file = File { name: name.clone(), path: path.clone(), text: text.clone(), syntax: Syntax::Proto2, package: Vec::new(), well_known, services: Vec::new() };
        let mut imports: Vec<(String, Range<usize>)> = Vec::new();
        let mut seen_package = false;
        for item in &parsed.items {
            match &item.kind {
                tree::ItemKind::Syntax { value } => {
                    let said = unquote(value);
                    file.syntax = match said.as_str() {
                        "proto2" => Syntax::Proto2,
                        "proto3" => Syntax::Proto3,
                        _ => return Err(at(Said::custom(format!("`syntax` is \"proto2\" or \"proto3\", not {value}")).with_span(item.span().range()))),
                    };
                }
                tree::ItemKind::Edition { .. } => {
                    return Err(at(Said::custom("editions are not read: say `syntax = \"proto3\";` or `\"proto2\"`").with_span(item.span().range())));
                }
                tree::ItemKind::Import { path, .. } => imports.push((unquote(path), item.span().range())),
                tree::ItemKind::Package { name: full } => {
                    if std::mem::replace(&mut seen_package, true) {
                        return Err(at(Said::custom("a file has one `package`").with_span(item.span().range())));
                    }
                    file.package = dotted(&text, full.span().range()).split('.').map(str::to_string).collect();
                }
                _ => {}
            }
        }
        self.files.push(file);

        // What it defines, under its package.
        let prefix: String = self.files[index].package.iter().map(|p| format!(".{p}")).collect();
        let syntax = self.files[index].syntax;
        let mut cx = Lower { text: &text, file: index, syntax, defs: &mut self.defs };
        for item in &parsed.items {
            match &item.kind {
                tree::ItemKind::Message(message) => cx.message(message, &prefix, &[]).map_err(at)?,
                tree::ItemKind::Enum(def) => cx.enumeration(def, &prefix, &[]).map_err(at)?,
                tree::ItemKind::Service(service) => {
                    let lowered = cx.service(service).map_err(at)?;
                    self.files[index].services.push(lowered);
                }
                _ => {}
            }
        }

        for (import, span) in imports {
            if self.files.iter().any(|f| f.name == import) {
                continue;
            }
            if let Some((_, text)) = WELL_KNOWN.iter().find(|(name, _)| *name == import) {
                self.read(import, None, text.to_string(), true, paths)?;
                continue;
            }
            let mut dirs: Vec<PathBuf> = Vec::new();
            if let Some(dir) = path.as_ref().and_then(|p| p.parent()) {
                dirs.push(dir.to_path_buf());
            }
            if let Some(dir) = self.roots.first().and_then(|r| self.files[*r].path.as_ref()).and_then(|p| p.parent()) {
                dirs.push(dir.to_path_buf());
            }
            dirs.extend(paths.include.iter().cloned());
            let found = dirs.iter().map(|dir| dir.join(&import)).find(|p| p.is_file());
            let Some(found) = found else {
                let looked: Vec<String> = dirs.iter().map(|d| format!("`{}`", d.display())).collect();
                return Err(at(Said::custom(format!("`{import}` is in none of {}", looked.join(", "))).with_span(span)));
            };
            let read = std::fs::read_to_string(&found).map_err(|e| at(Said::custom(format!("cannot read `{}`: {e}", found.display())).with_span(span.clone())))?;
            self.read(import, Some(found), read, false, paths)?;
        }
        Ok(index)
    }

    /// Every name a field or an rpc says, looked up from where it is
    /// said; every field's number and name held to its message's.
    fn resolve(&mut self) -> Result<(), Error> {
        // Every name once, the first of two of one name refused.
        let mut names: HashMap<String, usize> = HashMap::with_capacity(self.defs.len());
        for (i, def) in self.defs.iter().enumerate() {
            if let Some(&first) = names.get(&def.full) {
                let message = format!("`{}` is defined twice, first in `{}`", &def.full[1..], self.files[self.defs[first].file].name);
                return Err(self.error(def.file, Said::custom(message).with_span(def.at.clone())));
            }
            names.insert(def.full.clone(), i);
        }
        let lookup = |scope: &str, name: &str| -> Option<usize> {
            if name.starts_with('.') {
                return names.get(name).copied();
            }
            // Innermost scope first.
            let mut full = String::with_capacity(scope.len() + 1 + name.len());
            let mut scope = scope;
            loop {
                full.clear();
                full.push_str(scope);
                full.push('.');
                full.push_str(name);
                if let Some(&i) = names.get(&full) {
                    return Some(i);
                }
                scope = &scope[..scope.rfind('.')?];
            }
        };
        let resolve_ty = |ty: &mut Ty, scope: &str| -> Result<(), (String, Range<usize>)> {
            let named = match ty {
                Ty::Named(name, at) => Some((name.clone(), at.clone())),
                Ty::Map(_, value) => match &**value {
                    Ty::Named(name, at) => Some((name.clone(), at.clone())),
                    _ => None,
                },
                _ => None,
            };
            let Some((name, at)) = named else { return Ok(()) };
            let Some(found) = lookup(scope, &name) else {
                return Err((format!("no message or enum `{name}` is defined"), at));
            };
            match ty {
                Ty::Map(_, value) => **value = Ty::Def(found),
                _ => *ty = Ty::Def(found),
            }
            Ok(())
        };
        for i in 0..self.defs.len() {
            let scope = self.defs[i].full.clone();
            let file = self.defs[i].file;
            if let Kind::Message(message) = &mut self.defs[i].kind {
                let mut fields: Vec<&mut Field> = message.fields.iter_mut().collect();
                fields.extend(message.oneofs.iter_mut().flat_map(|o| o.fields.iter_mut()));
                for field in fields {
                    if let Err((said, at)) = resolve_ty(&mut field.ty, &scope) {
                        return Err(Error { file: Some(self.files[file].name.clone()), text: self.files[file].text.clone(), error: Said::custom(said).with_span(at) });
                    }
                }
            }
        }
        // An rpc's types, from the package.
        for f in 0..self.files.len() {
            let scope: String = self.files[f].package.iter().map(|p| format!(".{p}")).collect();
            let mut found: Vec<(usize, usize, bool, usize)> = Vec::new();
            for (s, service) in self.files[f].services.iter().enumerate() {
                for (r, rpc) in service.rpcs.iter().enumerate() {
                    for (side, ty) in [(true, &rpc.input), (false, &rpc.output)] {
                        let Ty::Named(name, at) = ty else { continue };
                        let Some(def) = lookup(&scope, name) else {
                            return Err(self.error(f, Said::custom(format!("no message `{name}` is defined")).with_span(at.clone())));
                        };
                        if !matches!(self.defs[def].kind, Kind::Message(_)) {
                            return Err(self.error(f, Said::custom(format!("`{name}` is an enum: an rpc takes and gives a message")).with_span(at.clone())));
                        }
                        found.push((s, r, side, def));
                    }
                }
            }
            for (s, r, side, def) in found {
                let rpc = &mut self.files[f].services[s].rpcs[r];
                *(if side { &mut rpc.input } else { &mut rpc.output }) = Ty::Def(def);
            }
        }
        // A map's key and a packed field's type.
        for def in &self.defs {
            let Kind::Message(message) = &def.kind else { continue };
            for field in message.fields.iter().chain(message.oneofs.iter().flat_map(|o| &o.fields)) {
                if field.packed == Some(true) && (field.label != Label::Repeated || matches!(field.ty, Ty::Scalar(s) if s.is_len()) || matches!(field.ty, Ty::Def(d) if matches!(self.defs[d].kind, Kind::Message(_)))) {
                    return Err(self.error(def.file, Said::custom("only a repeated field of numbers is packed").with_span(field.at.clone())));
                }
            }
        }
        Ok(())
    }

    fn error(&self, file: usize, error: Said) -> Error {
        Error { file: Some(self.files[file].name.clone()), text: self.files[file].text.clone(), error }
    }
}

/// The text of `span`, the layout and comments in it left out: a name
/// written `a . b` is `a.b`.
fn dotted(text: &str, span: Range<usize>) -> String {
    let mut out = String::new();
    let mut rest = &text[span];
    while !rest.is_empty() {
        if let Some(after) = rest.strip_prefix("//") {
            rest = after.split_once('\n').map_or("", |(_, r)| r);
        } else if let Some(after) = rest.strip_prefix("/*") {
            rest = after.split_once("*/").map_or("", |(_, r)| r);
        } else {
            let c = rest.chars().next().unwrap();
            if !c.is_whitespace() {
                out.push(c);
            }
            rest = &rest[c.len_utf8()..];
        }
    }
    out
}

/// A string literal's text: its quotes off, its escapes read.
fn unquote(literal: &str) -> String {
    let inner = &literal[1..literal.len() - 1];
    let mut out = String::new();
    let mut chars = inner.chars().peekable();
    while let Some(c) = chars.next() {
        if c != '\\' {
            out.push(c);
            continue;
        }
        match chars.next() {
            Some('n') => out.push('\n'),
            Some('t') => out.push('\t'),
            Some('r') => out.push('\r'),
            Some('0'..='7') | Some('x') | Some('X') | Some('u') | Some('U') => out.push('\u{FFFD}'),
            Some(other) => out.push(other),
            None => {}
        }
    }
    out
}

/// A number as a `.proto` writes it: decimal, `0x` hex, `0` octal.
fn number(text: &str) -> Option<i64> {
    if let Some(hex) = text.strip_prefix("0x").or_else(|| text.strip_prefix("0X")) {
        i64::from_str_radix(hex, 16).ok()
    } else if text.len() > 1 && text.starts_with('0') {
        i64::from_str_radix(&text[1..], 8).ok()
    } else {
        text.parse().ok()
    }
}

fn signed(n: &tree::SignedInt) -> Option<i64> {
    match &n.kind {
        tree::SignedIntKind::Plain(text) => number(text),
        tree::SignedIntKind::Signed(sign, text) => {
            let n = number(text)?;
            Some(match sign.kind {
                tree::SignKind::Minus => -n,
                tree::SignKind::Plus => n,
            })
        }
    }
}

/// The lowering of one file's tree.
struct Lower<'a> {
    text: &'a str,
    file: usize,
    syntax: Syntax,
    defs: &'a mut Vec<Def>,
}

/// The largest field number, and the numbers no field may have.
const MAX_FIELD: i64 = (1 << 29) - 1;
const RESERVED_FIELDS: Range<i64> = 19000..20000;

impl Lower<'_> {
    fn name(&self, name: &tree::Name) -> String {
        self.text[name.span().range()].to_string()
    }

    fn message(&mut self, message: &tree::Message, scope: &str, outer: &[String]) -> Result<(), Said> {
        let name = self.name(&message.name);
        let full = format!("{scope}.{name}");
        let slot = self.defs.len();
        self.defs.push(Def {
            full: full.clone(),
            name: name.clone(),
            file: self.file,
            outer: outer.to_vec(),
            kind: Kind::Message(Message { fields: Vec::new(), oneofs: Vec::new() }),
            at: message.name.span().range(),
        });
        let mut inner = outer.to_vec();
        inner.push(name.clone());
        let (mut fields, mut oneofs) = (Vec::new(), Vec::new());
        let mut reserved: (Vec<(i64, i64)>, Vec<String>) = (Vec::new(), Vec::new());
        for member in &message.body {
            match &member.kind {
                tree::MemberKind::Field(field) => fields.push(self.field(field, false)?),
                tree::MemberKind::Map { key, value, name, number, options } => {
                    let at = member.span().range();
                    let key_ty = self.ty(key);
                    let Ty::Scalar(key_scalar) = key_ty else {
                        return Err(Said::custom("a map's key is an integer, a `bool` or a `string`").with_span(key.span().range()));
                    };
                    if matches!(key_scalar, Scalar::Double | Scalar::Float | Scalar::Bytes) {
                        return Err(Said::custom("a map's key is an integer, a `bool` or a `string`").with_span(key.span().range()));
                    }
                    let packed = self.packed(options.as_ref())?;
                    if packed.is_some() {
                        return Err(Said::custom("a map is never packed").with_span(at));
                    }
                    fields.push(Field {
                        name: self.name(name),
                        number: self.field_number(number, &at)?,
                        label: Label::Repeated,
                        ty: Ty::Map(key_scalar, Box::new(self.ty(value))),
                        packed: None,
                        at,
                    });
                }
                tree::MemberKind::Oneof { name, body } => {
                    let mut oneof = Oneof { name: self.name(name), fields: Vec::new() };
                    for member in body {
                        if let tree::OneofMemberKind::Field(field) = &member.kind {
                            oneof.fields.push(self.field(field, true)?);
                        }
                    }
                    if oneof.fields.is_empty() {
                        return Err(Said::custom("a `oneof` has at least one field").with_span(member.span().range()));
                    }
                    oneofs.push(oneof);
                }
                tree::MemberKind::Group { .. } => {
                    return Err(Said::custom("a group is not read: say a message and a field of it").with_span(member.span().range()));
                }
                tree::MemberKind::Message(nested) => self.message(nested, &full, &inner)?,
                tree::MemberKind::Enum(nested) => self.enumeration(nested, &full, &inner)?,
                tree::MemberKind::Reserved(what) => self.reserved(what, &mut reserved)?,
                tree::MemberKind::Option(_)
                | tree::MemberKind::Extensions { .. }
                | tree::MemberKind::Extend(_)
                | tree::MemberKind::Empty => {}
            }
        }
        // Each number and each name once, none reserved.
        let all: Vec<&Field> = fields.iter().chain(oneofs.iter().flat_map(|o: &Oneof| &o.fields)).collect();
        for (i, field) in all.iter().enumerate() {
            if let Some(first) = all[..i].iter().find(|f| f.number == field.number) {
                return Err(Said::custom(format!("two fields under the number {}: `{}` and `{}`", field.number, first.name, field.name)).with_span(field.at.clone()));
            }
            if all[..i].iter().any(|f| f.name == field.name) {
                return Err(Said::custom(format!("two fields named `{}`", field.name)).with_span(field.at.clone()));
            }
            let n = i64::from(field.number);
            if reserved.0.iter().any(|(from, to)| (*from..=*to).contains(&n)) {
                return Err(Said::custom(format!("the number {n} is reserved")).with_span(field.at.clone()));
            }
            if reserved.1.contains(&field.name) {
                return Err(Said::custom(format!("the name `{}` is reserved", field.name)).with_span(field.at.clone()));
            }
        }
        self.defs[slot].kind = Kind::Message(Message { fields, oneofs });
        Ok(())
    }

    fn reserved(&self, what: &tree::Reserved, out: &mut (Vec<(i64, i64)>, Vec<String>)) -> Result<(), Said> {
        match &what.kind {
            tree::ReservedKind::Ranges { ranges } => {
                for range in ranges {
                    let bad = || Said::custom("a number too big for a field").with_span(range.span().range());
                    let (from, to) = match &range.kind {
                        tree::RangeKind::One { from } => {
                            let n = signed(from).ok_or_else(bad)?;
                            (n, n)
                        }
                        tree::RangeKind::To { from, to } => (signed(from).ok_or_else(bad)?, signed(to).ok_or_else(bad)?),
                        tree::RangeKind::ToMax { from } => (signed(from).ok_or_else(bad)?, i64::MAX),
                    };
                    out.0.push((from, to));
                }
            }
            tree::ReservedKind::Strings { names } => out.1.extend(names.iter().map(|n| unquote(n))),
            tree::ReservedKind::Names { idents } => out.1.extend(idents.iter().map(|n| n.to_string())),
        }
        Ok(())
    }

    fn field_number(&self, number: &str, at: &Range<usize>) -> Result<u32, Said> {
        let n = self::number(number).unwrap_or(-1);
        if !(1..=MAX_FIELD).contains(&n) {
            return Err(Said::custom(format!("a field's number is from 1 to {MAX_FIELD}, not {number}")).with_span(at.clone()));
        }
        if RESERVED_FIELDS.contains(&n) {
            return Err(Said::custom(format!("the numbers 19000 to 19999 are protobuf's own, and {n} is one")).with_span(at.clone()));
        }
        Ok(n as u32)
    }

    fn field(&mut self, field: &tree::Field, in_oneof: bool) -> Result<Field, Said> {
        let at = field.span().range();
        let label = match (&field.label, self.syntax) {
            (Some(label), _) if in_oneof => {
                return Err(Said::custom("a field of a `oneof` has no label").with_span(label.span().range()));
            }
            (None, _) if in_oneof => Label::Optional,
            (Some(label), _) => match label.kind {
                tree::LabelKind::Repeated => Label::Repeated,
                tree::LabelKind::Optional | tree::LabelKind::Required => Label::Optional,
            },
            (None, Syntax::Proto3) => Label::Implicit,
            (None, Syntax::Proto2) => {
                return Err(Said::custom("a proto2 field says `optional`, `required` or `repeated`").with_span(at));
            }
        };
        if let (Some(label), Syntax::Proto3) = (&field.label, self.syntax)
            && label.kind == tree::LabelKind::Required
        {
            return Err(Said::custom("proto3 has no `required`").with_span(label.span().range()));
        }
        let packed = self.packed(field.options.as_ref())?;
        Ok(Field { name: self.name(&field.name), number: self.field_number(field.number, &at)?, label, ty: self.ty(&field.ty), packed, at })
    }

    /// `[packed = true]` or `false`, where the options say it.
    fn packed(&self, options: Option<&tree::Options>) -> Result<Option<bool>, Said> {
        let Some(options) = options else { return Ok(None) };
        let mut packed = None;
        for option in &options.list {
            if dotted(self.text, option.name.span().range()) != "packed" {
                continue;
            }
            packed = Some(match dotted(self.text, option.value.span().range()).as_str() {
                "true" => true,
                "false" => false,
                _ => return Err(Said::custom("`packed` is `true` or `false`").with_span(option.value.span().range())),
            });
        }
        Ok(packed)
    }

    fn ty(&self, ty: &tree::TypeRef) -> Ty {
        let written = dotted(self.text, ty.span().range());
        match Scalar::of(&written) {
            Some(scalar) => Ty::Scalar(scalar),
            None => Ty::Named(written, ty.span().range()),
        }
    }

    fn enumeration(&mut self, def: &tree::EnumDef, scope: &str, outer: &[String]) -> Result<(), Said> {
        let name = self.name(&def.name);
        let mut values: Vec<(String, i32, Range<usize>)> = Vec::new();
        let mut alias = false;
        for member in &def.body {
            match &member.kind {
                tree::EnumMemberKind::Value { name, number, .. } => {
                    let at = member.span().range();
                    let n = signed(number).filter(|n| i32::try_from(*n).is_ok());
                    let Some(n) = n else {
                        return Err(Said::custom("an enum's number is an `int32`").with_span(number.span().range()));
                    };
                    if values.iter().any(|(v, _, _)| v == name) {
                        return Err(Said::custom(format!("two values named `{name}`")).with_span(at));
                    }
                    values.push((name.to_string(), n as i32, at));
                }
                tree::EnumMemberKind::Option(option) => {
                    if dotted(self.text, option.name.span().range()) == "allow_alias" {
                        alias = dotted(self.text, option.value.span().range()) == "true";
                    }
                }
                tree::EnumMemberKind::Reserved(_) | tree::EnumMemberKind::Empty => {}
            }
        }
        if values.is_empty() {
            return Err(Said::custom("an enum has at least one value").with_span(def.name.span().range()));
        }
        if self.syntax == Syntax::Proto3 && values[0].1 != 0 {
            return Err(Said::custom("a proto3 enum's first value is 0, the default").with_span(values[0].2.clone()));
        }
        if !alias {
            for (i, (name, n, at)) in values.iter().enumerate() {
                if let Some((first, _, _)) = values[..i].iter().find(|(_, m, _)| m == n) {
                    return Err(Said::custom(format!("`{name}` has the number of `{first}`, {n}: say `option allow_alias = true;` for two names of one number")).with_span(at.clone()));
                }
            }
        }
        // A value is a variant where it is the first of its number.
        let pairs: Vec<(String, i32)> = values.iter().map(|(v, n, _)| (v.clone(), *n)).collect();
        let variants = crate::emit::variant_names(&name, &pairs);
        let first = |i: usize| !values[..i].iter().any(|(_, n, _)| *n == values[i].1);
        for (i, (value, _, at)) in values.iter().enumerate().filter(|&(i, _)| first(i)) {
            if let Some(j) = (0..i).find(|&j| first(j) && variants[j] == variants[i]) {
                let said = format!("`{value}` and `{}` are both the variant `{}`", values[j].0, variants[i]);
                return Err(Said::custom(said).with_span(at.clone()));
            }
        }
        self.defs.push(Def {
            full: format!("{scope}.{name}"),
            name,
            file: self.file,
            outer: outer.to_vec(),
            kind: Kind::Enum(Enum { values: values.into_iter().map(|(n, v, _)| (n, v)).collect(), closed: self.syntax == Syntax::Proto2 }),
            at: def.name.span().range(),
        });
        Ok(())
    }

    fn service(&mut self, service: &tree::Service) -> Result<Service, Said> {
        let mut rpcs = Vec::new();
        for member in &service.body {
            if let tree::ServiceMemberKind::Rpc { name, input_stream, input, output_stream, output, .. } = &member.kind {
                let ty = |ty: &tree::TypeRef| match self.ty(ty) {
                    Ty::Scalar(_) => Err(Said::custom("an rpc takes and gives a message").with_span(ty.span().range())),
                    ty => Ok(ty),
                };
                rpcs.push(Rpc {
                    name: self.name(name),
                    input: ty(input)?,
                    output: ty(output)?,
                    client_streaming: input_stream.is_some(),
                    server_streaming: output_stream.is_some(),
                });
            }
        }
        Ok(Service { name: self.name(&service.name), rpcs })
    }
}
