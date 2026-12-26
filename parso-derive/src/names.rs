//! The `rename_all` conventions, shared by every derive.
//!
//! A name converts as serde converts it: a field's words are cut at its
//! underscores, a variant's at its capitals, so `image_url` is `imageUrl`
//! and `LinearGradient` is `linear-gradient`. Two names coming to one
//! spelling are caught by the gates for duplicate names, which run on the
//! converted names. An explicit `#[parso(name = "…")]` always wins.

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Case {
    Lower,
    Upper,
    Pascal,
    Camel,
    Snake,
    ScreamingSnake,
    Kebab,
    ScreamingKebab,
}

/// The convention `rename_all = "…"` names, or `None` for a name that
/// is none of them.
pub fn parse_case(s: &str) -> Option<Case> {
    Some(match s {
        "lowercase" => Case::Lower,
        "UPPERCASE" => Case::Upper,
        "PascalCase" => Case::Pascal,
        "camelCase" => Case::Camel,
        "snake_case" => Case::Snake,
        "SCREAMING_SNAKE_CASE" => Case::ScreamingSnake,
        "kebab-case" => Case::Kebab,
        "SCREAMING-KEBAB-CASE" => Case::ScreamingKebab,
        _ => return None,
    })
}

/// `s` with its first character in lower case.
fn lower_first(s: &str) -> String {
    let mut c = s.chars();
    c.next().map(|f| f.to_ascii_lowercase().to_string() + c.as_str()).unwrap_or_default()
}

impl Case {
    /// A field's name, written in `snake_case`, by the convention.
    pub fn field(self, ident: &str) -> String {
        match self {
            Case::Lower | Case::Snake => ident.to_owned(),
            Case::Upper | Case::ScreamingSnake => ident.to_ascii_uppercase(),
            Case::Kebab => ident.replace('_', "-"),
            Case::ScreamingKebab => ident.to_ascii_uppercase().replace('_', "-"),
            Case::Pascal => {
                let mut out = String::new();
                for word in ident.split('_') {
                    let mut c = word.chars();
                    if let Some(f) = c.next() {
                        out.push(f.to_ascii_uppercase());
                        out.push_str(c.as_str());
                    }
                }
                out
            }
            Case::Camel => lower_first(&Case::Pascal.field(ident)),
        }
    }

    /// A variant's name, written in `PascalCase`, by the convention: a
    /// word starts at each capital.
    pub fn variant(self, ident: &str) -> String {
        let snake = || {
            let mut out = String::new();
            for (i, ch) in ident.char_indices() {
                if i > 0 && ch.is_uppercase() {
                    out.push('_');
                }
                out.push(ch.to_ascii_lowercase());
            }
            out
        };
        match self {
            Case::Pascal => ident.to_owned(),
            Case::Lower => ident.to_ascii_lowercase(),
            Case::Upper => ident.to_ascii_uppercase(),
            Case::Camel => lower_first(ident),
            Case::Snake => snake(),
            Case::ScreamingSnake => snake().to_ascii_uppercase(),
            Case::Kebab => snake().replace('_', "-"),
            Case::ScreamingKebab => snake().to_ascii_uppercase().replace('_', "-"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// What serde 1.0.229 names each of these under each convention, read
    /// off `serde_json::to_value` of a type derived with it.
    #[test]
    fn names_are_serdes() {
        let fields = ["image_url", "a__b", "x", "http2_server", "fooBar", "_lead", "trail_", "type"];
        let variants = ["LinearGradient", "A", "XMLResponse", "Http2Server", "Already_snake", "aLower", "ABC"];
        #[rustfmt::skip]
        let table: [(&str, [&str; 8], [&str; 7]); 8] = [
            ("lowercase", ["image_url", "a__b", "x", "http2_server", "fooBar", "_lead", "trail_", "type"],
                ["lineargradient", "a", "xmlresponse", "http2server", "already_snake", "alower", "abc"]),
            ("UPPERCASE", ["IMAGE_URL", "A__B", "X", "HTTP2_SERVER", "FOOBAR", "_LEAD", "TRAIL_", "TYPE"],
                ["LINEARGRADIENT", "A", "XMLRESPONSE", "HTTP2SERVER", "ALREADY_SNAKE", "ALOWER", "ABC"]),
            ("PascalCase", ["ImageUrl", "AB", "X", "Http2Server", "FooBar", "Lead", "Trail", "Type"],
                ["LinearGradient", "A", "XMLResponse", "Http2Server", "Already_snake", "aLower", "ABC"]),
            ("camelCase", ["imageUrl", "aB", "x", "http2Server", "fooBar", "lead", "trail", "type"],
                ["linearGradient", "a", "xMLResponse", "http2Server", "already_snake", "aLower", "aBC"]),
            ("snake_case", ["image_url", "a__b", "x", "http2_server", "fooBar", "_lead", "trail_", "type"],
                ["linear_gradient", "a", "x_m_l_response", "http2_server", "already_snake", "a_lower", "a_b_c"]),
            ("SCREAMING_SNAKE_CASE", ["IMAGE_URL", "A__B", "X", "HTTP2_SERVER", "FOOBAR", "_LEAD", "TRAIL_", "TYPE"],
                ["LINEAR_GRADIENT", "A", "X_M_L_RESPONSE", "HTTP2_SERVER", "ALREADY_SNAKE", "A_LOWER", "A_B_C"]),
            ("kebab-case", ["image-url", "a--b", "x", "http2-server", "fooBar", "-lead", "trail-", "type"],
                ["linear-gradient", "a", "x-m-l-response", "http2-server", "already-snake", "a-lower", "a-b-c"]),
            ("SCREAMING-KEBAB-CASE", ["IMAGE-URL", "A--B", "X", "HTTP2-SERVER", "FOOBAR", "-LEAD", "TRAIL-", "TYPE"],
                ["LINEAR-GRADIENT", "A", "X-M-L-RESPONSE", "HTTP2-SERVER", "ALREADY-SNAKE", "A-LOWER", "A-B-C"]),
        ];
        for (rule, f, v) in table {
            let case = parse_case(rule).unwrap();
            assert_eq!(fields.map(|n| case.field(n)), f, "{rule}");
            assert_eq!(variants.map(|n| case.variant(n)), v, "{rule}");
        }
    }
}
