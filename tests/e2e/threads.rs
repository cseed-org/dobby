//! A conversation with Dobby in the server, in the real program: a mention, its thread, and a follow-up.

use dobby_app::app::ACCESS_POLICY;
use dobby_core::{access::AccessPolicy, ids::ChannelId};
use dobby_store::Store;
use dobby_testkit::{
    DobbyProcess,
    discord::SimulatedDiscord,
    model::{Answer, SimulatedModel},
};
use serde_json::json;

#[tokio::test(flavor = "multi_thread")]
async fn a_mention_is_answered_in_a_thread_where_the_conversation_goes_on() {
    let (discord, model) = (SimulatedDiscord::start(), SimulatedModel::start());
    let officer = discord.role("Officer");
    let (sam, kim) = (discord.person("Sam", &[officer]), discord.person("Kim", &[]));
    let channel = discord.private_channel("officers", &[officer]);
    let settings = [discord.settings(), model.settings()].concat();
    let mut dobby = DobbyProcess::new(env!("CARGO_BIN_EXE_dobby"), &settings);
    dobby.secret("DISCORD_TOKEN_FILE", SimulatedDiscord::TOKEN);
    dobby.secret("MODEL_API_KEY_FILE", "synthetic-model-key");
    let policy = AccessPolicy { officer: [officer].into(), ..AccessPolicy::default() };
    let now = "2026-12-26T12:00:00Z".parse().unwrap();
    let store = Store::open(&dobby.database()).unwrap();
    store.settings().set(&ACCESS_POLICY, &policy, None, now).await.unwrap();
    drop(store);
    dobby.start();
    discord.wait_until_connected();

    let says = |text: &str| {
        model.answer_next(Answer::Text(json!({"lane": "chat", "tools": []}).to_string()));
        model.answer_next(Answer::Text(text.into()));
    };
    let ask = |place, text: &str| {
        let text = format!("<@{}> {text}", SimulatedDiscord::DOBBY);
        ChannelId::new(discord.post(sam, place, &text).get())
    };
    says("Dobby will remember that!");
    let thread = ask(channel, "our demo day is October 3rd");
    discord.wait_for_message(thread, "Dobby will remember that!");
    assert!(discord.written_by_dobby().iter().all(|seen| seen.at.channel == thread));
    assert!(discord.seen_by(kim, thread).is_empty(), "only who sees the channel sees the thread");

    // The thread knows what was asked in the channel.
    says("It is on October 3rd.");
    ask(thread, "when is demo day?");
    discord.wait_for_message(thread, "It is on October 3rd.");
    let last = model.requests().pop().unwrap().to_string();
    assert!(last.contains("our demo day is October 3rd"), "{last}");

    // Where Dobby may start no threads, it answers in the channel.
    discord.set_threads(channel, SimulatedDiscord::DOBBY, false);
    says("Dobby is here.");
    ask(channel, "are you there?");
    discord.wait_for_message(channel, "Dobby is here.");

    assert!(dobby.stop().success(), "{}", dobby.log());
    assert!(!dobby.log().contains("demo day"), "what people write is not logged");
    assert_eq!((discord.unexpected(), model.unexpected()), (vec![], vec![]));
}
