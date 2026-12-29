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
    /// How many tasks were offered.
    offered: usize,
    /// Titles of those that nobody accepted yet, and whom they are offered to.
    waiting: BTreeMap<String, UserId>,
    /// How many DMs came.
    dms: usize,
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
        let (offered, dms, known) = (0, 0, BTreeSet::new());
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
        let title = format!("Errand {}", self.offered + 1);
        let days = i64::try_from(random.below(10)).unwrap() + 3;
        let due = self.local(self.now + SignedDuration::from_hours(24 * days)).0.to_string();
        let owner = self.officers[1 - from];
        let task = json!({"new": {"title": title, "due": due, "owner": owner.get().to_string()}});
        let discord = &self.simulation.discord;
        let asked = discord.command(self.officers[from], self.channel, "task", &task);
        // Otherwise it was one too many for a day.
        if discord.answer(asked).text.starts_with("Proposed to") {
            self.waiting.insert(title, owner);
            self.offered += 1;
        }
    }

    /// Someone looks at their list, which has every offer that waits, and accepts one.
    fn accept(&mut self) {
        let discord = &self.simulation.discord;
        for person in self.officers {
            let waiting = self.waiting.values().filter(|owner| **owner == person).count();
            if waiting == 0 {
                continue;
            }
            let asked = discord.command(person, self.channel, "task", &json!({"list": {}}));
            let (message, label) = discord.wait_for_button(asked, "Accept");
            let parts = discord.answers(asked);
            let text: String = parts.iter().map(|part| format!("{}\n", part.text)).collect();
            let offers = text.lines().filter(|line| line.contains("(proposed by")).count();
            assert_eq!(offers, waiting.min(10), "{text}");
            let (_, number) = label.split_once(' ').unwrap();
            let (_, title) = text.split_once(&format!("{number} **")).unwrap();
            let (title, _) = title.split_once("**").unwrap();
            assert_eq!(self.waiting.remove(title), Some(person), "{text}");
            let pressed = discord.press(person, message, &label);
            let news = discord.answer(pressed).text;
            assert!(news.starts_with("You took"), "{news}");
            return;
        }
    }

    /// The day and the hour for the club.
    fn local(&self, at: Timestamp) -> (Date, i8) {
        let local = at.in_tz(ZONE).unwrap();
        (local.date(), local.hour())
    }

    /// Lets time pass, and checks every DM that came.
    fn wait(&mut self, time: SignedDuration) {
        // What the last step set off still belongs to the time before.
        self.simulation.set_time(&self.now.to_string());
        self.look();
        let before = self.dms;
        self.now += time;
        self.simulation.set_time(&self.now.to_string());
        self.look();
        let (_, hour) = self.local(self.now);
        assert!((9..21).contains(&hour) || self.dms == before, "a DM came at {hour}:00");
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
                for words in ["proposed by", "take it over"] {
                    assert!(!message.text.contains(words), "an offer sends no DM: {message:?}");
                }
                self.dms += 1;
            }
        }
    }

    fn end(mut self) {
        // Everything that waits gets the time it needs.
        for _ in 0..24 {
            self.wait(SignedDuration::from_hours(2));
        }
        assert!(self.offered > 0 && !self.reminders.is_empty(), "too short a run");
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
            // Several at once.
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
