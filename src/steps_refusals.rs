//! What a reader on `steps;` can't do, as programs that must not compile.
//!
//! A test can show that a reader written in the grammar's order works;
//! that one written out of order is refused is the compiler's to show.
//! Each case below is the reader of a `key : value` pair with one thing
//! wrong; the two readers with nothing wrong, one looking before it reads
//! and one pulling, compile and run. The
//! error each stops on was read once when it was written and is named
//! with it, and the doctest says its code — `compile_fail,E0308` — so
//! that a refusal for another reason does not pass for it.

macro_rules! case {
    ($(#[$doc:meta])* $name:ident, $kind:literal, $code:literal, $body:literal) => {
        $(#[$doc])*
        #[doc = concat!(
            "```", $kind, $code, "\n",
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
    InOrder, "", "",
    "    let (_key, at) = at.take(cur)?;
    let at = at.take(cur)?;
    let (_value, done) = at.take(cur)?;
    Ok(done)"
}

case! {
    /// The colon forgotten. The position after the key reads an exact
    /// terminal, so its `take` gives a position and no token: E0308,
    /// mismatched types, expected `At_pair_pair_2<K>`, found a tuple.
    ColonSkipped, "compile_fail,", "E0308",
    "    let (_key, at) = at.take(cur)?;
    let (_value, done) = at.take(cur)?;
    Ok(done)"
}

case! {
    /// The key read twice. A position is not `Copy`: E0382, use of moved
    /// value `at`.
    TakenTwice, "compile_fail,", "E0382",
    "    let (_key, after) = at.take(cur)?;
    let (_again, _) = at.take(cur)?;
    let (_value, done) = after.take(cur)?.take(cur)?;
    Ok(done)"
}

case! {
    /// The value left unread. What the reader has is a position inside
    /// the pair and what it owes is the caller's `K`: E0308, mismatched
    /// types, expected type parameter `K`, found `At_pair_pair_2<K>`.
    StoppedShort, "compile_fail,", "E0308",
    "    let (_key, at) = at.take(cur)?;
    let at = at.take(cur)?;
    Ok(at)"
}

case! {
    /// A token read past the end of the pair. After the last symbol the
    /// reader holds the caller's `K`, which has no steps: E0599, no method
    /// named `take` found for type parameter `K`.
    ReadPast, "compile_fail,", "E0599",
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
    MadeUp, "compile_fail,", "E0423",
    "    let (_key, at) = at.take(cur)?;
    let (_value, done) = At_pair_pair_2(at).take(cur)?;
    Ok(done)"
}

case! {
    /// What the caller is owed made up instead of earned. `Root` can't be
    /// built outside the module either: E0423 again, before the compiler
    /// gets as far as saying that it isn't `K`.
    OwedMadeUp, "compile_fail,", "E0423",
    "    let _ = at;
    Ok(Root(()))"
}

case! {
    /// The same reader pulling each token before it asks what it is.
    Pulling, "", "",
    "    let (_key, at) = at.accept(pull(cur)).map_err(|(refused, _)| refused)?;
    let at = at.accept(pull(cur)).map_err(|(refused, _)| refused)?;
    let (_value, done) = at.accept(pull(cur)).map_err(|(refused, _)| refused)?;
    Ok(done)"
}

case! {
    /// One pulled token read as the key and as the value. A held token is
    /// not `Copy`: E0382, use of moved value `held`.
    HeldTwice, "compile_fail,", "E0382",
    "    let held = pull(cur);
    let (_key, at) = at.accept(held).map_err(|(refused, _)| refused)?;
    let at = at.accept(pull(cur)).map_err(|(refused, _)| refused)?;
    let (_value, done) = at.accept(held).map_err(|(refused, _)| refused)?;
    Ok(done)"
}

case! {
    /// A token the cursor never gave. Only `pull` makes a held token:
    /// E0423, cannot initialize a tuple struct which contains private
    /// fields.
    HeldMadeUp, "compile_fail,", "E0423",
    "    let made = Held(Tok { kind: words::K_Id, start: 0, len: 1 });
    let (_key, at) = at.accept(made).map_err(|(refused, _)| refused)?;
    let at = at.accept(pull(cur)).map_err(|(refused, _)| refused)?;
    let (_value, done) = at.accept(pull(cur)).map_err(|(refused, _)| refused)?;
    Ok(done)"
}

case! {
    /// The reader giving back what the caller is owed for a `Root`, as a
    /// reader that returns a value of its own does at the end of a rule
    /// begun with `begin_pair()`: here `K` is `Root` and the `give` is
    /// spent on it.
    Given, "", "",
    "    let (_key, at) = at.take(cur)?;
    let at = at.take(cur)?;
    let (_value, done) = at.take(cur)?;
    let three: u8 = begin_pair().only().take(&mut Cur { kinds: &[words::K_Id, words::K_Colon, words::K_Id], at: 0 })?.1.take(&mut Cur { kinds: &[words::K_Colon], at: 0 })?.take(&mut Cur { kinds: &[words::K_Id], at: 0 })?.1.give(3);
    assert_eq!(three, 3);
    Ok(done)"
}

case! {
    /// A value given back from the middle of the pair. Only `Root` has
    /// `give`, and a position inside a production isn't one: E0599, no
    /// method named `give` found for struct `At_pair_pair_2`.
    GivenShort, "compile_fail,", "E0599",
    "    let (_key, at) = at.take(cur)?;
    let at = at.take(cur)?;
    let _three: u8 = begin_pair().only().take(cur)?.1.take(cur)?.give(3);
    let (_value, done) = at.take(cur)?;
    Ok(done)"
}

case! {
    /// A reader saying it is back in the middle of the pair, after the
    /// key. Only the place a rule was read up to can be resumed at, since
    /// that is where a reader hands control to whoever reads the rule, and
    /// a key is a token: E0599, no function or associated item named
    /// `resumed` found for struct `At_pair_pair_1`.
    ResumedAfterAToken, "compile_fail,", "E0599",
    "    let _ = at;
    let at = At_pair_pair_1::resumed().take(cur)?;
    let (_value, _) = at.take(cur)?;
    Err(begin_pair().choose(TK_END).err().unwrap())"
}
