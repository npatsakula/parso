//! `ObjectId::new` laid out as the BSON spec (`bson-objectid`) has it,
//! and `Uuid::new` a version 4. One test makes object ids, alone in its
//! binary: the count is the process's, and no other makes one between.

use parso_bson::{ObjectId, Uuid};
use std::collections::HashSet;
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

/// What a child run of this binary prints its process's bytes after.
const CHILD: &str = "PARSO_BSON_IDS_CHILD";

fn process(id: ObjectId) -> [u8; 5] {
    id.bytes()[4..9].try_into().unwrap()
}

fn count(id: ObjectId) -> u32 {
    let b = id.bytes();
    u32::from_be_bytes([0, b[9], b[10], b[11]])
}

fn secs(t: SystemTime) -> u64 {
    t.duration_since(UNIX_EPOCH).unwrap().as_secs()
}

#[test]
fn an_id_is_its_time_its_process_and_a_count() {
    if std::env::var_os(CHILD).is_some() {
        // Run as a child: its process's bytes, for the parent to compare.
        println!("process {}", ObjectId::new().to_hex());
        return;
    }
    let before = secs(SystemTime::now());
    let ids: Vec<ObjectId> = (0..100_000).map(|_| ObjectId::new()).collect();
    let after = secs(SystemTime::now());
    // Seconds since 1970, high byte first, as the clock had them.
    for id in [ids[0], ids[ids.len() - 1]] {
        let t = u64::from(u32::from_be_bytes(id.bytes()[..4].try_into().unwrap()));
        assert!(before <= t && t <= after, "{t} not in {before}..={after}");
        assert_eq!(secs(id.timestamp()), t);
    }
    let now = SystemTime::now();
    assert!(now.duration_since(ids[ids.len() - 1].timestamp()).unwrap() < Duration::from_secs(2));
    // Five bytes the same in every id of the process.
    assert!(ids.iter().all(|&id| process(id) == process(ids[0])));
    // A count one more each time, round past 0xFFFFFF to 0.
    for pair in ids.windows(2) {
        assert_eq!(count(pair[1]), (count(pair[0]) + 1) & 0xFF_FFFF, "{} {}", pair[0], pair[1]);
    }
    assert_eq!(ids.iter().collect::<HashSet<_>>().len(), ids.len());
    // Another process draws its own five bytes.
    let me = std::env::current_exe().unwrap();
    let out = Command::new(me)
        .args(["--exact", "an_id_is_its_time_its_process_and_a_count", "--nocapture", "--test-threads=1"])
        .env(CHILD, "1")
        .output()
        .unwrap();
    let text = String::from_utf8(out.stdout).unwrap();
    // The harness writes the test's name on the line before what it prints.
    let hex = text.split("process ").nth(1).and_then(|t| t.get(..24)).expect("the child prints its id");
    let theirs = ObjectId::parse_str(hex).unwrap();
    assert_ne!(process(theirs), process(ids[0]), "another process has bytes of its own");
    #[cfg(unix)]
    a_forked_child_draws_its_own_bytes();
}

/// The spec's test plan: after `fork`, the child's five bytes are not
/// its parent's, though it has its parent's memory. Called by the test
/// above, after its count, which the child's id would step.
#[cfg(unix)]
fn a_forked_child_draws_its_own_bytes() {
    let parent = process(ObjectId::new());
    let mut fds = [0; 2];
    assert_eq!(unsafe { libc::pipe(fds.as_mut_ptr()) }, 0);
    let pid = unsafe { libc::fork() };
    assert!(pid >= 0);
    if pid == 0 {
        // The child: its bytes down the pipe, and out, nothing else run.
        let mine = process(ObjectId::new());
        unsafe {
            libc::write(fds[1], mine.as_ptr().cast(), mine.len());
            libc::_exit(0);
        }
    }
    let mut child = [0u8; 5];
    let read = unsafe { libc::read(fds[0], child.as_mut_ptr().cast(), child.len()) };
    let mut status = 0;
    unsafe {
        libc::waitpid(pid, &mut status, 0);
        libc::close(fds[0]);
        libc::close(fds[1]);
    }
    assert_eq!(read, 5);
    assert_ne!(child, parent, "a child has bytes of its own");
    // And the parent keeps its own.
    assert_eq!(process(ObjectId::new()), parent);
}

#[test]
fn a_uuid_is_of_version_4() {
    let ids: Vec<Uuid> = (0..10_000).map(|_| Uuid::new()).collect();
    for id in &ids {
        // RFC 9562 §5.4: version 4, variant 10.
        assert_eq!((id.0[6] >> 4, id.0[8] >> 6), (4, 2), "{id}");
    }
    assert_eq!(ids.iter().collect::<HashSet<_>>().len(), ids.len());
}
