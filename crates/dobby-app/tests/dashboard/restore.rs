//! Between the backup and the restore, Dobby told people things that the backup doesn't know of.

use super::{
    OFFICER, World, all_features,
    countdown::{NEWS, see},
    onboarding::{NEW, join, newcomer},
    requests,
};
use dobby_app::{App, Registry, Services, features::countdown::LATE_EVENT_CHANNEL};
use dobby_core::{
    clock::Clock as _,
    ids::UserId,
    ports::{
        dashboard::{ChangeKind, PurchaseStatus},
        discord::{Destination, Member},
    },
};
use dobby_store::Store;
use dobby_testkit::fakes::FakeDashboard;
use jiff::civil::date;
use std::{path::Path, sync::Arc};

/// Starts again on this backup.
async fn restore(world: &mut World, backup: &Path) {
    let store = Store::open(backup).unwrap();
    store.finish_restore(world.test.clock.now()).await.unwrap();
    let services = Services { store, ..world.test.app.services.clone() };
    world.test.app = Arc::new(App::new(services, Registry::new(&all_features()).unwrap()));
}

fn told(world: &World) -> [usize; 3] {
    [Destination::Person(OFFICER), Destination::Person(NEW), Destination::Channel(NEWS)]
        .map(|to| world.sent_to(to).len())
}

#[tokio::test]
async fn nothing_is_said_twice_after_a_restore() {
    let mut world = requests::world().await;
    world.test.clock.set("2026-12-26T18:00:00Z".parse().unwrap());
    let settings = world.test.app.services.store.settings();
    settings.set(&LATE_EVENT_CHANNEL, &NEWS, None, world.test.clock.now()).await.unwrap();
    see(&world, OFFICER, true);
    requests::fill_in_purchase(&world).await;
    world.say(31, "done").await;
    world.approve().await;
    world.later(6).await;
    let folder = tempfile::tempdir().unwrap();
    let backup = folder.path().join("backup.sqlite3");
    world.test.app.services.store.backup(&backup).await.unwrap();

    let before = told(&world);
    join(&world);
    let id = world.test.dashboard.edit(|state| {
        state.officers.push(newcomer());
        state.events[0].design.open = 1;
        state.events[0].design.due_date = Some(date(2026, 12, 24));
        state.purchases[0].1.status = PurchaseStatus::Approved;
        state.purchases[0].1.id.clone()
    });
    world.changed(ChangeKind::Officer, "u5").await;
    world.changed(ChangeKind::PurchaseRequest, &id).await;
    world.later(31).await;
    let once = before.map(|count| count + 1);
    assert_eq!(told(&world), once);

    restore(&mut world, &backup).await;
    world.changed(ChangeKind::Officer, "u5").await;
    world.changed(ChangeKind::PurchaseRequest, &id).await;
    world.later(61).await;
    assert_eq!(told(&world), once, "they know it already");

    // What is new is told as ever.
    let kim = UserId::new(6);
    let member = Member { user: kim, display_name: "Kim".into(), roles: [].into() };
    world.test.discord.edit(|state| state.members.insert(kim, member));
    world.test.dashboard.edit(|state| {
        state.officers.push(FakeDashboard::officer("u6", kim));
        state.events[0].purchases.waiting = 1;
        state.events[0].purchases.needed_by = Some(date(2026, 12, 25));
        state.purchases[0].1.status = PurchaseStatus::Fulfilling;
    });
    world.changed(ChangeKind::Officer, "u6").await;
    world.changed(ChangeKind::PurchaseRequest, &id).await;
    world.later(31).await;
    assert_eq!(told(&world), [once[0] + 1, once[1], once[2] + 1]);
    assert_eq!(world.sent_to(Destination::Person(kim)).len(), 1);
}
