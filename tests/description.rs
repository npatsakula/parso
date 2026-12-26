//! What a parser of text exports: `description!`, beside the module's
//! other names. A parser that includes one (a `use` naming it, read by
//! `parser_with` at run time) will invoke it with a callback of its
//! own, and the callback is fed the crate the description is of, the
//! description's tokens, and whatever the invocation gave beside the
//! callback — the export half of the include lane. A parser over bytes
//! exports nothing: nothing includes one.

#![cfg(feature = "macros")]

parso::parser! {
    pub calc {
        ws  = [' ' '\n'];
        Num = ['0'..='9']+;
        start expr;
        rule expr {
            expr "+" Num = "add",
            Num          = "num",
        }
    }
}

// A private parser of text exports within the crate: the re-export is
// `pub(crate)`, and no name of the crate's root is made.
parso::parser! {
    quiet {
        ws = [' '];
        Id = ['a'..='z']+;
        start s;
        rule s { Id = "id", }
    }
}

/// What `description!` fed its callback: the crate the description is
/// of and the description's tokens, caught as text — the name of what
/// catches them is what the invocation gave beside the callback.
macro_rules! __fed {
    (@included $of:literal { $($dsl:tt)* } $as:ident) => {
        pub(crate) mod $as {
            pub(crate) const OF: &str = $of;
            pub(crate) const DSL: &str = stringify!($($dsl)*);
        }
    };
}

calc::description!((__fed!) calc_fed);
quiet::description!((__fed!) quiet_fed);

#[test]
fn a_pub_parser_of_text_feeds_the_callback_its_description() {
    // What was fed back is the description the parser was given: read
    // as text, the same parser as the module's own `DSL`.
    let fed = parso::dsl::text::parser(calc_fed::DSL).expect("what was fed back is a description");
    let own = parso::dsl::text::parser(calc::DSL).expect("the module's DSL is a description");
    assert_eq!(fed, own);
    // The crate the description is of, and what was given: `calc_fed`,
    // the name of what caught them.
    assert_eq!(calc_fed::OF, "parso");
    assert!(calc_fed::DSL.contains("rule expr"), "{}", calc_fed::DSL);
}

#[test]
fn a_private_parser_of_text_exports_within_the_crate() {
    let fed = parso::dsl::text::parser(quiet_fed::DSL).expect("what was fed back is a description");
    let own = parso::dsl::text::parser(quiet::DSL).expect("the module's DSL is a description");
    assert_eq!(fed, own);
    assert_eq!(quiet_fed::OF, "parso");
}
