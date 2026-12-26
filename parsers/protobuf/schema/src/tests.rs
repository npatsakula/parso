//! What a `.proto` is read as, and what it is refused for, said at the
//! file's line and column.

use crate::schema::{Kind, Paths, Schema, Ty};
use std::path::PathBuf;

/// `text` as a file of its own under a directory of the test's.
fn file(name: &str, text: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!("parso-schema-{}-{name}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(name);
    std::fs::write(&path, text).unwrap();
    path
}

fn load(name: &str, text: &str) -> Result<Schema, String> {
    let path = file(name, text);
    Schema::load(&path, name, &Paths { include: Vec::new() }).map_err(|e| e.render())
}

#[test]
fn a_file_is_its_messages_and_their_types_found() {
    let schema = load(
        "a.proto",
        r#"
        syntax = "proto3";
        package a.b;
        message Outer {
          message Inner { string s = 1; }
          Inner one = 1;
          repeated .a.b.Outer.Inner many = 2;
          map<string, Inner> by = 3;
          oneof pick { int32 n = 4; Outer self_ = 5; }
          // a keyword is a name where a name stands
          string package = 6;
        }
        "#,
    )
    .unwrap();
    let names: Vec<&str> = schema.defs.iter().map(|d| d.full.as_str()).collect();
    assert_eq!(names, [".a.b.Outer", ".a.b.Outer.Inner"]);
    let Kind::Message(outer) = &schema.defs[0].kind else { panic!() };
    assert_eq!(outer.fields[0].ty, Ty::Def(1));
    assert_eq!(outer.fields[1].ty, Ty::Def(1));
    assert!(matches!(&outer.fields[2].ty, Ty::Map(_, v) if **v == Ty::Def(1)));
    assert_eq!(outer.oneofs[0].fields[1].ty, Ty::Def(0));
    assert_eq!(outer.fields[3].name, "package");
}

#[test]
fn a_refusal_is_said_at_its_line_and_column() {
    let said = load("bad.proto", "syntax = \"proto3\";\nmessage M {\n  int32 a = 1\n}\n").unwrap_err();
    assert!(said.starts_with("bad.proto:4:1: "), "{said}");
    let said = load("t.proto", "syntax = \"proto3\";\nmessage M {\n  Nope a = 1;\n}\n").unwrap_err();
    assert!(said.starts_with("t.proto:3:3: no message or enum `Nope` is defined"), "{said}");
    assert!(said.contains(" 3 |   Nope a = 1;"), "{said}");
    let said = load("n.proto", "syntax = \"proto3\";\nmessage M { int32 a = 1; int32 b = 1; }\n").unwrap_err();
    assert!(said.starts_with("n.proto:2:26: two fields under the number 1: `a` and `b`"), "{said}");
    let said = load("e.proto", "syntax = \"proto3\";\nenum E { A = 1; }\n").unwrap_err();
    assert!(said.contains("a proto3 enum's first value is 0"), "{said}");
    let said = load("g.proto", "syntax = \"proto2\";\nmessage M { optional group G = 1 { optional int32 a = 2; } }\n").unwrap_err();
    assert!(said.contains("a group is not read"), "{said}");
    let said = load("i.proto", "syntax = \"proto3\";\nimport \"missing.proto\";\n").unwrap_err();
    assert!(said.starts_with("i.proto:2:1: `missing.proto` is in none of"), "{said}");
    let said = load("r.proto", "syntax = \"proto3\";\nmessage M { reserved 2 to 4; int32 a = 3; }\n").unwrap_err();
    assert!(said.contains("the number 3 is reserved"), "{said}");
    let said = load("x.proto", "syntax = \"proto3\";\nmessage M { int32 a = 19001; }\n").unwrap_err();
    assert!(said.contains("protobuf's own"), "{said}");
    let said = load("p.proto", "syntax = \"proto3\";\nmessage M { required int32 a = 1; }\n").unwrap_err();
    assert!(said.contains("proto3 has no `required`"), "{said}");
}

#[test]
fn the_well_known_types_read() {
    let schema = Schema::well_known().unwrap();
    let names: Vec<&str> = schema.defs.iter().map(|d| d.full.as_str()).collect();
    for name in [".google.protobuf.Timestamp", ".google.protobuf.Any", ".google.protobuf.Value", ".google.protobuf.NullValue", ".google.protobuf.BytesValue"] {
        assert!(names.contains(&name), "{name}: {names:?}");
    }
}

/// What a message of a oneof and a map is made into, printed for the
/// eye; held only to its shape.
#[test]
fn what_a_message_is_made_into() {
    let schema = load(
        "s.proto",
        "syntax = \"proto3\";\npackage demo;\nmessage Pet {\n  string name = 1;\n  map<string, uint32> toys = 2;\n  oneof kind {\n    string breed = 3;\n    Pet parent = 4;\n  }\n}\n",
    )
    .unwrap();
    let out = crate::emit::emit(
        &schema,
        &crate::emit::Options { owned: false, krate: quote::quote! { ::parso_protobuf }, well_known_here: false },
    )
    .to_string();
    if std::env::var_os("SHOW").is_some() {
        println!("{out}");
    }
    assert!(out.contains("pub struct Pet < 'a >"), "{out}");
    assert!(out.contains("pub toys : :: std :: collections :: BTreeMap < & 'a str , u32 >"), "{out}");
    assert!(out.contains("pub kind : :: core :: option :: Option < pet :: Kind < 'a > >"), "{out}");
    assert!(out.contains("Parent (:: std :: boxed :: Box < super :: super :: demo :: Pet < 'a > >)"), "{out}");
}

/// An open enum's variant for numbers it has no name for takes a name
/// none of its values has, however many of the likely ones they take.
#[test]
fn the_unrecognized_variant_is_named_apart() {
    let schema = load("u.proto", "syntax = \"proto3\";\nenum E { Unrecognized = 0; UnrecognizedValue = 1; UnrecognizedNumber = 2; }\n").unwrap();
    let options = crate::emit::Options { owned: false, krate: quote::quote! { ::parso_protobuf }, well_known_here: false };
    let out = crate::emit::emit(&schema, &options).to_string();
    assert!(out.contains("Unrecognized_ (i32)"), "{out}");
}

/// Two values whose variants would be one name are refused, both named.
#[test]
fn values_of_one_variant_name_are_refused() {
    let said = load("c.proto", "syntax = \"proto3\";\nenum E { FOO_BAR = 0; FooBar = 1; }\n").unwrap_err();
    assert!(said.starts_with("c.proto:2:23: `FooBar` and `FOO_BAR` are both the variant `FooBar`"), "{said}");
}
