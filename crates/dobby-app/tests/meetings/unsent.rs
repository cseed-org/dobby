//! Finished notes that wait for the dashboard: kept with their key, sent once, and gone after a day.

use super::{
    HERE,
    notes::{
        LAWN, change, dms, draft, end, filed, found, held, is_waiting, item, later, requests,
        result, world, write, written,
    },
};
use dobby_app::{
    App, Registry,
    jobs::{JobRunner, Runner},
    meetings,
};
use dobby_core::{
    ErrorKind,
    clock::Clock,
    ids::MessageId,
    ports::{dashboard::Recording, discord::DiscordEvent},
};
use dobby_store::meetings::UnsentNotes;
use dobby_testkit::TestApp;
use jiff::SignedDuration;
use std::{sync::Arc, time::Duration};

/// The same database and services in a program that has just started.
pub fn restarted(test: &TestApp) -> Arc<App> {
    let features = Registry::new(&meetings::features()).unwrap();
    Arc::new(App::new(test.app.services.clone(), features))
}

pub async fn later_in(app: &Arc<App>, test: &TestApp, minutes: i64) {
    test.clock.advance(SignedDuration::from_mins(minutes));
    for runner in [Runner::Everyday, Runner::Model] {
        let runner = JobRunner::new(runner, Duration::ZERO).unwrap();
        while runner.tick(app).await.unwrap() {}
    }
}

/// The notes of a meeting are finished, but this keeps the dashboard from taking them.
pub async fn finished(test: &TestApp, fail: Option<ErrorKind>) {
    held(test, None, &[("Sam", "we agreed: the zanzibar plan is on")]).await;
    end(test).await;
    let quote = "the zanzibar plan is on";
    found(test, &[item("decision", "decided", "The zanzibar plan is on", None, 1, quote)]);
    // The draft is there before the dashboard goes away.
    write(test).await;
    assert!(is_waiting(test).await);
    written(test, "", &[(1, "The zanzibar plan is on")]);
    test.dashboard.edit(|state| state.meeting_notes_fail = fail);
    later(test, 5).await;
}

pub async fn unsent(test: &TestApp) -> Option<UnsentNotes> {
    let meetings = test.app.services.store.meetings();
    let id = test.dashboard.edit(|state| state.meeting_notes.last().map(|it| it.note.id.clone()));
    meetings.unsent_notes(&id?, test.clock.now()).await.unwrap()
}

#[tokio::test]
async fn finished_notes_outlast_an_hour_without_the_dashboard_and_a_restart() {
    let test = world().await;
    finished(&test, Some(ErrorKind::Unavailable)).await;
    let kept = unsent(&test).await.expect("they are kept");
    let asked = requests(&test).len();
    let app = restarted(&test);
    later_in(&app, &test, 30).await;
    assert!(is_waiting(&test).await);
    test.dashboard.edit(|state| state.meeting_notes_fail = None);
    later_in(&app, &test, 60).await;
    assert_eq!(filed(&test), ["", "[] decision: The zanzibar plan is on"]);
    assert_eq!(requests(&test).len(), asked, "the model is not asked again");
    let has_key = |key: &str| {
        test.dashboard.edit(|state| state.keys.contains_key(&(TestApp::OFFICER, key.to_owned())))
    };
    assert!(has_key(&kept.key), "with the same key");
    assert!(!is_waiting(&test).await && unsent(&test).await.is_none());
}

/// Its maker left, or it was revoked or expired: a 401 or a 403.
#[tokio::test]
async fn finished_notes_wait_for_a_new_token() {
    for refused in [ErrorKind::NotConfigured, ErrorKind::NotAllowed] {
        let test = world().await;
        finished(&test, Some(refused)).await;
        let kept = unsent(&test).await.expect("they are kept");
        // More often than any failure of the notes themselves may happen.
        for _ in 0..20 {
            later(&test, 60).await;
        }
        assert!(is_waiting(&test).await, "{refused:?}");
        assert_eq!(unsent(&test).await.as_ref(), Some(&kept));
        // Dobby starts again with a new token.
        test.dashboard.edit(|state| state.meeting_notes_fail = None);
        later_in(&restarted(&test), &test, 60).await;
        assert_eq!(result(&test), kept.result);
        let key = (TestApp::OFFICER, kept.key);
        assert!(test.dashboard.edit(|state| state.keys.contains_key(&key)), "with the same key");
        assert!(!is_waiting(&test).await && unsent(&test).await.is_none());
    }
}

#[tokio::test]
async fn an_answer_that_got_lost_files_nothing_twice() {
    let test = world().await;
    test.dashboard.edit(|state| state.lose_next_answer = true);
    finished(&test, None).await;
    assert!(is_waiting(&test).await && draft(&test).result.is_some(), "the dashboard has them");
    let kept = unsent(&test).await.unwrap();
    // The officer goes on with them meanwhile: another result would be refused as edited.
    change(&test, |here| here.note.draft.as_mut().unwrap().text_edited = true);
    let keys = test.dashboard.edit(|state| state.keys.len());
    later(&test, 5).await;
    assert!(!is_waiting(&test).await && unsent(&test).await.is_none());
    assert_eq!(test.dashboard.edit(|state| state.keys.len()), keys, "it was the same request");
    assert_eq!(result(&test), kept.result);
    assert!(dms(&test).last().unwrap().starts_with("**Your draft is ready.**"));
}

#[tokio::test]
async fn what_changes_before_the_dashboard_takes_them_is_written_anew() {
    let test = world().await;
    finished(&test, Some(ErrorKind::Unavailable)).await;
    let old = unsent(&test).await.unwrap();
    test.discord.edit(|state| state.posted.retain(|it| !it.content.expose().contains("zanzibar")));
    later(&test, 5).await;
    let new = unsent(&test).await.unwrap();
    assert!(new.key != old.key && new.result.items.is_empty());
    test.dashboard.edit(|state| state.meeting_notes_fail = None);
    later(&test, 5).await;
    assert_eq!(filed(&test), [""]);
}

#[tokio::test]
async fn the_dashboard_hears_every_hour_that_notes_are_coming() {
    let test = world().await;
    held(&test, None, &[("Sam", LAWN)]).await;
    end(&test).await;
    write(&test).await;
    let said = || test.dashboard.edit(|state| state.note_states.clone());
    later(&test, 5).await;
    assert_eq!(said(), [], "the draft itself said so");
    for _ in 0..3 {
        later(&test, 60).await;
    }
    assert_eq!(said(), [Recording::Processing; 3]);
}

#[tokio::test]
async fn after_a_day_unsent_notes_are_gone_and_the_dashboard_hears_it_when_it_is_back() {
    let test = world().await;
    finished(&test, Some(ErrorKind::Unavailable)).await;
    for _ in 0..23 {
        later(&test, 60).await;
    }
    assert!(is_waiting(&test).await && unsent(&test).await.is_some());
    // Not an hour later, but when the day is over.
    later(&test, 55).await;
    assert!(!is_waiting(&test).await && unsent(&test).await.is_none());
    assert!(dms(&test).last().unwrap().starts_with("Dobby couldn't make the notes"));
    test.dashboard.edit(|state| state.meeting_notes_fail = None);
    assert_eq!(draft(&test).reason, None);
    later(&test, 60).await;
    let here = draft(&test);
    assert_eq!((here.note.recording, here.result), (Some(Recording::Failed), None));
    let said = test.dashboard.edit(|state| state.note_states.len());
    later(&test, 60).await;
    assert_eq!(test.dashboard.edit(|state| state.note_states.len()), said, "once");
}

#[tokio::test]
async fn a_deleted_channel_ends_the_draft_too() {
    let test = world().await;
    finished(&test, Some(ErrorKind::Unavailable)).await;
    test.dashboard.edit(|state| state.meeting_notes_fail = None);
    test.app.receive(DiscordEvent::ChannelDeleted { channel: HERE.id }).await;
    assert_eq!(unsent(&test).await, None);
    write(&test).await;
    let here = draft(&test);
    assert_eq!((here.note.recording, here.result), (Some(Recording::Failed), None));
    assert_eq!(here.reason, Some("The channel was deleted before Dobby had written the notes."));
}

/// How the work for a meeting ends.
#[derive(Clone, Copy, Debug, PartialEq)]
enum End {
    Filed,
    GivenUp,
    Deleted,
}

#[tokio::test]
async fn nothing_that_people_wrote_or_dobby_noted_is_stored_however_it_ends() {
    for how in [End::Filed, End::GivenUp, End::Deleted] {
        let test = world().await;
        held(&test, None, &[("Sam", "we agreed: the zanzibar plan is on")]).await;
        let is_stored = async || {
            let folder = tempfile::tempdir().unwrap();
            let file = folder.path().join("copy.sqlite3");
            test.app.services.store.backup(&file).await.unwrap();
            let live = test.app.services.store.messages();
            let kept = live.known(HERE.id, MessageId::new(0), 10).await.unwrap();
            let bytes = std::fs::read(&file).unwrap();
            !kept.is_empty() || bytes.windows(8).any(|part| part == b"zanzibar")
        };
        end(&test).await;
        let quote = "the zanzibar plan is on";
        found(&test, &[item("decision", "decided", "The zanzibar plan is on", None, 1, quote)]);
        write(&test).await;
        assert!(is_waiting(&test).await && !is_stored().await, "while it waits");
        match how {
            End::Filed => {}
            End::GivenUp => test.clock.advance(SignedDuration::from_hours(24)),
            End::Deleted => test.dashboard.edit(|state| state.meeting_notes.clear()),
        }
        written(&test, "", &[(1, "The zanzibar plan is on")]);
        later(&test, 5).await;
        assert!(!is_waiting(&test).await && !is_stored().await, "{how:?}");
        let has_notes = test
            .dashboard
            .edit(|state| state.meeting_notes.iter().any(|here| here.result.is_some()));
        assert_eq!(has_notes, how == End::Filed);
        let said = test
            .discord
            .edit(|state| state.sent.iter().any(|sent| sent.message.text().contains("zanzibar")));
        assert!(!said, "nor does Discord get it: {how:?}");
    }
}
