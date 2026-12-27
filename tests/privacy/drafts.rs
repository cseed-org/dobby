//! Drafts of public posts are only where officers read, in the real program.

use dobby_testkit::{Simulation, model::Answer};
use serde_json::json;

#[test]
fn a_draft_asked_for_in_an_open_channel_is_not_shown_there() {
    const DRAFT: &str = "Our secret guest is a wombat";
    let mut club = Simulation::new(env!("CARGO_BIN_EXE_dobby"));
    let sam = club.officer("Sam");
    let channel = club.discord.channel("general");
    club.start();
    let lane = json!({"lane": "change", "tools": ["post_to_linkedin"]});
    club.model.answer_next(Answer::Text(lane.to_string()));
    club.model.answer_next(Answer::tool("post_to_linkedin", &json!({"text": DRAFT})));
    club.ask(sam, channel, "post on LinkedIn who our guest is");

    assert_eq!(club.model.requests().len(), 2, "the model wrote the draft");
    let said = club.discord.written_by_dobby();
    assert_eq!(said.len(), 1, "{said:?}");
    let refusal = "People who aren't officers can read this. Ask in a channel for officers only, or \
                   have an admin choose one on Dobby's page.";
    assert_eq!(said[0].text, refusal);
    assert!(!club.dobby.log().contains("wombat"));
    club.end();
}
