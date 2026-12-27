//! Who may have the notes: whoever started the meeting, as long as they are an officer and can read the place.

use super::{
    HERE,
    limits::{with_model, write_after},
    notes::{
        LAWN, dms, draft, end, found, held, in_channel, is_waiting, item, later, requests, world,
        write, written,
    },
    said, stop,
    unsent::{finished, later_in, restarted, unsent},
};
use dobby_app::meetings::{Draft, Progress, deliver};
use dobby_core::{
    ErrorKind,
    ids::UserId,
    ports::{
        dashboard::{NoteStatus, Recording},
        discord::DiscordEvent,
    },
};
use dobby_testkit::{
    TestApp,
    fakes::{DiscordState, FakeDashboard},
};
use jiff::SignedDuration;
use std::{sync::Arc, time::Duration};
use tokio::{sync::Barrier, time::Instant};

const NO_NOTES: &str = "There are no notes of the meeting that was held here.";

/// Ways not to be allowed to read it any more.
const LOSSES: [fn(&mut DiscordState); 3] = [
    |state| state.access.clear(),
    |state| state.members.values_mut().for_each(|member| member.roles.clear()),
    // They left the server.
    |state| state.members.clear(),
];

/// The channel hears it, without who or why, and the one who may not read it hears nothing.
fn has_ended(test: &TestApp) {
    assert_eq!(said(test).last().unwrap().1, NO_NOTES);
    assert!(dms(test).iter().all(|dm| dm.contains("tries again")), "{:?}", dms(test));
}

#[tokio::test]
async fn whoever_can_no_longer_read_the_place_gets_no_notes() {
    for lose in LOSSES {
        let test = world().await;
        held(&test, None, &[("Raj", LAWN)]).await;
        test.discord.edit(lose);
        end(&test).await;
        write(&test).await;
        assert!(requests(&test).is_empty() && !is_waiting(&test).await);
        assert!(test.dashboard.edit(|state| state.meeting_notes.is_empty()));
        has_ended(&test);
        later(&test, 60).await;
        assert_eq!(in_channel(&test), 3, "once");
    }
}

/// The check before the first request said yes.
#[tokio::test]
async fn access_that_ends_while_the_model_writes_counts_too() {
    for lose in LOSSES {
        let test = world().await;
        held(&test, None, &[("Raj", LAWN)]).await;
        end(&test).await;
        let discord = Arc::clone(&test.discord);
        let app = with_model(&test, move || {
            discord.edit(lose);
            Duration::ZERO
        });
        found(&test, &[item("decision", "decided", "It is on the lawn", None, 1, LAWN)]);
        written(&test, "", &[(1, "The mixer is on the lawn")]);
        write_after(&app, &test, 0).await;
        assert!(!requests(&test).is_empty(), "it had begun");
        assert!(!is_waiting(&test).await && unsent(&test).await.is_none());
        let here = draft(&test);
        assert_eq!((here.result, here.note.recording), (None, Some(Recording::Failed)));
        has_ended(&test);
    }
}

#[tokio::test]
async fn it_ends_also_if_the_channel_can_not_be_told() {
    let test = world().await;
    held(&test, None, &[("Raj", LAWN)]).await;
    end(&test).await;
    test.discord.edit(|state| {
        state.access.clear();
        state.fail_next_send = Some(ErrorKind::Unavailable);
    });
    write(&test).await;
    assert!(!is_waiting(&test).await && requests(&test).is_empty());
    assert_eq!((in_channel(&test), dms(&test).len()), (2, 0));
}

#[tokio::test]
async fn finished_notes_are_deleted_when_their_organizer_may_not_read_them() {
    for lose in LOSSES {
        let test = world().await;
        finished(&test, Some(ErrorKind::Unavailable)).await;
        assert!(unsent(&test).await.is_some());
        test.discord.edit(lose);
        test.dashboard.edit(|state| state.meeting_notes_fail = None);
        later(&test, 5).await;
        assert!(unsent(&test).await.is_none() && !is_waiting(&test).await);
        let here = draft(&test);
        assert_eq!((here.result, here.note.recording), (None, Some(Recording::Failed)));
        has_ended(&test);
    }
}

/// Also by itself: `deliver` looks right before it files.
#[tokio::test]
async fn a_meeting_is_not_read_for_someone_who_may_not() {
    let test = world().await;
    held(&test, None, &[("Raj", LAWN)]).await;
    end(&test).await;
    // The model is away, so the draft is there alone.
    write(&test).await;
    let meeting = test.app.services.store.meetings().without_notes().await.unwrap().remove(0);
    let there = Draft {
        officer: TestApp::OFFICER,
        id: draft(&test).note.id,
        about: None,
        starts_at: None,
        ends_at: None,
        give_up_at: test.app.now() + SignedDuration::from_hours(24),
    };
    let asked = requests(&test).len();
    test.discord.edit(|state| state.access.clear());
    let until = Instant::now() + Duration::from_secs(60);
    let refused = deliver(&test.app, &there, &meeting, &mut Progress::default(), until).await;
    assert_eq!(refused.unwrap_err().kind(), ErrorKind::NotAllowed);
    assert_eq!(requests(&test).len(), asked);
}

#[tokio::test]
async fn while_nobody_can_tell_the_notes_wait() {
    let test = world().await;
    held(&test, None, &[("Raj", LAWN)]).await;
    end(&test).await;
    // Discord doesn't answer.
    test.discord.edit(|state| state.member_lookups_left = Some(0));
    write(&test).await;
    assert!(is_waiting(&test).await && requests(&test).is_empty());
    // Dobby itself can't see the channel, which says nothing about others.
    let access = test.discord.edit(|state| {
        state.member_lookups_left = None;
        state.unreadable.insert(HERE.id);
        std::mem::take(&mut state.access)
    });
    later(&test, 5).await;
    assert!(is_waiting(&test).await && requests(&test).is_empty());
    assert_eq!(in_channel(&test), 2);

    test.discord.edit(|state| {
        state.unreadable.clear();
        state.access = access;
    });
    found(&test, &[item("decision", "decided", "The mixer is on the lawn", None, 1, LAWN)]);
    written(&test, "", &[(1, "The mixer is on the lawn")]);
    later(&test, 5).await;
    assert!(!is_waiting(&test).await && draft(&test).result.is_some());
}

#[tokio::test]
async fn a_draft_that_was_asked_for_openly_is_restricted_when_the_channel_closes_meanwhile() {
    let test = world().await;
    test.dashboard.edit(|state| state.meeting_notes_fail = Some(ErrorKind::Unavailable));
    held(&test, None, &[]).await;
    stop(&test).await;
    write(&test).await;
    let meetings = test.app.services.store.meetings();
    let asked = async || meetings.without_notes().await.unwrap().remove(0).request.unwrap();
    let first = asked().await;
    assert!(!first.restricted);
    later(&test, 5).await;
    assert_eq!(asked().await, first, "nothing changed");
    // Nobody can tell now. The draft may be there already, so it waits.
    let known = test.dashboard.edit(|state| state.meeting_notes.len());
    test.dashboard.fail_next(ErrorKind::Unavailable);
    later(&test, 5).await;
    assert_eq!(asked().await, first, "no second draft");
    assert_eq!(test.dashboard.edit(|state| state.meeting_notes.len()), known);
    // An officer who can't read there.
    let other = FakeDashboard::officer("2", UserId::new(102));
    test.dashboard.edit(|state| state.officers.push(other));
    later(&test, 5).await;
    let second = asked().await;
    assert!(second.restricted && second.key != first.key);
    // In doubt it stays so.
    test.dashboard.edit(|state| {
        state.officers.pop();
        state.meeting_notes_fail = None;
    });
    later(&test, 5).await;
    let note = draft(&test).note;
    assert!(note.status == NoteStatus::Draft && note.draft.unwrap().restricted);
}

#[tokio::test]
async fn a_restart_does_not_say_again_that_the_dashboard_is_away() {
    let test = world().await;
    test.dashboard.edit(|state| state.meeting_notes_fail = Some(ErrorKind::NotBuilt));
    held(&test, None, &[]).await;
    end(&test).await;
    write(&test).await;
    assert_eq!(dms(&test).len(), 1);
    later_in(&restarted(&test), &test, 60).await;
    assert!(is_waiting(&test).await);
    assert_eq!(dms(&test).len(), 1);
}

#[tokio::test]
async fn a_channel_that_is_deleted_before_there_is_a_draft_is_said_in_a_dm() {
    let test = world().await;
    test.dashboard.edit(|state| state.meeting_notes_fail = Some(ErrorKind::NotBuilt));
    held(&test, None, &[]).await;
    end(&test).await;
    write(&test).await;
    test.app.receive(DiscordEvent::ChannelDeleted { channel: HERE.id }).await;
    write(&test).await;
    let all = dms(&test);
    assert!(
        all.len() == 2 && all[1].starts_with("The channel of your meeting was deleted"),
        "{all:?}"
    );
    later(&test, 60).await;
    assert_eq!(dms(&test).len(), 2, "once");
}

#[tokio::test]
async fn expired_notes_go_before_anything_that_can_fail() {
    let test = world().await;
    finished(&test, Some(ErrorKind::Unavailable)).await;
    let notes = unsent(&test).await.unwrap();
    let (meetings, now) = (test.app.services.store.meetings(), test.app.now());
    meetings.keep_notes("another", notes, now).await.unwrap();
    let before = now - SignedDuration::from_secs(1);
    assert!(meetings.unsent_notes("another", before).await.unwrap().is_some());
    // Dobby hangs while it reads an empty meeting.
    test.discord.edit(|state| state.posted.clear());
    let hold = Arc::new(Barrier::new(2));
    test.discord.edit(|state| state.hold_next_read = Some(Arc::clone(&hold)));
    let look = async {
        hold.wait().await;
        let left = meetings.unsent_notes("another", before).await.unwrap();
        hold.wait().await;
        left
    };
    let (left, ()) = tokio::join!(look, later(&test, 5));
    assert_eq!(left, None);
}
