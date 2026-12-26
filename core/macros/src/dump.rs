//! The `PARSO_DUMP` switches: what a macro says of a description as it
//! expands it, to stderr, each value of the variable one thing said.

/// `PARSO_DUMP` set, to anything but `explain` or `ir`: what was planned
/// and what is emitted, in full, to stderr.
pub(crate) fn dumping() -> bool {
    std::env::var_os("PARSO_DUMP").is_some_and(|what| what != "explain" && what != "ir")
}

/// `PARSO_DUMP=ir`: a lexer's IR, `parso_core::ir::LexIr::dump`, and
/// nothing else.
pub(crate) fn dumping_ir() -> bool {
    std::env::var_os("PARSO_DUMP").is_some_and(|what| what == "ir")
}

/// `PARSO_DUMP=explain`: what the description costs, `parso::dsl::report`'s
/// account of it, and nothing else.
pub(crate) fn explaining() -> bool {
    std::env::var_os("PARSO_DUMP").is_some_and(|what| what == "explain")
}
