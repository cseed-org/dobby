use super::World;
use dobby_app::features::onboarding::{
    ONBOARDING_CHECKLIST, ONBOARDING_LINKS, OnboardingLink, Welcome,
};
use dobby_core::{
    ErrorKind,
    clock::Clock as _,
    ids::UserId,
    ports::{
        dashboard::{ChangeKind, Officer, Ref},
        discord::{Destination, Member},
    },
};
use dobby_testkit::fakes::FakeDashboard;

pub const NEW: UserId = UserId::new(5);

fn events_team() -> Ref {
    Ref { id: "t1".into(), name: "Events".into() }
}

pub fn newcomer() -> Officer {
    Officer { name: "Ada".into(), teams: vec![events_team()], ..FakeDashboard::officer("u5", NEW) }
}

/// Dobby knows who was there before, and then someone new is on the dashboard and in the server.
async fn with_newcomer(officer: Officer) -> World {
    let world = World::new().await;
    world.test.dashboard.edit(|state| state.officers[0].teams = vec![events_team()]);
    world.later(6).await;
    assert_eq!(world.sent().len(), 0, "nobody who was there already");
    join(&world);
    world.test.dashboard.edit(|state| state.officers.push(officer));
    world
}

pub fn join(world: &World) {
    let member = Member { user: NEW, display_name: "Ada".into(), roles: [].into() };
    world.test.discord.edit(|state| state.members.insert(NEW, member));
}

fn welcomes(world: &World) -> Vec<String> {
    world.sent_to(Destination::Person(NEW))
}

#[tokio::test]
async fn a_new_officer_is_welcomed_once() {
    let world = with_newcomer(newcomer()).await;
    world.test.dashboard.edit(|state| {
        state.events.push(FakeDashboard::event("e1", "Synthetic mixer"));
        let mut other = FakeDashboard::event("e2", "Somebody else's");
        other.host_teams.clear();
        state.events.push(other);
    });
    world.changed(ChangeKind::Officer, "u5").await;
    let [welcome] = &welcomes(&world)[..] else { panic!("one welcome") };
    for part in
        ["Ada", "1. Fill in", "/email", "**Your team:** Events", "With Sam", "Synthetic mixer"]
    {
        assert!(welcome.contains(part), "{part} is missing in {welcome}");
    }
    assert!(!welcome.contains("Somebody else"));
    world.changed(ChangeKind::Officer, "u5").await;
    world.changed(ChangeKind::Team, "t1").await;
    assert_eq!(world.sent().len(), 1);
}

#[tokio::test]
async fn the_checklist_and_links_are_settings() {
    let world = with_newcomer(newcomer()).await;
    let (settings, now) = (world.test.app.services.store.settings(), world.test.clock.now());
    let steps = vec!["Bring cookies".to_owned()];
    settings.set(&ONBOARDING_CHECKLIST, &steps, None, now).await.unwrap();
    let link = |url: &str| OnboardingLink { label: "Handbook".into(), url: url.into() };
    let links = vec![link("https://docs.example/handbook"), link("not a link")];
    settings.set(&ONBOARDING_LINKS, &links, None, now).await.unwrap();
    world.changed(ChangeKind::Officer, "u5").await;
    let welcome = welcomes(&world).remove(0);
    assert!(welcome.contains("1. Bring cookies") && !welcome.contains("Fill in"));
    assert!(welcome.contains("https://docs.example/handbook"));
}

#[tokio::test]
async fn an_admin_sees_the_same_message_that_a_new_officer_gets() {
    let world = with_newcomer(Officer { teams: vec![], ..newcomer() }).await;
    let link = |label: &str, url: &str| OnboardingLink { label: label.into(), url: url.into() };
    let chosen = Welcome {
        steps: vec!["Bring **cookies**".into(), "Send me `/help`".into()],
        links: vec![link("Handbook [new]", "https://docs.example/handbook")],
    };
    let store = &world.test.app.services.store;
    let now = world.test.clock.now();
    store.settings().apply(chosen.changes().unwrap(), None, now).await.unwrap();
    assert_eq!(Welcome::read(store).await.unwrap(), chosen);
    world.changed(ChangeKind::Officer, "u5").await;

    let preview = chosen.preview().text().replace("(their name)", "Ada");
    let (start, rest) = preview.split_once("\n\n**Your team:**").unwrap();
    let (_, links) = rest.split_once("next events)").unwrap();
    assert_eq!(welcomes(&world), [format!("{start}{links}")]);
}

#[test]
fn a_welcome_that_would_not_arrive_as_typed_is_refused() {
    let link = |label: &str, url: &str| OnboardingLink { label: label.into(), url: url.into() };
    let good = Welcome { steps: vec!["Say hello".into()], links: vec![] };
    assert!(good.changes().is_ok(), "or this test shows nothing");
    for (wrong, says) in [
        (Welcome { steps: vec!["x".into(); 21], ..good.clone() }, "At most"),
        (Welcome { steps: vec!["x".repeat(301)], ..good.clone() }, "At most"),
        (Welcome { links: vec![link("a", "https://a.example"); 11], ..good.clone() }, "At most"),
        (
            Welcome { steps: vec!["See https://a.example".into()], ..good.clone() },
            "under the links",
        ),
        (Welcome { links: vec![link("", "https://a.example")], ..good.clone() }, "needs a name"),
        (Welcome { links: vec![link("a", "http://a.example")], ..good.clone() }, "https://"),
        (Welcome { links: vec![link("a", "https://me:pass@a.example")], ..good }, "https://"),
    ] {
        let refused = wrong.changes().err().unwrap();
        assert_eq!(refused.kind(), ErrorKind::InvalidInput);
        assert!(refused.user_text().contains(says), "{says}: {}", refused.user_text());
    }
}

#[tokio::test]
async fn whoever_links_discord_or_joins_later_is_welcomed_then() {
    let world = with_newcomer(Officer { discord_id: None, ..newcomer() }).await;
    world.changed(ChangeKind::Officer, "u5").await;
    world.test.discord.edit(|state| state.members.remove(&NEW));
    world.test.dashboard.edit(|state| state.officers[1] = newcomer());
    world.changed(ChangeKind::Officer, "u5").await;
    assert_eq!(welcomes(&world).len(), 0);
    // Nothing changes on the dashboard when they join.
    join(&world);
    world.later(61).await;
    world.later(61).await;
    assert_eq!(welcomes(&world).len(), 1);
}

#[tokio::test]
async fn a_failed_welcome_is_sent_again_only_if_it_did_not_arrive() {
    for (failure, times) in [(ErrorKind::RateLimited, 1), (ErrorKind::Timeout, 0)] {
        let world = with_newcomer(newcomer()).await;
        world.test.discord.edit(|state| state.fail_next_send = Some(failure));
        world.changed(ChangeKind::Officer, "u5").await;
        assert_eq!(welcomes(&world).len(), 0);
        world.changed(ChangeKind::Officer, "u5").await;
        assert_eq!(welcomes(&world).len(), times, "{failure:?}");
    }
}

#[tokio::test]
async fn closed_dms_and_inactive_officers_are_left_alone() {
    let world = with_newcomer(newcomer()).await;
    world.test.discord.edit(|state| state.closed_dms.insert(NEW));
    world.changed(ChangeKind::Officer, "u5").await;
    world.test.discord.edit(|state| state.closed_dms.clear());
    world.changed(ChangeKind::Officer, "u5").await;
    assert_eq!(welcomes(&world).len(), 0, "it was tried once");

    let world = with_newcomer(Officer { active: false, ..newcomer() }).await;
    world.changed(ChangeKind::Officer, "u5").await;
    assert_eq!(welcomes(&world).len(), 0);
}

#[tokio::test]
async fn one_persons_failed_welcome_does_not_stop_the_others() {
    let kim = UserId::new(6);
    let world = with_newcomer(newcomer()).await;
    world.test.dashboard.edit(|state| state.officers.push(FakeDashboard::officer("u6", kim)));
    let member = Member { user: kim, display_name: "Kim".into(), roles: [].into() };
    world.test.discord.edit(|state| {
        state.members.insert(kim, member);
        // Their account is gone.
        state.fail_next_send = Some(ErrorKind::NotFound);
    });
    world.changed(ChangeKind::Officer, "u5").await;
    assert_eq!(welcomes(&world).len(), 0);
    assert_eq!(world.sent_to(Destination::Person(kim)).len(), 1);
    world.changed(ChangeKind::Officer, "u5").await;
    assert_eq!(world.sent().len(), 1, "nobody is tried again");
}
