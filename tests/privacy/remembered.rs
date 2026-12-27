//! What Dobby remembers of a channel, in the real program: from Discord into the database, and from
//! there into `/ask`, `/catchup` and the weekly digest. Once people take something back, the next
//! answer and the next digest don't use it.

use dobby_app::{features::digest::DigestPlan, memory::ASK_TOOL};
use dobby_core::{
    ids::{ChannelId, UserId},
    schedule::Weekday,
};
use dobby_store::Store;
use dobby_testkit::{Simulation, discord::SimulatedDiscord, model::Answer};
use jiff::civil::time;
use serde_json::{Value, json};
use std::collections::BTreeSet;

/// One message says each of them, in a channel of its own. The summary and the decision made from it
/// say it again, so an answer could have it from three places.
const EDITED: &str = "apricots";
const DELETED: &str = "blueberries";
const SWITCHED_OFF: &str = "cucumbers";
const HIDDEN: &str = "dumplings";
const KEPT: &str = "eggplants";
/// What the first one says after it was edited.
const NEW: &str = "falafel";
/// Said right after the second one, and it stays when that is deleted.
const BESIDE: &str = "plates";

const QUESTION: &str = "what does the mixer need?";

struct World {
    club: Simulation,
    /// Says something when the test needs to know that Dobby is up to date.
    robin: UserId,
    /// Where people ask. Dobby doesn't remember it.
    lobby: ChannelId,
}

/// The database, as Dobby's page would change it. `run` gets it while the program may be running.
fn with_store(club: &Simulation, run: impl AsyncFnOnce(Store)) {
    let runtime = tokio::runtime::Builder::new_current_thread().enable_all().build().unwrap();
    runtime.block_on(async { run(Store::open(&club.dobby.database()).unwrap()).await });
}

/// What the model makes of the message with this word.
fn summary(word: &str) -> Answer {
    let sources = json!([{"source": 1, "quote": format!("the mixer needs {word}")}]);
    let claim = json!({"text": format!("Sam wants {word} for the mixer."), "sources": sources});
    let decision = json!({
        "subject": "Mixer shopping", "value": word, "status": "decided", "sources": sources,
    });
    let topic = json!({"title": "Shopping", "claims": [claim], "decisions": [decision]});
    Answer::Text(json!({"topics": [topic]}).to_string())
}

impl World {
    /// Uses a command in the lobby and returns all that Dobby answered.
    fn command(&self, person: UserId, name: &str, options: &Value) -> String {
        let discord = &self.club.discord;
        let asked = discord.command(person, self.lobby, name, options);
        discord.answer(asked);
        let answers = discord.answers(asked);
        assert!(answers.iter().all(|answer| answer.private_to == Some(person)), "{answers:?}");
        answers.into_iter().map(|answer| answer.text).collect()
    }

    /// What the model will answer from the sources it gets.
    fn will_answer(&self) {
        // The first source is a decision, and all of them begin like this.
        let sources = json!([{"source": 1, "quote": "Mixer shopping:"}]);
        let sentence = json!({"text": "It needs food.", "sources": sources});
        self.club.model.answer_next(Answer::Text(json!({"sentences": [sentence]}).to_string()));
    }

    /// Asks what the mixer needs, and returns what the model got to read for it.
    fn ask(&self, person: UserId) -> String {
        self.will_answer();
        let before = self.club.model.requests().len();
        let answer = self.command(person, "ask", &json!({"question": QUESTION}));
        let link = format!("https://discord.com/channels/{}/", SimulatedDiscord::GUILD);
        assert!(answer.starts_with("It needs food.") && answer.contains(&link), "{answer}");
        let requests = self.club.model.requests();
        assert_eq!(requests.len(), before + 1, "one question, one request");
        requests[before].to_string()
    }

    /// The same by mentioning Dobby in the lobby, where everyone reads the answer.
    fn mention(&mut self, person: UserId) -> String {
        let lane = json!({"lane": "read", "tools": [ASK_TOOL]});
        self.club.model.answer_next(Answer::Text(lane.to_string()));
        self.club.model.answer_next(Answer::tool(ASK_TOOL, &json!({"question": QUESTION})));
        self.will_answer();
        self.club.ask(person, self.lobby, QUESTION);
        let answer = self.club.discord.written_by_dobby().pop().unwrap();
        assert!(answer.text.starts_with("It needs food."), "{answer:?}");
        self.club.model.requests().pop().unwrap().to_string()
    }

    fn catch_up(&self, person: UserId) -> String {
        self.command(person, "catchup", &json!({}))
    }

    /// Returns when Dobby has handled everything that happened in Discord before.
    fn let_dobby_hear(&mut self) {
        self.club.say(self.robin, self.lobby, "Good evening");
    }
}

/// Which of the words are in this text.
fn words(text: &str) -> Vec<&'static str> {
    let all = [EDITED, DELETED, SWITCHED_OFF, HIDDEN, KEPT, NEW];
    all.into_iter().filter(|word| text.contains(word)).collect()
}

/// Five remembered messages with their summaries and decisions; then all but one are taken back, each
/// in another way, and the next answers must not use them.
fn what_is_taken_back_is_not_used(is_missed: bool) {
    let mut club = Simulation::new(env!("CARGO_BIN_EXE_dobby"));
    let (sam, robin) = (club.officer("Sam"), club.officer("Robin"));
    let (lobby, news) = (club.discord.channel("lobby"), club.discord.channel("news"));
    let before = [EDITED, DELETED, SWITCHED_OFF, HIDDEN, KEPT];
    let [edited, deleted, switched_off, hidden, kept] =
        before.map(|word| club.discord.channel(&format!("about-{}", &word[..1])));
    let channels = [edited, deleted, switched_off, hidden, kept];
    let now = Simulation::START.parse().unwrap();
    with_store(&club, async |store| {
        store.channels().remember(BTreeSet::from(channels), sam, now).await.unwrap();
        let plan = DigestPlan { channel: news, day: Weekday::Monday, time: time(9, 0, 0, 0) };
        let changes = DigestPlan::changes(Some(plan), "America/Los_Angeles").unwrap();
        store.settings().apply(changes, Some(sam), now).await.unwrap();
    });
    club.start();
    club.discord.wait_for_command("ask");
    club.discord.wait_for_command("catchup");

    let post =
        |(channel, word)| club.discord.post(sam, channel, &format!("The mixer needs {word}"));
    let posts = [0, 1, 2, 3, 4].map(|at| post((channels[at], before[at])));
    club.discord.post(sam, deleted, &format!("I can bring some {BESIDE}"));
    // Asked after each summary, whether its decision replaces an earlier one.
    let pairs = Answer::Text(json!({"pairs": []}).to_string());
    club.model.answer_when("settle exactly the same question", pairs);
    before.into_iter().chain([NEW]).for_each(|word| club.model.answer_when(word, summary(word)));
    // Without the message before it, there is nothing to sum up.
    club.model.answer_when(BESIDE, Answer::Text(json!({"topics": []}).to_string()));
    let mut world = World { club, robin, lobby };
    world.let_dobby_hear();
    world.club.set_time("2026-12-26T21:30:00Z");

    let sent = world.ask(sam);
    assert_eq!(words(&sent), before);
    for word in before {
        let made = [format!("needs {word}"), format!("wants {word}"), format!("shopping: {word}")];
        assert!(made.iter().all(|text| sent.contains(text)), "all three about {word}: {sent}");
    }
    let shown = world.catch_up(sam);
    assert_eq!(words(&shown), before, "{shown}");
    assert!(!shown.contains("Not summarized yet"), "{shown}");

    let discord = &world.club.discord;
    if is_missed {
        discord.go_down();
    }
    discord.edit(posts[0], &format!("The mixer needs {NEW}"));
    discord.delete(deleted, &[posts[1]]);
    with_store(&world.club, async |store| {
        store.channels().forget([switched_off].into(), sam, now).await.unwrap();
    });
    discord.set_visible(hidden, sam, false);
    if is_missed {
        discord.come_back();
        discord.wait_until_connected();
    }
    world.let_dobby_hear();

    let taken_back = world.club.model.requests().len();

    // At once. What the edited message says now may take a minute.
    let sent = world.ask(sam);
    let found = words(&sent);
    assert!(found.contains(&KEPT), "{sent}");
    assert!(found.iter().all(|word| [KEPT, NEW].contains(word)), "{found:?}: {sent}");
    assert_eq!(words(&world.catch_up(sam)), [KEPT]);

    world.club.set_time("2026-12-26T21:35:00Z");
    let sent = world.ask(sam);
    assert_eq!(words(&sent), [KEPT, NEW], "{sent}");
    let shown = world.catch_up(sam);
    assert_eq!(words(&shown), [KEPT], "{shown}");
    assert!(shown.contains(&format!("<#{edited}>: 1 message")), "the new text waits: {shown}");
    // Only Sam lost a channel, so it was the permission that decided.
    assert_eq!(words(&world.ask(robin)), [HIDDEN, KEPT, NEW]);
    assert_eq!(words(&world.catch_up(robin)), [HIDDEN, KEPT]);

    // Robin sees that channel, but Sam reads the lobby too.
    let sent = world.mention(robin);
    assert_eq!(words(&sent), [KEPT, NEW], "{sent}");

    // The new text gets its summary first. Sam reads the digest too, so it can't use what Sam can't see.
    world.club.set_time("2026-12-26T22:35:00Z");
    world.club.set_time("2026-12-28T17:05:00Z");
    let digest = world.club.discord.wait_for_message(news, "Weekly digest").text;
    assert_eq!(words(&digest), [KEPT, NEW], "{digest}");

    // Dobby also asked the model by itself since then, such as about what was left of a conversation.
    let later: Vec<_> =
        world.club.model.requests()[taken_back..].iter().map(Value::to_string).collect();
    assert!(
        later.iter().any(|sent| sent.contains(BESIDE) && !sent.contains(QUESTION)),
        "{later:?}"
    );
    for sent in later {
        let found = words(&sent);
        let is_clean = found.iter().all(|word| [HIDDEN, KEPT, NEW].contains(word));
        assert!(is_clean, "{found:?}: {sent}");
    }
    world.club.end();
}

#[test]
fn what_people_take_back_is_not_in_the_next_answer() {
    what_is_taken_back_is_not_used(false);
}

#[test]
fn what_people_took_back_during_an_outage_is_not_in_the_next_answer() {
    what_is_taken_back_is_not_used(true);
}
