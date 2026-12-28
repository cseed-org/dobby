//! Adding guests to a meeting that exists and taking them off. Before anything is sent, the officer has
//! read who gets an email, and has chosen it.

use super::{
    World,
    calendar::{ask, club, meeting},
};
use dobby_app::dashboard::status::Reporter;
use dobby_core::ports::dashboard::{BotAnswer, Guests, Meeting, Ref, Revision, Told};
use serde_json::{Value, json};

fn refs(all: &[(&str, &str)]) -> Vec<Ref> {
    all.iter().map(|(id, name)| Ref { id: (*id).into(), name: (*name).into() }).collect()
}

/// Sam Sample and two people from outside the club.
fn three() -> Guests {
    Guests { officers: refs(&[("u2", "Sam Sample")]), emails: 2, ..Guests::default() }
}

/// The club of the other tests, with one meeting.
async fn with(guests: Option<Guests>, send_invites: bool) -> World {
    let world = club().await;
    let planning = Meeting { guests, send_invites, ..meeting("m1", "Planning") };
    world.test.dashboard.edit(|state| state.meetings = vec![planning]);
    world
}

fn change(field: &str, guests: &[&str], emails: Option<bool>) -> Value {
    let mut change = json!({"meeting": "Planning", "email_guests": emails});
    change[field] = json!(guests);
    change
}

fn add(guests: &[&str], emails: Option<bool>) -> Value {
    change("add_guests", guests, emails)
}

fn remove(guests: &[&str], emails: Option<bool>) -> Value {
    change("remove_guests", guests, emails)
}

fn saved(world: &World) -> Meeting {
    world.test.dashboard.edit(|state| state.meetings[0].clone())
}

/// The IDs of the officers and teams who are invited by name.
fn invited(world: &World) -> Vec<String> {
    let guests = saved(world).guests.unwrap();
    guests.officers.into_iter().chain(guests.teams).map(|guest| guest.id).collect()
}

#[tokio::test]
async fn a_new_guest_alone_sends_nothing_and_asks_about_emails() {
    let world = with(Some(three()), true).await;
    for (change, who) in [
        (add(&["maya"], None), "This emails all 4 guests, 2 of them outside the club."),
        (remove(&["sam"], None), "This emails all 2 guests, all of them outside the club."),
    ] {
        let question = ask(&world, "change_meeting", change).await.unwrap_err();
        assert!(question.contains("all of them or nobody"), "{question}");
        assert!(question.contains(who), "{question}");
        assert!(question.contains("this meeting sends no emails at all"), "{question}");
        assert!(question.ends_with("Nothing is changed yet."), "{question}");
    }
    assert_eq!(world.sent().len(), 0, "there is no card to approve");
    assert_eq!(invited(&world), ["u2"]);
    assert!(saved(&world).send_invites);
}

#[tokio::test]
async fn the_card_says_that_everyone_gets_an_email_also_outside_the_club() {
    let world = with(Some(three()), true).await;
    let card = ask(&world, "change_meeting", add(&["maya"], Some(true))).await.unwrap();
    let expected = "New guests: Maya Synthetic\n\
                    Emails: This emails all 4 guests, 2 of them outside the club.";
    assert!(card.contains(expected), "{card}");
    assert_eq!(invited(&world), ["u2"], "not before the approval");
    assert!(world.approve().await.contains("changed the meeting"));
    assert_eq!(invited(&world), ["u2", "u3"]);
    assert!(saved(&world).send_invites);
}

#[tokio::test]
async fn the_card_says_that_the_meeting_never_emails_again() {
    let world = with(Some(three()), true).await;
    let card = ask(&world, "change_meeting", add(&["maya"], Some(false))).await.unwrap();
    let expected = "Emails: Nobody gets one. From now on this meeting sends no emails at all, also \
                    not when it changes again or is cancelled.";
    assert!(card.contains(expected), "{card}");
    assert!(world.approve().await.contains("changed the meeting"));
    assert_eq!(invited(&world), ["u2", "u3"]);
    assert!(!saved(&world).send_invites);
}

/// The dashboard tells guests about a new time or place, but not about a new description.
#[tokio::test]
async fn a_new_description_alone_promises_no_email() {
    let world = with(Some(three()), true).await;
    let quiet = "Emails: Guests get no email about a new description alone.";
    for text in ["Bring a laptop", ""] {
        let change = json!({"meeting": "Planning", "description": text, "email_guests": true});
        let card = ask(&world, "change_meeting", change).await.unwrap();
        assert!(card.contains(quiet) && !card.contains("This emails"), "{card}");
    }
    assert!(world.approve().await.contains("changed the meeting"));
    assert!(saved(&world).send_invites, "later changes still send emails");

    let all = "Emails: This emails all 3 guests, 2 of them outside the club.";
    let moved = json!({"meeting": "Planning", "description": "Ideas", "location": "Attic"});
    let card = ask(&world, "change_meeting", moved).await.unwrap();
    assert!(card.contains(all) && !card.contains(quiet), "{card}");

    // Emails that were off and are turned on are news, unless everyone was told all of it before.
    let known = "If guests were already emailed about exactly this, nobody gets one.";
    let world = with(Some(three()), false).await;
    let turned_on = json!({"meeting": "Planning", "email_guests": true});
    let mut described = turned_on.clone();
    described["description"] = "Ideas".into();
    for change in [turned_on.clone(), described] {
        let card = ask(&world, "change_meeting", change).await.unwrap();
        assert!(card.contains(all) && card.contains(known) && !card.contains(quiet), "{card}");
    }
    let mut moved = turned_on;
    moved["location"] = "Attic".into();
    let card = ask(&world, "change_meeting", moved).await.unwrap();
    assert!(card.contains(all) && !card.contains(known), "{card}");
}

/// The list is new to everyone then, also to those who got an email before.
#[tokio::test]
async fn emails_turned_on_after_a_new_guest_promise_nobody_that_they_get_none() {
    let world = with(Some(three()), false).await;
    ask(&world, "change_meeting", add(&["maya"], Some(false))).await.unwrap();
    assert!(world.approve().await.contains("changed the meeting"));
    let turned_on = json!({"meeting": "Planning", "email_guests": true});
    let card = ask(&world, "change_meeting", turned_on).await.unwrap();
    let expected = "Emails: This emails all 4 guests, 2 of them outside the club. For some it can \
                    be the first invitation. If guests were already emailed about exactly this, \
                    nobody gets one.";
    assert!(card.contains(expected), "{card}");
}

#[tokio::test]
async fn deleting_says_who_gets_an_email() {
    for (guests, send_invites, expected) in [
        (Some(three()), true, "Emails: This emails all 3 guests, 2 of them outside the club."),
        (None, true, "Emails: This emails all guests. Dobby can't tell how many they are"),
        (Some(three()), false, "Emails: Nobody gets one, as before."),
    ] {
        let world = with(guests, send_invites).await;
        let card = ask(&world, "delete_meeting", json!({"meeting": "Planning"})).await.unwrap();
        assert!(card.contains(expected), "{card}");
    }
}

#[tokio::test]
async fn a_silent_meeting_says_that_an_email_would_be_the_first_one() {
    let world = with(Some(three()), false).await;
    let question = ask(&world, "change_meeting", add(&["maya"], None)).await.unwrap_err();
    assert!(question.contains("2 of them outside the club. For some it can be"), "{question}");
    assert!(question.contains("Nobody gets one, as before."), "{question}");
    let card = ask(&world, "change_meeting", add(&["maya"], Some(false))).await.unwrap();
    assert!(card.contains("Emails: Nobody gets one, as before."), "{card}");
    assert!(world.approve().await.contains("changed the meeting"));
    assert!(!saved(&world).send_invites);
}

#[tokio::test]
async fn a_number_that_is_not_known_is_said_to_be_unknown() {
    let world = with(None, true).await;
    let unknown = "This emails all guests. Dobby can't tell how many they are, or how many of \
                   them are outside the club.";
    let question = ask(&world, "change_meeting", add(&["maya"], None)).await.unwrap_err();
    assert!(question.contains(unknown), "{question}");
    let card = ask(&world, "change_meeting", add(&["maya"], Some(true))).await.unwrap();
    assert!(card.contains(unknown), "{card}");
}

#[tokio::test]
async fn everyone_who_comes_is_counted_once() {
    // Sam Sample and Maya are the team, and Sam Example is not. Those who left get nothing.
    let team = refs(&[("t1", "Design")]);
    let gone = refs(&[("u2", "Sam Sample"), ("u4", "Former officer")]);
    let guests = Guests { officers: gone, teams: team, ..Guests::default() };
    let world = with(Some(guests), true).await;
    let card = ask(&world, "change_meeting", add(&["Sam Example"], Some(true))).await.unwrap();
    assert!(card.contains("This emails all 3 guests, none of them outside the club."), "{card}");

    let world = with(Some(Guests { everyone: true, emails: 1, ..Guests::default() }), true).await;
    let title = json!({"meeting": "Planning", "title": "Retro"});
    let card = ask(&world, "change_meeting", title).await.unwrap();
    assert!(card.contains("This emails all 4 guests, 1 of them outside the club."), "{card}");
}

#[tokio::test]
async fn a_guest_is_taken_off_by_the_name_that_fits_a_guest() {
    let world = with(Some(three()), true).await;
    // There are two officers called Sam, and one of them is invited.
    let card = ask(&world, "change_meeting", remove(&["sam"], Some(true))).await.unwrap();
    let expected = "Taken off: Sam Sample\nEmails: This emails all 2 guests, all of them outside \
                    the club. Whoever is taken off can get one too.";
    assert!(card.contains(expected), "{card}");
    assert!(world.approve().await.contains("changed the meeting"));
    assert_eq!(invited(&world), [""; 0]);

    let both = refs(&[("u1", "Sam Example"), ("u2", "Sam Sample")]);
    let world = with(Some(Guests { officers: both, ..three() }), true).await;
    let refused = ask(&world, "change_meeting", remove(&["sam"], Some(true))).await.unwrap_err();
    assert!(refused.contains("Which “sam” do you mean: Sam Example or Sam Sample?"), "{refused}");
    assert!(refused.contains("Nothing is changed yet."), "{refused}");
}

#[tokio::test]
async fn a_guest_list_that_does_not_fit_is_told_before_a_card() {
    let team = Guests { teams: refs(&[("t1", "Design")]), ..Guests::default() };
    let everyone = Guests { everyone: true, ..Guests::default() };
    for (guests, change, told) in [
        (three(), add(&["sam"], Some(true)), "Which “sam” do you mean"),
        (three(), add(&["Zed"], Some(true)), "found no officer or team called “Zed”"),
        (three(), add(&["ada@club.example"], Some(true)), "found no officer or team"),
        (three(), add(&["Sam Sample"], Some(true)), "Sam Sample is a guest already."),
        (three(), remove(&["maya"], Some(true)), "Maya Synthetic isn't on the guest list"),
        (three(), remove(&["design"], Some(true)), "Design (team) isn't on the guest list"),
        (team.clone(), add(&["maya"], Some(true)), "Maya Synthetic is a guest already."),
        (team.clone(), add(&["design"], Some(true)), "Design (team) is a guest already."),
        (team, remove(&["maya"], Some(true)), "invited with a team or with everyone"),
        (everyone, remove(&["maya"], Some(true)), "invited with a team or with everyone"),
    ] {
        let world = with(Some(guests), true).await;
        let refused = ask(&world, "change_meeting", change).await.unwrap_err();
        assert!(refused.contains(told), "{refused}");
        assert_eq!(world.sent().len(), 0);
    }
    let world = with(Some(three()), true).await;
    let mut both = add(&["Sam Sample"], Some(true));
    both["remove_guests"] = json!(["Sam Sample"]);
    let refused = ask(&world, "change_meeting", both).await.unwrap_err();
    assert!(refused.contains("at once"), "{refused}");
}

#[tokio::test]
async fn a_team_can_go_while_one_of_it_stays() {
    let team = Guests { teams: refs(&[("t1", "Design")]), ..Guests::default() };
    let world = with(Some(team), false).await;
    let mut change = add(&["maya"], Some(false));
    change["remove_guests"] = json!(["design"]);
    let card = ask(&world, "change_meeting", change).await.unwrap();
    assert!(card.contains("New guests: Maya Synthetic\nTaken off: Design (team)"), "{card}");
    assert!(world.approve().await.contains("changed the meeting"));
    assert_eq!(invited(&world), ["u3"]);
}

#[tokio::test]
async fn a_meeting_without_guests_emails_nobody() {
    let world = with(Some(Guests::default()), false).await;
    let change = json!({"meeting": "Planning", "email_guests": true});
    let card = ask(&world, "change_meeting", change).await.unwrap();
    assert!(card.contains("Emails: The meeting has no guests to email."), "{card}");
    assert!(!card.contains("Guests who know"), "{card}");
}

#[tokio::test]
async fn a_guest_list_that_changed_after_the_card_stays_as_it_is() {
    let world = with(Some(three()), true).await;
    ask(&world, "change_meeting", add(&["maya"], Some(true))).await.unwrap();
    world.test.dashboard.edit(|state| {
        state.meetings[0].updated_at = Revision::new("2026-12-26T00:00:00.000Z");
        state.meetings[0].guests.as_mut().unwrap().emails = 90;
    });
    assert!(world.approve().await.contains("changed that meeting since you asked"));
    assert_eq!(invited(&world), ["u2"]);
}

#[tokio::test]
async fn an_older_dashboard_needs_an_update_first() {
    let world = with(None, true).await;
    let told = BotAnswer { features: vec!["dobby".into()], ..BotAnswer::default() };
    tell(&world, told).await;
    let refused = ask(&world, "change_meeting", add(&["maya"], Some(true))).await.unwrap_err();
    assert!(refused.contains("needs a newer version of the officer dashboard"), "{refused}");
    // Everything else about the meeting still works.
    let title = json!({"meeting": "Planning", "title": "Retro"});
    ask(&world, "change_meeting", title).await.unwrap();
}

/// Lets Dobby hear this from the dashboard.
pub async fn tell(world: &World, answer: BotAnswer) {
    let test = &world.test;
    test.dashboard.edit(|state| state.told = Some(Told::Heard(answer)));
    Reporter::new("1.0.0", test.app.now()).once(&test.app).await;
}
