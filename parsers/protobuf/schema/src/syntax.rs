//! A `.proto` file as parso reads it: one `parser!`, proto3 and proto2,
//! comments of both kinds, options of every form kept as text and
//! passed over but for those that change what is written.
//!
//! A keyword is a word where a name may stand: `string package = 2;` is
//! a field named `package`, so a name is [`Name`], any word. A type's
//! first word is a plain name, as the rules of a message's body begin
//! with keywords and a type must not be read as one of them.

use parso_macros::parser;

parser! {
    pub proto {
        let digit  = ['0'..='9'];
        let letter = ['a'..='z' 'A'..='Z' '_'];
        let exp    = ['e' 'E'] ['+' '-']? digit+;

        ws = [' ' '\t' '\n' '\r' '\u{b}' '\u{c}'];
        comment "//";
        comment "/*" "*/";

        Ident = letter ( letter | digit )*;
        Int   = ['1'..='9'] digit* | '0' ['x' 'X'] ['0'..='9' 'a'..='f' 'A'..='F']+ | '0' ['0'..='7']*;
        Float = digit+ '.' digit* exp? | '.' digit+ exp? | digit+ exp;
        Str   = '"' ( [^'"' '\\' '\n'] | '\\' [^'\n'] )* '"' | '\'' ( [^'\'' '\\' '\n'] | '\\' [^'\n'] )* '\'';

        start file;
        label Ident = "a name";
        label Int = "a number";
        label Float = "a number";
        label Str = "a string";

        rule file {
            items:item*
        }
        rule item {
            "syntax" "=" value:Str ";"              = "syntax",
            "edition" "=" value:Str ";"             = "edition",
            "import" kind:import_kind? path:Str ";" = "import",
            "package" name:full ";"                 = "package",
            option_stmt                             = "option",
            message                                 = "message",
            enum_def                                = "enum",
            service                                 = "service",
            extend                                  = "extend",
            ";"                                     = "empty",
        }
        rule import_kind {
            "weak"   = "weak",
            "public" = "public",
        }

        // A name, which a keyword may be.
        rule name {
            Ident        = "ident",
            "syntax"     = "syntax",
            "edition"    = "edition",
            "import"     = "import",
            "weak"       = "weak",
            "public"     = "public",
            "package"    = "package",
            "option"     = "option",
            "message"    = "message",
            "enum"       = "enum",
            "service"    = "service",
            "rpc"        = "rpc",
            "returns"    = "returns",
            "stream"     = "stream",
            "oneof"      = "oneof",
            "map"        = "map",
            "repeated"   = "repeated",
            "optional"   = "optional",
            "required"   = "required",
            "reserved"   = "reserved",
            "extensions" = "extensions",
            "extend"     = "extend",
            "group"      = "group",
            "to"         = "to",
            "max"        = "max",
        }
        // `a.b.c`, a package's or an option's.
        rule full {
            parts:sep1(name, ".")
        }
        // A type: from the root, `.a.b`, or looked up from where it is
        // said, `a.b`; the first word no keyword.
        rule type_ref {
            "." path:path = "absolute",
            path:path     = "relative",
        }
        rule path {
            first:Ident rest:("." name)*
        }

        rule option_stmt {
            "option" name:option_name "=" value:constant ";"
        }
        rule option_name {
            first:option_part rest:("." option_part)*
        }
        rule option_part {
            name                      = "name",
            "(" ext_name ")"          = "extension",
        }
        rule ext_name {
            "." full = "absolute",
            full     = "relative",
        }
        rule constant {
            full                      = "name",
            signed_int                = "int",
            Float                     = "float",
            sign Float                = "signed_float",
            "-" name                  = "minus_name",
            Str+                      = "str",
            "{" aggregate* "}"        = "aggregate",
        }
        rule sign {
            "-" = "minus",
            "+" = "plus",
        }
        rule signed_int {
            Int      = "plain",
            sign Int = "signed",
        }
        // An option's value in the text format, kept as written.
        rule aggregate {
            name                      = "name",
            Int                       = "int",
            Float                     = "float",
            Str                       = "str",
            ":"                       = "colon",
            ","                       = "comma",
            ";"                       = "semi",
            "."                       = "dot",
            "-"                       = "minus",
            "[" aggregate* "]"        = "list",
            "<" aggregate* ">"        = "angle",
            "{" aggregate* "}"        = "block",
        }
        rule options {
            "[" list:sep1(field_option, ",") "]"
        }
        rule field_option {
            name:option_name "=" value:constant
        }

        rule message {
            "message" name:name "{" body:member* "}"
        }
        rule member {
            field                                                                               = "field",
            "map" "<" key:type_ref "," value:type_ref ">" name:name "=" number:Int options:options? ";" = "map",
            "oneof" name:name "{" body:oneof_member* "}"                                        = "oneof",
            label:label? "group" name:name "=" number:Int options:options? "{" body:member* "}" = "group",
            message                                                                             = "message",
            enum_def                                                                            = "enum",
            option_stmt                                                                         = "option",
            "reserved" reserved ";"                                                             = "reserved",
            "extensions" ranges:sep1(range, ",") options:options? ";"                           = "extensions",
            extend                                                                              = "extend",
            ";"                                                                                 = "empty",
        }
        rule field {
            label:label? ty:type_ref name:name "=" number:Int options:options? ";"
        }
        rule label {
            "optional" = "optional",
            "repeated" = "repeated",
            "required" = "required",
        }
        rule oneof_member {
            field       = "field",
            option_stmt = "option",
            ";"         = "empty",
        }
        rule reserved {
            ranges:sep1(range, ",") = "ranges",
            names:sep1(Str, ",")    = "strings",
            idents:sep1(Ident, ",") = "names",
        }
        rule range {
            from:signed_int                         = "one",
            from:signed_int "to" to:signed_int      = "to",
            from:signed_int "to" "max"              = "to_max",
        }

        rule enum_def {
            "enum" name:name "{" body:enum_member* "}"
        }
        rule enum_member {
            name:Ident "=" number:signed_int options:options? ";"    = "value",
            option_stmt                                               = "option",
            "reserved" reserved ";"                                   = "reserved",
            ";"                                                       = "empty",
        }

        rule service {
            "service" name:name "{" body:service_member* "}"
        }
        rule service_member {
            "rpc" name:name "(" input_stream:streaming? input:type_ref ")"
                "returns" "(" output_stream:streaming? output:type_ref ")" end:rpc_end = "rpc",
            option_stmt                                                               = "option",
            ";"                                                                       = "empty",
        }
        rule streaming {
            "stream"
        }
        rule rpc_end {
            ";"                      = "semi",
            "{" body:rpc_member* "}" = "body",
        }
        rule rpc_member {
            option_stmt = "option",
            ";"         = "empty",
        }

        rule extend {
            "extend" ty:type_ref "{" body:member* "}"
        }
    }
}
