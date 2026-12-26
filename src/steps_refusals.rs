//! What a reader on `steps;` can't do, as programs that must not compile.
//!
//! A test can show that a reader written in the grammar's order works;
//! that one written out of order is refused is the compiler's to show.
//! Each case below is the reader of a `key : value` pair with one thing
//! wrong, after the same reader with nothing wrong, which compiles. The
//! error each stops on was read once when it was written and is named
//! with it; `compile_fail` itself only says that there was one.

macro_rules! case {
    ($(#[$doc:meta])* $name:ident, $kind:literal, $body:literal) => {
        $(#[$doc])*
        #[doc = concat!(
            "```", $kind, "\n",
            "use parso::source::{Kinds, Tok, Toks, TK_END};\n",
            "parso::lexer! { Words { ws = [' ']; Id = ['a'..='z']+; Colon = \":\"; Comma = \",\"; } }\n",
            "parso::grammar! { pairs {\n",
            "    tokens words; start list; terminal ':' = Colon; terminal ',' = Comma; steps;\n",
            "    rule list { = \"none\", pair rest = \"some\", }\n",
            "    rule rest { = \"none\", ',' pair rest = \"more\", }\n",
            "    rule pair { Id ':' Id = \"pair\", }\n",
            "} }\n",
            "use pairs::steps::*;\n",
            "struct Cur<'a> { kinds: &'a [u8], at: usize }\n",
            "impl Kinds for Cur<'_> {\n",
            "    fn peek_kind(&mut self) -> u8 { self.kinds.get(self.at).copied().unwrap_or(TK_END) }\n",
            "    fn advance(&mut self) { self.at += 1; }\n",
            "}\n",
            "impl Toks for Cur<'_> {\n",
            "    fn take(&mut self) -> Tok { self.at += 1; Tok { kind: self.kinds[self.at - 1], start: self.at as u32 - 1, len: 1 } }\n",
            "}\n",
            "fn pair<K>(at: Enter_pair<K>, cur: &mut Cur<'_>) -> Result<K, &'static Refused> {\n",
            "    let Choice_pair::pair(at) = at.choose(cur.peek_kind())?;\n",
            $body, "\n",
            "}\n",
            "fn main() {\n",
            "    let kinds = [words::K_Id, words::K_Colon, words::K_Id];\n",
            "    let mut cur = Cur { kinds: &kinds, at: 0 };\n",
            "    assert!(pair(begin_pair(), &mut cur).is_ok() && cur.at == 3);\n",
            "}\n",
            "```",
        )]
        pub struct $name;
    };
}

case! {
    /// The reader as the grammar has it: a key, the colon, a value.
    InOrder, "",
    "    let (_key, at) = at.take(cur)?;
    let at = at.take(cur)?;
    let (_value, done) = at.take(cur)?;
    Ok(done)"
}

case! {
    /// The colon forgotten. The position after the key reads an exact
    /// terminal, so its `take` gives a position and no token: E0308,
    /// mismatched types, expected `At_pair_pair_2<K>`, found a tuple.
    ColonSkipped, "compile_fail",
    "    let (_key, at) = at.take(cur)?;
    let (_value, done) = at.take(cur)?;
    Ok(done)"
}

case! {
    /// The key read twice. A position is not `Copy`: E0382, use of moved
    /// value `at`.
    TakenTwice, "compile_fail",
    "    let (_key, after) = at.take(cur)?;
    let (_again, _) = at.take(cur)?;
    let (_value, done) = after.take(cur)?.take(cur)?;
    Ok(done)"
}

case! {
    /// The value left unread. What the reader has is a position inside
    /// the pair and what it owes is the caller's `K`: E0308, mismatched
    /// types, expected type parameter `K`, found `At_pair_pair_2<K>`.
    StoppedShort, "compile_fail",
    "    let (_key, at) = at.take(cur)?;
    let at = at.take(cur)?;
    Ok(at)"
}

case! {
    /// A token read past the end of the pair. After the last symbol the
    /// reader holds the caller's `K`, which has no steps: E0599, no method
    /// named `take` found for type parameter `K`.
    ReadPast, "compile_fail",
    "    let (_key, at) = at.take(cur)?;
    let at = at.take(cur)?;
    let (_value, done) = at.take(cur)?;
    let (_more, done) = done.take(cur)?;
    Ok(done)"
}

case! {
    /// A position made up where the reader would rather be. Its field is
    /// the module's own: E0423, cannot initialize a tuple struct which
    /// contains private fields.
    MadeUp, "compile_fail",
    "    let (_key, at) = at.take(cur)?;
    let (_value, done) = At_pair_pair_2(at).take(cur)?;
    Ok(done)"
}

case! {
    /// What the caller is owed made up instead of earned. `Root` can't be
    /// built outside the module either: E0423 again, before the compiler
    /// gets as far as saying that it isn't `K`.
    OwedMadeUp, "compile_fail",
    "    let _ = at;
    Ok(Root(()))"
}
