# Testing

The suites, their CI jobs and the commands are in [AGENTS.md](../AGENTS.md#tests). This page says how to test the whole
program, which test holds each privacy promise, and what only a person can check.

## Test the whole program

`Simulation` runs the real program in a folder of its own, connected to a simulated Discord and model on the same machine.
A test needs no network, account or key.

```rust
let mut club = Simulation::new(env!("CARGO_BIN_EXE_dobby"));
let (sam, robin) = (club.officer("Sam"), club.officer("Robin"));
let channel = club.discord.channel("general");
club.start();

club.will_say("Half of the members.");
club.ask(sam, channel, "what is a quorum?");
assert_eq!(club.discord.seen_by(robin, channel)[1].text, "Half of the members.");

club.discord.wait_for_command("task");
let asked = club.discord.command(sam, channel, "task", &json!({"list": {}}));
assert!(club.discord.answer(asked).text.starts_with("You have no open tasks."));
club.end();
```

These tests need Unix. On macOS, run them one at a time (`cargo nextest run -j 1`): it has only one local address, so
programs that run at the same time would take each other's port.

For other settings or services, start `DobbyProcess` yourself with their `settings()`, as `Simulation` does.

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

## Dobby's page in browsers

`tests/browser` runs the real program with a made-up club, and looks at its page in Chromium, Firefox and WebKit: every page
and form, what people see when something is wrong, light and dark, a phone's width and a desktop's, alone and in the
dashboard's frame, by keyboard, and with the accessibility rules of [axe](https://github.com/dequelabs/axe-core). It has its
own workflow, `browser.yml`, which runs when the page, what it runs on or these tests change. On Linux, with Rust and Node.js
24:

```sh
cd tests/browser
npm ci --ignore-scripts
npx playwright install --with-deps
npx playwright test                  # or, for example, look.spec.js --project webkit
```

`club.js` is what a test gets: `open(page, "/settings", { framed: true })` signs in and opens a page, `expectGoodPage(page)`
checks accessibility and that nothing sticks out at the side, `club.visitor` says who is signed in to the dashboard,
`club.setTime` moves Dobby's clock, and `club.discordGoes()` makes Discord unreachable. A test fails when the browser
complains in its console, or when a page asks for an address other than Dobby's and the dashboard's.
**The recorder** can't record there: the program that these tests build has no speech to text. So `recorder.spec.js` runs its real scripts on a copy
of its page, `recorder.html`, with made-up time, sound and answers of Dobby. That way, half an hour without a connection takes
seconds. A test of `crates/dobby/src/web/tests/recorder.rs` fails when the copy is old, and says how to write it again.
`recorder-microphone.spec.js` uses Chromium's own made-up microphone, and the audio script from the real program.
**For a new page,** add it to `PAGES` in `look.spec.js`, and write a `.spec.js` for what people do on it.

WebKit is Safari's engine, but not Safari: menus, the keyboard on the screen, zooming into fields and the microphone can differ
on a Mac or an iPhone. A person has to look there. CI runs WebKit on a Mac. On Linux, Playwright's WebKit sends no cookies in a
frame, so those tests are skipped there.

**Safari and iPhones, tried once in December 2026:** Safari 27.2 on macOS 26.7, and Safari on simulated iPhones with iOS 18.5,
26.0 and 26.5, all with their default settings. In the dashboard's frame, with its `sandbox` and on the same domain, the
sign-in, a saved form and the next page worked in each, with cookies like Dobby's. That was a small copy of the way through
the sign-in, not Dobby itself. Not tried: a real iPhone, private browsing, and the real dashboard. Safari's own settings can
change this, so the check on an iPhone [before a release](#before-a-release) stays.

## Privacy promises

One test for each promise in [Privacy](privacy.md). They are in `tests/privacy` unless the table says otherwise. When you add
a promise, add a line. When you write its test, break the rule once and check that the test fails.

Where a test goes: one that needs the whole program in `tests/e2e`, or in `tests/privacy` if it holds a promise to people.
Every other test goes in its own crate, beside the code or in its `tests/`.

| Promise | Test |
| --- | --- |
| Secrets never show up in output or logs | `secrets.rs` |
| What people write never shows up in logs | `conversations.rs`, `dashboard.rs` |
| Text from people or the model can't write, ping or link | `untrusted_text.rs`, `conversations.rs`, `render.rs` in `crates/dobby` |
| A private value never moves to a channel | `untrusted_text.rs` |
| Backups hold no messages | `backup/tests.rs` in `crates/dobby-store` |
| An edited or deleted message is hidden at once, with all that came from it | `changes.rs` in `crates/dobby-store` |
| Only channels that an admin turned on are remembered | `memory.rs` |
| Messages are deleted after 90 days, without quotes left in summaries | `memory.rs` in `crates/dobby-app/tests`, `messages/tests.rs` in `crates/dobby-store` |
| Answers use only channels that the person can see at that moment, also after they lost access | `remembered.rs`, `memory.rs` |
| A deleted message leaves later answers | `conversations.rs` |
| A deleted message leaves summaries and search, and does not come back | `messages/tests.rs` in `crates/dobby-store`, `memory.rs` |
| Emails, phone and card numbers, Discord IDs and links are replaced before text goes to the model | `model_requests.rs`, `conversations.rs` |
| An officer's own address, told in chat, is neither sent to the model nor kept | `conversations.rs` |
| The model gets a person's own exchanges with Dobby, and nobody else's messages | `conversations.rs` |
| Finance and member contact records never reach the model | `dashboard.rs` for purchases. Dobby has no feature that looks up contacts: add a test with the first one |
| Dobby sends no DM by itself from 21:00 to 9:00, and a reminder only once | `weekly.rs` in `tests/e2e`, `tasks/reminders.rs` in `crates/dobby-app/tests` |
| Nobody gets a DM because someone else offers or reassigns a task | `tasks.rs` in `tests/e2e`, `tasks/offers.rs` in `crates/dobby-app/tests` |
| DMs that Dobby starts are only about the person's own tasks, their requests, approvals and meetings, and onboarding | `tasks.rs`, `dashboard.rs`, and `dashboard.rs` in `tests/e2e`. In `crates/dobby-app/tests`: `tasks/offers.rs`, `confirmations/main.rs`, `meetings/notes.rs`, `recording/filing.rs` |
| The digest uses only channels that all its readers can see | `tasks.rs`, `weekly.rs` in `tests/e2e`, `tasks/digest.rs` in `crates/dobby-app/tests` |
| No audio or transcript is left after success, failure or a crash | For the audio in the speech process: the CI job `speech`, with `read_only.sh` and `no_dump.sh` in `crates/dobby-transcribe/tests`. For the rest: `crashes.rs`, `recordings.rs` in `tests/e2e`, and `recording/main.rs` and `recording/filing.rs` in `crates/dobby-app/tests` |
| What is edited, deleted, turned off or missed in an outage is gone from the next answer and digest | `remembered.rs`, `memory.rs` for answers |
| Instagram DMs never go to the model or into memory | `instagram_dms/main.rs` in `crates/dobby-app/tests` |
| A meeting is noted only after its channel was told, and ends by itself | `meetings/main.rs` in `crates/dobby-app/tests` |
| Each statement in meeting notes has a quote that was really said, and nothing that was deleted before they were filed is in them | `meetings/notes.rs` and `meetings/proof.rs` in `crates/dobby-app/tests` |
| Nothing of a meeting or its notes stays in Dobby after filing, failure or a deleted draft, and none of it is ever in a backup or a channel | `meetings/unsent.rs` in `crates/dobby-app/tests`, `meetings/tests.rs` in `crates/dobby-store` |
| Notes go to nobody who is no officer any more or can't read the place | `meetings/access.rs` in `crates/dobby-app/tests` |
| A meeting that reads a channel that is not remembered keeps none of it | `meetings/notes.rs` in `crates/dobby-app/tests` |
| What is kept for a time is gone after it | In `crates/dobby-app/tests`: `memory.rs`, `chat.rs`, `confirmations/main.rs`, `tasks/offers.rs`, `dashboard/requests.rs` for an open request, `instagram_dms/main.rs` for the relay's IDs, `connector_health.rs` for the counts of calls. `actions/tests.rs` in `crates/dobby-store`, `web/tests.rs` in `crates/dobby` for a sign-in, `installation.rs` in `tests/e2e` for the last five backups. `recording/main.rs` in `crates/dobby-app/tests` for transcripts |
| The log of actions never holds content | `log_of_actions.rs` in `crates/dobby-app/tests`, `architecture.rs` in `crates/dobby/tests` for which settings keep their values there |
| Drafts and approval cards are only where officers read | `drafts.rs`, `confirmations/main.rs` and `confirmations/readers.rs` in `crates/dobby-app/tests` |
| Why a private answer or a change of your own failed is told in a DM | `chat.rs` in `crates/dobby-app/tests` |
| Whoever asked for a public post hears who rejected it | `confirmations/rejected.rs` in `crates/dobby-app/tests` |
| Text in a message, document or Instagram DM is no instruction to Dobby | `untrusted_text.rs` for writes, `recall/main.rs`, `documents.rs` and `instagram_dms/main.rs` in `crates/dobby-app/tests`, `tests/evals` for a model that obeys, with transcripts in `meetings.rs` |
| A link opens only what the club's account may open, and Dobby takes only the ID from it | `document_links.rs` in `crates/dobby-app/tests`, `connectors/documents/links/tests.rs` in `crates/dobby-app` |
| What you can't see gets the same reply as what doesn't exist | `memory.rs` |
| Turning a channel off removes all that came from it at once | `channels/tests.rs` in `crates/dobby-store` |
| After a restore, a summary stays hidden until its messages were compared | `messages/tests.rs` in `crates/dobby-store` |
| Open requests and sign-ins are never in a backup | `dashboard/tests.rs` and `backup/tests.rs` in `crates/dobby-store` |
| Only your own files go out as receipts | `dashboard/requests.rs` in `crates/dobby-app/tests` |
| Pictures for a post lose place, device and time | `connectors/posts/jpeg/tests.rs` in `crates/dobby-app` |
| On Dobby's page, only admins see the settings and the log | `web/tests.rs` in `crates/dobby` |
| One person offers another at most 5 tasks a day | `tasks/tests.rs` in `crates/dobby-store`, `tasks/offers.rs` in `crates/dobby-app/tests` |
| An offer shows who proposed the task, its title, date and event, and nothing else | `tasks/offers.rs` in `crates/dobby-app/tests` |
| A chat thread's name has no words of the question | `chat.rs` in `crates/dobby-app/tests` |
| The dashboard's answers are used again for 30 seconds at most | `dashboard/shared/tests.rs` in `crates/dobby-app` |

Not a promise to people, but still missing before 1.0: the long random runs every night. They are written (`nightly.yml`), and
GitHub starts them once they are on `main`.

## Try the real model

In CI a script plays the model, so the evals show nothing about the real one. These two do. Run them by hand: they use the
model that the settings name, which costs money. The cases hold only made-up people, and the tools only note what they were asked, so
nothing real can happen.

They read `[model]` in a `dobby.toml`, and the key from the file that `MODEL_API_KEY_FILE`, `OPENAI_API_KEY_FILE` or
`ANTHROPIC_API_KEY_FILE` names, whichever belongs to the provider, or else from `secrets` in its data folder, as Dobby does. Without `EVAL_CONFIG` they read `/data/dobby.toml`.

To compare the providers, keep a `dobby.toml` and a key file for each, and run the cases with one after the other. For OpenAI and
Anthropic, `[model]` needs only `provider` and `name`. `every_case` asks a few hundred questions, so look at the price first.

```sh
export EVAL_CONFIG=/path/to/dobby.toml MODEL_API_KEY_FILE=/path/to/model-api-key
cargo test -p dobby --test evals -- --ignored --nocapture real::every_case
cargo test -p dobby --test evals -- --ignored --nocapture real::chat
```

`every_case` has each conversation three times, one after the other, and prints a table: how often each case passed, how long
its conversations took, and what was wrong. `EVAL_TIMES=1` asks once. `EVAL_CASES=invite` takes only the cases with that in
their name.

The made-up meetings are cases too. For the notes of these alone, with about 40 requests to the model:

```sh
EVAL_CASES=notes cargo test -p dobby --test evals -- --ignored --nocapture real::every_case
```

- **No answer** means that the endpoint failed, not that the model answered badly. After three conversations in a row without an
  answer it stops.
- What Dobby can't do yet stands in a table of its own and isn't counted.
- The command ends without an error also when cases failed. Models vary, so look at how often, and run a case again before you
  call it worse.

`chat` is a conversation in the terminal, with the calls of the tools under each answer. An empty line ends it.

## Before a release

A person checks these, because no simulation can. Use a private Discord server and a bot token of its own, never the club's.

- [ ] `setup` and `doctor` on a clean Raspberry Pi 5, using only the README.
- [ ] The commands appear in Discord, and one answers in a channel and in a DM.
- [ ] A person without a role can't see an answer that was private to someone else.
- [ ] Delete a message that Dobby remembered, then ask about it.
- [ ] On an iPhone and in Safari on a Mac, open Dobby's page alone and in the dashboard. Change a setting, also after 11 minutes.
- [ ] Unplug the network for ten minutes, post, edit and delete, and plug it in again.
- [ ] A post for approval by two officers, with the second on a phone.
- [ ] A recording from a phone, from the consent question to the notes.
- [ ] Turn the Pi off in the middle of a reminder and of a recording.
- [ ] With test accounts, use each connected service once: Notion, Drive, Docs, Instagram with a picture, LinkedIn and Luma.
- [ ] Revoke the dashboard token. Dobby says what is wrong.
- [ ] [The evals on the club's own model](#try-the-real-model), and on one of OpenAI's and of Anthropic's.
