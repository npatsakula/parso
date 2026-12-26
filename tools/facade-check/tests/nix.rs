//! Nix through the facade alone: the parser `parso::nix` serves — a
//! `parser!` of the Nix language, its typed tree, its recovering parse and
//! its lossless tree — reached as `parso::nix`, this crate depending on no
//! `parso-nix`.

#[test]
fn nix_parses_recovers_and_keeps_its_tree_through_the_facade() {
    use parso::nix::syntax::Expr;
    let text = "let a = 1; in a + 2 # a comment nothing loses\n";
    let expr: Expr<'_> = parso::nix::parse(text).unwrap();
    assert!(format!("{expr:?}").contains("Add("), "{expr:?}");
    assert!(parso::nix::parse("let a = 1; in (").is_err());

    // A recovering parse of what is well formed has no error and both trees.
    let repaired = parso::nix::parse_recovering(text);
    assert!(repaired.errors.is_empty(), "{:?}", repaired.errors);
    assert!(repaired.tree.is_some() && repaired.lossless.is_some());

    // The lossless tree prints back what was written, the comment and the
    // line's end included.
    let kept = parso::nix::lossless(text).unwrap();
    assert_eq!(String::from_utf8(kept.print()).unwrap(), text);

    // An error is placed where it stands, at its byte.
    let e = parso::nix::parse("let a = 1; in a +").unwrap_err();
    assert_eq!(e.to_string(), "expected `expr`, found end of input inside `expr` at byte 17");
}
