//! `/email`: where an officer's own meeting invitations go.

use super::{OFFICER, World, guests::tell};
use dobby_app::router::RequestKind;
use dobby_core::{
    ErrorKind,
    ids::{GuildId, UserId},
    ports::{dashboard::BotAnswer, discord::Destination},
};
use dobby_testkit::fakes::FakeDashboard;
use twilight_model::application::interaction::application_command::{
    CommandDataOption, CommandOptionValue,
};

const ACCOUNT: &str = "sam@example.org";
const OTHER: &str = "calendar@example.org";

async fn world() -> World {
    let world = World::new().await;
    world.test.dashboard.edit(|state| state.addresses.insert(ACCOUNT.into(), "u1".into()));
    world
}

async fn set(world: &World, address: &str) -> String {
    world.command("email", Some(("address", address))).await
}

async fn reset(world: &World, address: Option<&str>) -> String {
    let option = |name: &str, value| CommandDataOption { name: name.into(), value };
    let mut options = vec![option("reset", CommandOptionValue::Boolean(true))];
    options.extend(address.map(|it| option("address", CommandOptionValue::String(it.into()))));
    let kind = RequestKind::Command { name: "email".into(), options, resolved: None };
    world.request(Some(GuildId::new(9)), kind).await.unwrap_or_else(|refusal| refusal)
}

/// The officer's own choice on the dashboard.
fn chosen(world: &World) -> Option<String> {
    world.test.dashboard.edit(|state| state.calendar_emails.get("u1").cloned())
}

#[tokio::test]
async fn it_shows_the_address_changes_it_after_a_card_and_goes_back() {
    let world = world().await;
    let shown = world.command("email", None).await;
    assert!(shown.contains(&format!("go to **{ACCOUNT}**. That is your account's")), "{shown}");

    let answer = set(&world, " Calendar@Example.org ").await;
    assert_eq!(answer, "I sent you a DM.");
    let card = world.sent_to(Destination::Person(OFFICER)).join("\n");
    assert!(card.contains(&format!("Now: {ACCOUNT}\nFrom now on: {OTHER}")), "{card}");
    assert_eq!(chosen(&world), None, "not before the approval");
    let done = world.approve().await;
    assert!(done.contains("Your meeting invitations go there now."), "{done}");
    assert_eq!(chosen(&world).as_deref(), Some(OTHER));
    let shown = world.command("email", None).await;
    assert!(shown.contains(&format!("go to **{OTHER}**. You chose this one.")), "{shown}");
    assert!(shown.contains(ACCOUNT), "{shown}");

    reset(&world, None).await;
    assert!(world.approve().await.contains("go there now"));
    assert_eq!(chosen(&world), None);
    // In the channel stands no address.
    let elsewhere = world.sent().into_iter().filter(|sent| sent.to != Destination::Person(OFFICER));
    assert!(elsewhere.map(|sent| sent.message.text()).all(|text| !text.contains('@')));
}

#[tokio::test]
async fn it_is_only_about_the_person_who_asks() {
    let world = world().await;
    world.test.dashboard.edit(|state| {
        state.officers.push(FakeDashboard::officer("u2", UserId::new(502)));
        state.addresses.insert("robin@example.org".into(), "u2".into());
        state.calendar_emails.insert("u2".into(), "robin.calendar@example.org".into());
    });
    let shown = world.command("email", None).await;
    assert!(!shown.contains("robin"), "{shown}");
    // Taken by someone else, whichever of the two it is.
    for taken in ["robin@example.org", "robin.calendar@example.org"] {
        set(&world, taken).await;
        let refused = world.approve().await;
        assert!(refused.contains("belongs to another officer"), "{refused}");
        assert_eq!(chosen(&world), None);
    }
    let theirs = world.test.dashboard.edit(|state| state.calendar_emails["u2"].clone());
    assert_eq!(theirs, "robin.calendar@example.org");
}

#[tokio::test]
async fn what_can_not_work_is_told_without_a_card() {
    let world = world().await;
    let long = format!("{}@example.org", "a".repeat(250));
    for wrong in ["nowhere", "@example.org", "sam@example", "a b@example.org", "a@b@c.org", &long] {
        let refused = set(&world, wrong).await;
        assert!(refused.contains("no email address"), "{wrong}: {refused}");
    }
    assert!(set(&world, "SAM@example.org").await.contains("go there already"));
    assert!(reset(&world, None).await.contains("go there already"));
    assert!(reset(&world, Some(OTHER)).await.contains("not both"));
    world.test.dashboard.edit(|state| state.addresses.clear());
    assert!(world.command("email", None).await.contains("has no address"));
    assert!(reset(&world, None).await.contains("has no address"));
    assert_eq!(world.sent().len(), 0);
}

#[tokio::test]
async fn a_dashboard_that_is_older_or_away_is_told_plainly() {
    let world = world().await;
    world.test.dashboard.fail_next(ErrorKind::Unavailable);
    let away = world.command("email", None).await;
    assert!(away.contains(ErrorKind::Unavailable.user_text()), "{away}");
    // One that doesn't say what it has, and has no such place.
    world.test.dashboard.fail_next(ErrorKind::NotFound);
    let older = world.command("email", None).await;
    assert!(older.contains("needs a newer version"), "{older}");
    tell(&world, BotAnswer { features: vec!["dobby".into()], ..BotAnswer::default() }).await;
    for answer in [world.command("email", None).await, set(&world, OTHER).await] {
        assert!(answer.contains("needs a newer version of the officer dashboard"), "{answer}");
    }
    assert_eq!(world.sent().len(), 0);
}
