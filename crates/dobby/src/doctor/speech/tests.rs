use super::*;
use crate::speech::tests::small_model;
use dobby_testkit::fakes::FakeTranscriber;

const GOOD: Machine = Machine {
    swap: Swap::InMemory,
    may_lock: None,
    free: Some(4000 * MEGABYTE),
    limit: Some(2684 * MEGABYTE),
};

async fn installed() -> (tempfile::TempDir, Model) {
    let (folder, model) = (tempfile::tempdir().unwrap(), small_model(true).await);
    model.install(folder.path(), |_| None, &mut |_| Ok(())).await.unwrap();
    (folder, model)
}

/// The lines, and how much sound the speech program got.
async fn lines(machine: &Machine) -> (Vec<Finding>, usize) {
    let (folder, model) = installed().await;
    let transcriber = FakeTranscriber::default();
    let found = examine(folder.path(), &model, machine, &transcriber, true).await;
    (found, transcriber.edit(|state| state.samples_heard))
}

/// The one line that isn't good.
#[track_caller]
fn fault(found: &[Finding]) -> &Finding {
    let mut faults = found.iter().filter(|finding| !matches!(finding, Finding::Good(_)));
    let fault = faults.next().unwrap();
    assert_eq!(faults.next(), None);
    fault
}

#[tokio::test]
async fn everything_is_good_after_a_second_of_made_up_sound() {
    let (found, heard) = lines(&GOOD).await;
    assert!(found.iter().all(|finding| matches!(finding, Finding::Good(_))), "{found:#?}");
    assert_eq!(found.len(), 5);
    assert_eq!(heard, SAMPLE_RATE as usize);
}

#[tokio::test]
async fn without_a_model_it_is_unused_or_unfinished_and_nothing_starts() {
    let folder = tempfile::tempdir().unwrap();
    let transcriber = FakeTranscriber::default();
    let model = small_model(false).await;
    // Also on a machine that could not record.
    let machine = Machine { swap: Swap::OnDisk, may_lock: Some(0), free: None, limit: None };
    let found = examine(folder.path(), &model, &machine, &transcriber, true).await;
    assert!(matches!(found[..], [Finding::Unused(_)]), "{found:?}");
    model.install(folder.path(), |_| None, &mut |_| Ok(())).await.unwrap_err();
    let found = examine(folder.path(), &model, &machine, &transcriber, true).await;
    assert!(matches!(found[..], [Finding::Warning(_)]), "{found:?}");
    assert_eq!(transcriber.edit(|state| state.samples_heard), 0);
}

#[tokio::test]
async fn each_fault_of_the_machine_is_named() {
    let broken = |found: &[Finding], text: &str| {
        let Finding::Broken(said) = fault(found) else { panic!("{found:?}") };
        assert!(said.contains(text), "{said}");
    };
    let warns = |found: &[Finding], text: &str| {
        let Finding::Warning(said) = fault(found) else { panic!("{found:?}") };
        assert!(said.contains(text), "{said}");
    };
    for swap in [Swap::OnDisk, Swap::Unknown] {
        let (found, heard) = lines(&Machine { swap, ..GOOD }).await;
        broken(&found, "doesn't record. Fix: docs/install.md#swap");
        assert!(heard > 0, "the test goes on");
    }
    let (found, heard) = lines(&Machine { may_lock: Some(8 * MEGABYTE), ..GOOD }).await;
    broken(&found, "off the disk");
    assert_eq!(heard, 0);
    let (found, heard) = lines(&Machine { limit: Some(512 * MEGABYTE), ..GOOD }).await;
    broken(&found, "only 512 MB");
    assert_eq!(heard, 0);

    // A recording that runs now keeps its memory.
    let (found, heard) = lines(&Machine { free: Some(900 * MEGABYTE), ..GOOD }).await;
    warns(&found, "only 900 MB");
    assert_eq!(heard, 0);
    let (found, heard) = lines(&Machine { free: None, ..GOOD }).await;
    warns(&found, "can't tell");
    assert_eq!(heard, 0);
    // A Raspberry Pi.
    let (found, heard) = lines(&Machine { limit: None, ..GOOD }).await;
    warns(&found, "only the speech program itself");
    assert!(heard > 0);
}

#[tokio::test]
async fn a_test_that_fails_is_named_and_what_it_heard_is_not() {
    let (folder, model) = installed().await;
    let transcriber = FakeTranscriber::default();
    transcriber.fail_next(ErrorKind::Timeout);
    let found = examine(folder.path(), &model, &GOOD, &transcriber, false).await;
    assert!(
        matches!(fault(&found), Finding::Broken(said) if said.contains("made-up sound failed"))
    );

    // It ended before the sound was text.
    transcriber.edit(|state| state.lost = Some((0, 1000)));
    let found = examine(folder.path(), &model, &GOOD, &transcriber, false).await;
    assert!(
        matches!(fault(&found), Finding::Broken(said) if said.contains("made-up sound failed"))
    );

    let segment =
        dobby_core::transcription::Segment { start_ms: 0, end_ms: 1000, text: "synthetic".into() };
    transcriber.edit(|state| state.segments = vec![segment]);
    let found = examine(folder.path(), &model, &GOOD, &transcriber, false).await;
    assert!(found.iter().all(|finding| matches!(finding, Finding::Good(_))), "{found:?}");
    assert!(!format!("{found:?}").contains("synthetic"));
}

#[tokio::test]
async fn a_damaged_model_is_not_tried() {
    let (folder, model) = installed().await;
    let file = crate::speech::folder(folder.path()).join("tokens.txt");
    fs::remove_file(&file).unwrap();
    fs::write(&file, "").unwrap();
    let transcriber = FakeTranscriber::default();
    let found = examine(folder.path(), &model, &GOOD, &transcriber, false).await;
    assert!(matches!(fault(&found), Finding::Broken(said) if said.contains("tokens.txt")));
    assert_eq!(transcriber.edit(|state| state.samples_heard), 0);
}

#[test]
fn a_system_without_landlock_is_a_warning() {
    assert!(matches!(files(true), Finding::Good(_)));
    assert!(matches!(files(false), Finding::Warning(said) if said.contains("no Landlock")));
}

#[test]
fn it_reads_what_the_system_says() {
    let folder = tempfile::tempdir().unwrap();
    let write = |name: &str, text: &str| fs::write(folder.path().join(name), text).unwrap();
    assert_eq!((free(folder.path()), limit(folder.path())), (None, None));
    write("meminfo", "MemTotal:  8000 kB\nMemAvailable:    1000 kB\n");
    assert_eq!(free(folder.path()), Some(1_024_000));
    fs::create_dir(folder.path().join("memory")).unwrap();
    write("memory/memory.limit_in_bytes", "9223372036854771712\n");
    assert_eq!(limit(folder.path()), None);
    write("memory/memory.limit_in_bytes", "536870912\n");
    assert_eq!(limit(folder.path()), Some(536_870_912));
    write("memory.max", "max\n");
    assert_eq!(limit(folder.path()), None);
    write("memory.max", "2684354560\n");
    assert_eq!(limit(folder.path()), Some(2_684_354_560));
}

/// The numbers belong together.
#[test]
fn the_container_gets_enough_with_a_model() {
    let script = include_str!("../../../../../dobby");
    assert!(script.contains("DOBBY_MEMORY=2560m"));
    assert!(matches!(container(Some(2560 * 1024 * 1024)), Finding::Good(_)));
    assert!(matches!(container(Some(512 * 1024 * 1024)), Finding::Broken(_)));
    assert!(matches!(lock(Some(MOST_MEMORY)), Finding::Good(_)));
}
