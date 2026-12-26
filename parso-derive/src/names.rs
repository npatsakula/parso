//! The `rename_all` conventions, shared by every derive.
//!
//! Segments are cut at underscores only, with no guessing at acronyms,
//! so that two fields coming to one spelling is arithmetic and the gates
//! for duplicate names, which run on the computed names, catch it. An
//! explicit `#[parso(name = "…")]` always wins.

#[derive(Clone, Copy, Debug)]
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

/// Converts an identifier by the convention. `None` when the
/// result would be empty (a field of just `_` separators).
pub fn convert_case(
    ident: &str,
    case: Case,
) -> Option<String> {
    let segments: Vec<&str> = ident
        .split('_')
        .filter(|s| !s.is_empty())
        .collect();
    if segments.is_empty() {
        return None;
    }
    let cap = |s: &str| -> String {
        let mut c = s.chars();
        match c.next() {
            Some(f) => f.to_uppercase().collect::<String>()
                + &c.as_str().to_lowercase(),
            None => String::new(),
        }
    };
    Some(match case {
        Case::Lower => segments.join("_").to_lowercase(),
        Case::Upper => segments.join("_").to_uppercase(),
        Case::Snake => segments
            .iter()
            .map(|s| s.to_lowercase())
            .collect::<Vec<_>>()
            .join("_"),
        Case::ScreamingSnake => segments
            .iter()
            .map(|s| s.to_uppercase())
            .collect::<Vec<_>>()
            .join("_"),
        Case::Kebab => segments.join("-").to_lowercase(),
        Case::ScreamingKebab => segments.join("-").to_uppercase(),
        Case::Pascal => segments
            .iter()
            .map(|s| cap(s))
            .collect::<Vec<_>>()
            .join(""),
        Case::Camel => {
            let mut out = String::new();
            for (k, s) in segments.iter().enumerate() {
                if k == 0 {
                    out.push_str(&s.to_lowercase());
                } else {
                    out.push_str(&cap(s));
                }
            }
            out
        }
    })
}
