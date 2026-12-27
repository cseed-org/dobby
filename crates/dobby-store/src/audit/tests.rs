use super::*;
use dobby_core::action::known_tool;

#[tokio::test]
async fn pages_and_filters_leave_nothing_out_and_show_nothing_twice() {
    let folder = tempfile::tempdir().unwrap();
    let store = Store::open(&folder.path().join("dobby.sqlite3")).unwrap();
    let share = known_tool("share_document");
    let write = store.write("filling the log", move |db| {
        for number in 0..7 {
            let at = Timestamp::from_second(number).unwrap();
            insert(db, at, None, "task.add", ("task", number), "done")?;
            let action = (ActionId::new(number), share);
            insert_action(db, at, None, "action.execute", action, "failed")?;
            insert_setting(db, at, None, "time_zone", (None, None))?;
        }
        Ok(())
    });
    write.await.unwrap();

    let everything = store.audit().latest(100).await.unwrap();
    assert_eq!(everything.len(), 21);
    let mut filter = AuditFilter::default();
    let mut read = Vec::new();
    for (entries, has_older) in [(7, true), (7, true), (7, false)] {
        let page = store.audit().page(filter, 7).await.unwrap();
        assert_eq!((page.entries.len(), page.older.is_some()), (entries, has_older));
        read.extend(page.entries);
        filter.before = page.older;
    }
    assert_eq!(read, everything);

    let none = AuditFilter::default();
    for (filter, count) in [
        (AuditFilter { area: Some("task"), ..none }, 7),
        (AuditFilter { area: Some("tas"), ..none }, 0),
        (AuditFilter { tool: share, ..none }, 7),
        (AuditFilter { tool: known_tool("create_meeting"), ..none }, 0),
        (AuditFilter { outcome: Some("done"), ..none }, 14),
        (AuditFilter { area: Some("setting"), outcome: Some("failed"), ..none }, 0),
    ] {
        let page = store.audit().page(filter, 100).await.unwrap();
        assert_eq!(page.entries.len(), count, "{filter:?}");
    }
    let filter = AuditFilter { area: Some("task"), ..none };
    let first = store.audit().page(filter, 4).await.unwrap();
    let rest = AuditFilter { before: first.older, ..filter };
    assert_eq!(store.audit().page(rest, 4).await.unwrap().entries.len(), 3);
}
