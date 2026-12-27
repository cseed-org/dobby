# Testing

The suites, their CI jobs and the commands are in [AGENTS.md](../AGENTS.md#tests). This page says how to test the whole
program, which test holds each privacy promise, and what only a person can check.

## Test the whole program

`DobbyProcess` runs the real program in a folder of its own. It connects to simulated services on the same machine, so a
test needs no network, account or key.

```rust
let discord = SimulatedDiscord::start();
let model = SimulatedModel::start();
let sam = discord.person("Sam", &[]);
let channel = discord.channel("general");

let settings = discord.settings() + &model.settings();
let mut dobby = DobbyProcess::new(env!("CARGO_BIN_EXE_dobby"), &settings);
dobby.secret("DISCORD_TOKEN_FILE", SimulatedDiscord::TOKEN);
dobby.secret("MODEL_API_KEY_FILE", SimulatedModel::KEY);
dobby.start();

discord.wait_for_command("help");
let asked = discord.command(sam, channel, "help", &json!({}));
assert!(discord.answer(asked).text.contains("/help"));
assert!(discord.unexpected().is_empty());
```

- **What people see:** `seen_by(person, channel)` follows Discord's permissions and includes that person's private answers.
  `written_by_dobby()` is everything Dobby said to anyone.
- **What leaves the machine:** `SimulatedModel::requests()` has every request's whole body.
- **The dashboard:** `SimulatedDashboard` starts empty. Add officers, events and meetings, change them with `edit` as someone
  does on the dashboard, and look with `record` and `writes()`. It keeps the dashboard's rules: who may see a request, what
  changed since Dobby read it, which dates, hosts and receipts it takes, and one change per key. `set_zone`,
  `allow_settings`, `remove_scope` and `revoke_token` set what an officer or an admin decides there.
  It never slows anyone down, but the real one takes 120 reads and 20 changes a minute, and 10 changes for each officer: to
  test that Dobby stays below that, count `requests()`. Its calendar has no weekly programs, and the real one does.
- **Failures:** `fail_next` gives one request a rate limit, a status, or an answer that gets lost after the request took
  effect. `drop_connection` breaks the gateway but keeps the session; `go_down` loses what happens until `come_back`.
- **Time:** give `SimulatedDiscord::set_time` and `DobbyProcess::set_time` the same time, Discord first. The second returns
  when all scheduled work that is due has ended.
  Whether a connected service answers is remembered for a minute of real time, so moving the clock does not ask it again.
  Wait for the answer to a command, a button or a form before you move the clock: it can be answered for only 15 minutes.
- **That Dobby did not answer:** an answer comes a moment later, so a check right after `post` proves nothing. Call
  `dobby.wait_until_heard(message)` first: it returns when Dobby has heard that message and answered every message so far. Dobby
  never hears messages that Discord wrote itself, or what was posted while it was off: post an ordinary message afterwards
  and wait for that one. For a command, a button or a form, wait for its `answer`. While one runs, Dobby isn't idle either.
- **Files:** `files(message)` has what Dobby uploaded. As in Discord, a file's address ends after a day: read the message again
  to get a new one.
- **`unexpected()`** lists what only a mistake of Dobby's can cause, such as a message that is too long or a second answer to
  a command. End each test with a check that it is empty. Does the test provoke such a refusal? Announce it with
  `expect_refusal(method, path, code)`. What people can cause, such as closed DMs or missing permissions, is not in it.

The simulated Discord follows Discord's documentation and twilight's types. It leaves out sharding, voice, compression, and
rate limits that no test asked for.

## Privacy promises

One test for each promise in [Privacy](privacy.md). They are in `tests/privacy` unless the table says otherwise. When you add
a promise, add a line. When you write its test, break the rule once and check that the test fails.

Where a test goes: one that needs the whole program in `tests/e2e`, or in `tests/privacy` if it holds a promise to people.
Every other test goes in its own crate, beside the code or in its `tests/`.

| Promise | Test |
| --- | --- |
| Secrets never show up in output or logs | `secrets.rs` |
| Text from people or the model can't write, ping or link | `untrusted_text.rs`, `render.rs` in `crates/dobby` |
| A private value never moves to a channel | `untrusted_text.rs` |
| Backups hold no messages | `backup.rs` in `crates/dobby-store` |
| An edited or deleted message is hidden at once, with all that came from it | `changes.rs` in `crates/dobby-store` |
| Only channels that an admin turned on are remembered | Waits for memory |
| Messages are deleted after 90 days, without quotes left in summaries | Waits for memory |
| Answers use only channels that the person can see at that moment | Waits for memory |
| A deleted message leaves summaries, search and later answers | Waits for memory |
| Emails, phone and card numbers, Discord IDs and links are replaced before text goes to the model | `model_requests.rs` |
| Finance and member contact records never reach the model | Waits for the dashboard |
| DMs are only about the person's own reminders, requests and onboarding | Waits for reminders |
| The digest uses only channels that all its readers can see | Waits for the digest |
| Instagram DMs never go to the model or into memory | `instagram_dms.rs` in `crates/dobby-app/tests` |
| Orders in a message, document or DM have no power | `untrusted_text.rs`, `main.rs` in `tests/evals`, `documents.rs` and `instagram_dms.rs` in `crates/dobby-app/tests` |
| What Dobby said in a chat is used for 30 minutes | `chat.rs` in `crates/dobby-app/tests` |
| What an action was about is gone after 30 days, however it ended | `actions/tests.rs` in `crates/dobby-store`, `confirmations/main.rs` in `crates/dobby-app/tests` |
| A finished or declined task is gone after 30 days | `tasks/tests.rs` in `crates/dobby-store`, `tasks/offers.rs` in `crates/dobby-app/tests` |
| The log of actions holds IDs and names of settings, no content | `log_of_actions.rs` in `crates/dobby-app/tests` |
| The chosen channel for approvals shows drafts to officers only | `confirmations/main.rs` in `crates/dobby-app/tests`. Without a chosen channel nothing checks who can read a card |
| No audio or transcript is left after success, failure or a crash | Waits for meetings |

## Before a release

A person checks these, because no simulation can. Use a private Discord server and a bot token of its own, never the club's.

- [ ] `setup` and `doctor` on a clean Raspberry Pi 5, using only the README.
- [ ] The commands appear in Discord, and one answers in a channel and in a DM.
- [ ] A person without a role can't see an answer that was private to someone else.
- [ ] Delete a message that Dobby remembered, then ask about it.
- [ ] Unplug the network for ten minutes, post, edit and delete, and plug it in again.
- [ ] A post for approval by two officers, with the second on a phone.
- [ ] A recording from a phone, from the consent question to the notes.
- [ ] Turn the Pi off in the middle of a reminder and of a recording.
- [ ] Revoke the dashboard token. Dobby says what is wrong.
- [ ] The evals on the club's own model.
