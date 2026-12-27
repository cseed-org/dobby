//! Dobby in Discord: its commands, private answers, and a connection that breaks.

use dobby_testkit::{
    DobbyProcess,
    discord::{Failure, SimulatedDiscord},
};
use serde_json::json;

fn dobby(discord: &SimulatedDiscord) -> DobbyProcess {
    let mut dobby = DobbyProcess::new(env!("CARGO_BIN_EXE_dobby"), &discord.settings());
    dobby.secret("DISCORD_TOKEN_FILE", SimulatedDiscord::TOKEN);
    dobby
}

#[test]
fn it_registers_commands_answers_and_survives_a_dropped_connection() {
    let discord = SimulatedDiscord::start();
    let (sam, kim) = (discord.person("Sam", &[]), discord.person("Kim", &[]));
    let channel = discord.channel("general");
    let mut dobby = dobby(&discord);
    // The first try to register fails, and the next one works.
    discord.fail_next("PUT", "/commands", Failure::Status(500));
    dobby.start();
    discord.wait_for_command("help");
    let help = discord.answer(discord.command(sam, channel, "help", &json!({})));
    assert!(help.text.contains("/help"), "{help:?}");
    assert_eq!(help.private_to, Some(sam));
    assert!(discord.seen_by(kim, channel).is_empty());

    discord.drop_connection();
    let help = discord.answer(discord.command(kim, channel, "help", &json!({})));
    assert_eq!(help.private_to, Some(kim));
    assert_eq!(discord.connections(), (1, 1), "it resumed");
    let dm = discord.dm(sam);
    assert!(discord.answer(discord.command(sam, dm, "help", &json!({}))).text.contains("/help"));

    assert!(dobby.stop().success(), "{}", dobby.log());
    dobby.start();
    discord.wait_until_connected();
    let help = discord.answer(discord.command(sam, channel, "help", &json!({})));
    assert!(help.text.contains("/help"));
    assert!(dobby.stop().success(), "{}", dobby.log());
    assert!(!dobby.log().contains(SimulatedDiscord::TOKEN));
    assert_eq!(discord.unexpected(), [""; 0]);
}

#[test]
fn it_says_which_intent_is_missing_and_keeps_running() {
    let discord = SimulatedDiscord::start();
    // The text of messages.
    discord.refuse_intents(1 << 15);
    let mut dobby = dobby(&discord);
    dobby.start();
    for _ in 0..200 {
        if dobby.log().contains("Message Content Intent") {
            break;
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert!(dobby.log().contains("Message Content Intent"), "{}", dobby.log());
    assert!(dobby.command(&["health", "live"]).status.success());
    assert!(dobby.stop().success());
}
