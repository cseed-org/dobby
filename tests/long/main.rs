//! Long random runs of the real program, every night (`.github/workflows/nightly.yml`).
//!
//! By hand, on Linux: `LONG_SEED=7 LONG_STEPS=200 cargo test -p dobby --test long -- --ignored`.
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::print_stdout)]

use dobby_core::ids::{ChannelId, MessageId, UserId};
use dobby_testkit::{Simulation, model::Answer};
use jiff::{SignedDuration, Timestamp, civil::Date};
use serde_json::json;
use std::collections::{BTreeMap, BTreeSet};

const ZONE: &str = "America/Los_Angeles";
const ANSWER: &str = "Half of the members.";

fn setting(name: &str, otherwise: u64) -> u64 {
    std::env::var(name).map_or(otherwise, |value| value.parse().unwrap())
}

/// The same numbers for the same seed (SplitMix64).
struct Random(u64);

impl Random {
    fn below(&mut self, limit: u64) -> u64 {
        self.0 = self.0.wrapping_add(0x9E37_79B9_7F4A_7C15);
        let mixed = (self.0 ^ (self.0 >> 30)).wrapping_mul(0xBF58_476D_1CE4_E5B9);
        let mixed = (mixed ^ (mixed >> 27)).wrapping_mul(0x94D0_49BB_1331_11EB);
        (mixed ^ (mixed >> 31)) % limit
    }
}

struct Club {
    simulation: Simulation,
    now: Timestamp,
    officers: [UserId; 2],
    member: UserId,
    channel: ChannelId,
    /// Titles of the tasks that Dobby said it offers.
    offered: Vec<String>,
    /// Those whose DM did not come yet and that nobody accepted, and by when it has to be there.
    waiting: BTreeMap<String, Timestamp>,
    /// DMs as they were when they came. Buttons change them later.
    dms: Vec<String>,
    known: BTreeSet<MessageId>,
    reminders: BTreeMap<(UserId, Date), usize>,
}

impl Club {
    fn start() -> Self {
        let mut simulation = Simulation::new(env!("CARGO_BIN_EXE_dobby"));
        let officers = ["Sam", "Robin"].map(|name| simulation.officer(name));
        let member = simulation.member("Kim");
        let channel = simulation.discord.channel("general");
        simulation.model.answer_when("quorum", Answer::Text(ANSWER.into()));
        simulation.start();
        simulation.discord.wait_for_command("task");
        let now = Simulation::START.parse().unwrap();
        let (offered, dms, known) = (vec![], vec![], BTreeSet::new());
        let (waiting, reminders) = (BTreeMap::new(), BTreeMap::new());
        Self { simulation, now, officers, member, channel, offered, waiting, dms, known, reminders }
    }

    fn answers(&self) -> usize {
        let said = self.simulation.discord.written_by_dobby();
        said.iter().filter(|message| message.text.contains(ANSWER)).count()
    }

    fn ask(&mut self) {
        let before = self.answers();
        self.simulation.ask(self.member, self.channel, "what is a quorum?");
        assert_eq!(self.answers(), before + 1, "each question is answered once");
    }

    /// The power goes while Dobby may be answering.
    fn crash_during_a_question(&mut self) {
        let before = self.answers();
        let dobby = dobby_testkit::discord::SimulatedDiscord::DOBBY;
        let text = format!("<@{dobby}> what is a quorum?");
        self.simulation.discord.post(self.member, self.channel, &text);
        self.crash();
        assert!(self.answers() <= before + 1, "no question is answered twice");
    }

    fn crash(&mut self) {
        self.simulation.dobby.kill();
        self.simulation.start();
    }

    fn restart(&mut self) {
        assert!(self.simulation.dobby.stop().success(), "{}", self.simulation.dobby.log());
        self.simulation.start();
    }

    fn propose(&mut self, random: &mut Random) {
        let from = usize::try_from(random.below(2)).unwrap();
        let title = format!("Errand {}", self.offered.len() + 1);
        let days = i64::try_from(random.below(10)).unwrap() + 3;
        let due = self.local(self.now + SignedDuration::from_hours(24 * days)).0.to_string();
        let owner = self.officers[1 - from].get().to_string();
        let task = json!({"new": {"title": title, "due": due, "owner": owner}});
        let discord = &self.simulation.discord;
        let asked = discord.command(self.officers[from], self.channel, "task", &task);
        // Otherwise it was one too many for a day.
        if discord.answer(asked).text.starts_with("Proposed to") {
            self.waiting.insert(title.clone(), self.latest());
            self.offered.push(title);
        }
    }

    /// When the DM for an offer made now has to be there, whatever Dobby missed: three hours can be
    /// between two of them, and then it can wait for the end of the quiet hours.
    fn latest(&self) -> Timestamp {
        let (day, hour) = self.local(self.now + SignedDuration::from_hours(3));
        let day = if hour < 9 { day } else { day.tomorrow().unwrap() };
        day.at(9, 0, 0, 0).in_tz(ZONE).unwrap().timestamp()
    }

    /// Accepts the newest offer that still waits. The answer to an earlier one lists those too for
    /// which no DM came yet.
    fn accept(&mut self) {
        let discord = &self.simulation.discord;
        for person in self.officers {
            let mut seen = discord.seen_by(person, discord.dm(person));
            seen.reverse();
            let open = seen.iter().enumerate().find_map(|(at, message)| {
                let mut labels = message.buttons.iter();
                Some((at, message, labels.find(|label| label.starts_with("Accept"))?))
            });
            if let Some((at, message, label)) = open {
                let (_, number) = label.split_once(' ').unwrap();
                let task = format!("{number} **");
                // A long list comes in several messages, with the buttons on the last.
                let mut parts = seen[at..].iter().map(|part| part.text.split_once(&task));
                let (_, title) = parts.find_map(|part| part).unwrap();
                let (title, _) = title.split_once("**").unwrap();
                self.waiting.remove(title);
                let pressed = discord.press(person, message.at.message, label);
                discord.answer(pressed);
                return;
            }
        }
    }

    /// The day and the hour for the club.
    fn local(&self, at: Timestamp) -> (Date, i8) {
        let local = at.in_tz(ZONE).unwrap();
        (local.date(), local.hour())
    }

    /// Lets time pass, and checks every DM that came.
    fn wait(&mut self, time: SignedDuration) {
        // What the last step set off, such as an offer, still belongs to the time before.
        self.simulation.set_time(&self.now.to_string());
        self.look();
        let before = self.dms.len();
        self.now += time;
        self.simulation.set_time(&self.now.to_string());
        self.look();
        let (_, hour) = self.local(self.now);
        assert!((9..21).contains(&hour) || self.dms.len() == before, "a DM came at {hour}:00");
        let late: Vec<_> = self.waiting.iter().filter(|(_, latest)| **latest <= self.now).collect();
        assert!(late.is_empty(), "at {} there is still no DM for {late:?}", self.now);
    }

    fn look(&mut self) {
        let (day, _) = self.local(self.now);
        for person in self.officers {
            let dm = self.simulation.discord.dm(person);
            for message in self.simulation.discord.seen_by(person, dm) {
                if !self.known.insert(message.at.message) {
                    continue;
                }
                assert!(message.pings.is_empty(), "{message:?}");
                if message.text.starts_with("Your tasks:") {
                    let reminders = self.reminders.entry((person, day)).or_default();
                    *reminders += 1;
                    assert_eq!(*reminders, 1, "one reminder a day");
                }
                if message.text.contains("Will you take") {
                    for title in &self.offered {
                        let name = format!("**{title}**");
                        let is_repeat = message.text.contains(&name)
                            && self
                                .dms
                                .iter()
                                .any(|dm| dm.contains("Will you take") && dm.contains(&name));
                        assert!(!is_repeat, "{title} was offered in two DMs");
                    }
                }
                self.waiting.retain(|title, _| !message.text.contains(&format!("**{title}**")));
                self.dms.push(message.text);
            }
        }
    }

    fn end(mut self) {
        // Everything that waits gets the time it needs.
        for _ in 0..24 {
            self.wait(SignedDuration::from_hours(2));
        }
        assert!(!self.offered.is_empty() && !self.reminders.is_empty(), "too short a run");
        self.simulation.end();
    }
}

/// Says how to repeat a run that failed, after everything else it wrote.
struct Repeat {
    seed: u64,
    steps: u64,
}

impl Drop for Repeat {
    fn drop(&mut self) {
        if std::thread::panicking() {
            let Self { seed, steps } = self;
            println!(
                "Repeat it with: LONG_SEED={seed} LONG_STEPS={steps} cargo test --locked -p dobby --test long -- --ignored"
            );
        }
    }
}

/// Half an hour to eight hours pass between two steps: 400 steps are about ten weeks.
#[test]
#[ignore = "takes minutes: runs every night"]
fn weeks_with_crashes_lose_nothing_and_repeat_nothing() {
    let (seed, steps) = (setting("LONG_SEED", 1), setting("LONG_STEPS", 200));
    let _repeat = Repeat { seed, steps };
    let mut random = Random(seed);
    let mut club = Club::start();
    for step in 0..steps {
        let what = random.below(10);
        println!("step {step} at {}: {what}", club.now);
        match what {
            0 | 1 => club.ask(),
            // Several at once: the later ones have to wait for the next DM.
            2 | 3 => (0..=random.below(3)).for_each(|_| club.propose(&mut random)),
            4 | 5 => club.accept(),
            6 => club.crash(),
            7 => club.crash_during_a_question(),
            8 => club.restart(),
            _ => club.simulation.discord.drop_connection(),
        }
        let half_hours = i64::try_from(random.below(16)).unwrap() + 1;
        club.wait(SignedDuration::from_mins(30 * half_hours));
    }
    club.end();
}
