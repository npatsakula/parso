//! Prints what each corpus document looks like, read from its own tokens.
use parso_plan_lab::{corpora, profile::TokenProfile, surfaces, MANIFEST};
fn main() {
    let dir = std::env::args().nth(1).expect("corpora directory");
    for d in corpora(dir.as_ref(), MANIFEST) {
        for s in surfaces(&d.grammar) {
            match (s.tokens)(&d.text) {
                Some((spans, kinds)) => {
                    println!("{} {} [{}]: {}", d.grammar, d.name, s.name, TokenProfile::of(d.text.len(), &spans, &kinds).render());
                    break;
                }
                None => println!("{} {} [{}]: rejected", d.grammar, d.name, s.name),
            }
        }
    }
}
