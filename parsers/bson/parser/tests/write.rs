//! The writer's own refusals: a value ended where no container is open.

use parso_bson::{write, write_into, Bson, Error, Write, Writer};

/// A value whose write ends what never began: `done` first thing,
/// where no container is open — the place a `Write` written by hand
/// reaches it, the writer itself made only by the entry points.
struct Ended;

impl Write<Bson> for Ended {
    fn write(&self, out: &mut Writer) -> Result<(), Error> {
        out.done()
    }
}

/// A value ended where no container is open is refused, where the
/// parent took a panic: `done`'s `expect` on nothing open. The buffer
/// is as it was, as any refused write leaves it.
#[test]
fn a_value_ended_where_no_container_is_open_is_refused() {
    assert!(write(&Ended).is_err());
    let mut out = b"left alone".to_vec();
    assert!(write_into(&Ended, &mut out).is_err());
    assert_eq!(out, b"left alone".to_vec());
}
