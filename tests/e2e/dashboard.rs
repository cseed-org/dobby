//! What Dobby does by itself when something changes on the officer dashboard.

use dobby_testkit::{Simulation, dashboard::SimulatedDashboard};

#[test]
fn a_new_officer_is_welcomed_once_also_after_a_crash() {
    let dashboard = SimulatedDashboard::start();
    let mut club = Simulation::with(env!("CARGO_BIN_EXE_dobby"), &dashboard.settings());
    club.dobby.secret("DASHBOARD_TOKEN_FILE", SimulatedDashboard::TOKEN);
    let (sam, ada) = (club.officer("Sam"), club.officer("Ada"));
    dashboard.set_time(Simulation::START);
    dashboard.officer(sam, "Sam");
    club.start();
    let set_time = |club: &mut Simulation, time: &str| {
        dashboard.set_time(time);
        club.set_time(time);
    };
    set_time(&mut club, "2026-12-26T20:06:00Z");
    assert!(club.discord.written_by_dobby().is_empty(), "Sam was there already");

    // She joins while Dobby is off.
    club.dobby.kill();
    dashboard.officer(ada, "Ada");
    set_time(&mut club, "2026-12-26T21:30:00Z");
    club.start();
    let welcome = club.discord.wait_for_message(club.discord.dm(ada), "Welcome to the officers");
    assert!(welcome.text.contains("Ada") && welcome.pings.is_empty(), "{welcome:?}");

    club.dobby.kill();
    club.start();
    set_time(&mut club, "2026-12-26T23:30:00Z");
    assert_eq!(club.discord.written_by_dobby().len(), 1, "once, and only to her");
    assert_eq!(dashboard.unexpected(), [""; 0]);
    club.end();
}
