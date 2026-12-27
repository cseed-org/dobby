//! "If Dobby crashes, no copy of its memory is written to disk."

use dobby_testkit::DobbyProcess;
use std::os::unix::fs::MetadataExt;

/// Linux gives the files about a process to root while no dump may be made of it.
#[test]
fn a_crash_leaves_no_copy_of_the_memory() {
    let owner = |process: &str| std::fs::metadata(format!("/proc/{process}/status")).unwrap().uid();
    let mut dobby = DobbyProcess::new(env!("CARGO_BIN_EXE_dobby"), "");
    dobby.start();
    // Shows nothing when the tests run as root. In CI they don't.
    let me = owner("self");
    assert!(me == 0 || owner(&dobby.id().to_string()) == 0);
}
