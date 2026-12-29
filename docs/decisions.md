# Decisions

Why Dobby is built the way it is, and what would reopen each choice. "(proposed)" marks a trigger nobody has confirmed yet.
How it fits together is in [Architecture](architecture.md).

## One Rust program and one SQLite file

**Chosen:** one container instead of the Python version's five (bot, API, web site, migrations and Postgres).

- The club wants something small that installs in minutes on a Raspberry Pi 5 and is easy to maintain.
- One club on one machine doesn't need a database server. The officer dashboard made
  [the same choice](https://github.com/cseed-org/officer-dashboard/blob/main/docs/decisions.md).

**Reopen when** (proposed) Dobby has to run on more than one machine at once.

## Five crates, and one for tests

**Chosen:** `dobby-core`, `dobby-store`, `dobby-app`, `dobby` and `dobby-transcribe`. The first plan had nine.

- Each boundary costs upkeep, so features are modules in one crate.
- The speech libraries are heavy. In their own program they stay out of everyone's build.
- A sixth, `dobby-testkit`, holds the tests' stand-ins. It is never part of the program, and a test checks that.

**Reopen when** (proposed) builds of `dobby-app` become slow enough to hold people up.

## twilight for Discord

**Chosen:** twilight 0.18 with twilight-interactions, instead of serenity with poise.

- serenity 0.12.5 drops newer message components, and its TLS libraries have open security advisories.
- The club's other bot uses twilight.

## SQLite settings

**Chosen:** rusqlite, with one thread that writes and one or two that read.

- `synchronous=FULL`, because a Pi can lose power at any moment.
- `BEGIN IMMEDIATE`, so a write takes its lock at the start instead of failing halfway.
- FTS5 with `secure-delete`, so deleted text doesn't stay behind in the search index.
- Tests use a real SQLite database, because a fake one lets tests pass that shouldn't.

## Full-text search before embeddings

**Chosen:** SQLite's own search over messages and summaries.

**Reopen when** the evals show that it misses answers.

## One model provider, chosen by an admin

**Chosen:** the club's own model on Modal stays the default. OpenAI and Anthropic can be chosen in `setup` with an API key.

- Modal can be set to keep nothing. The other two keep requests for up to 30 days, but need no endpoint of one's own.
- One is active at a time, and Dobby never falls back to another: that would send the club's text to a company nobody chose.
- Each has a key file of its own. With one file for all, a change of the settings would send the key of one to another.
- Each is asked through its own API: OpenAI through Responses, because its newest models take no tools in chat completions, and Anthropic
  through Messages, because it calls its imitation of OpenAI's API no solution for production.
- The newest Claude models can't be forced to call a tool. They are told to, and an answer in plain text counts as none.
- No list of models is in the code, because it would be out of date within months. `setup` asks the provider for its list.

**Reopen when** (proposed) a provider changes what it keeps, or the club wants one model for summaries and another for chat.

## Three model lanes

**Chosen:** a router with a selector, an extractor and a chat lane, instead of one loop with every tool.

- People can hide instructions in a message or a document. The lane that reads transcripts and documents has no tools, so it
  can't act on them.

## Confirmations are stored and used once

**Chosen:** a confirmation holds the exact action, and one database step claims it.

- Dobby can restart, or the data can change, between the preview and the click.
- A second click can't post twice. If the result of a public post is unknown, Dobby doesn't try again, because that could
  post twice.

## A second officer approves what leaves the officers

**Chosen:** the requester confirms, and then a different officer approves:

- an Instagram or LinkedIn post;
- sharing a Drive file with an address that isn't an active officer's;
- moving a file into a folder that someone other than active officers can open;
- moving a file to the trash.

Everything else needs only the requester, also sharing with an active officer.

- A post speaks for the whole club and can't be fully taken back, and one person can be misled by a bad draft. A file that
  went outside can't be taken back either, and the trash is emptied after 30 days.
- The officer dashboard says whether an active officer signs in with an address. Dobby never guesses from a name or a domain. A link
  for anyone, a group, a domain, and whatever Dobby can't find out count as outside.
- Code decides this when it prepares the card, and again right before the change. The model has no say.
- Moving is in the list because the file takes the folder's sharing.

The rule doesn't cover:

- Text that an officer adds to or changes in a Google Doc that others can open. The card shows the text, and only the requester
  confirms it.
- One person with two Discord accounts that both have an officer role. Dobby sees two officers.

## Summaries never summarize summaries

**Chosen:** each one is built from the messages and lists its sources.

- Repeated summarizing drifts from what people said.
- The list of sources makes it possible to remove a deleted message, and to check each reader's access.

## Audio stays in locked memory

**Chosen:** process memory that can't be swapped, instead of a memory-backed folder.

- Raspberry Pi OS moves idle memory to disk by default, and that includes such a folder.
- The speech libraries make copies of the audio that Dobby can't find, so the process locks all of its memory. It overwrites
  its own copies when they are done, and the system clears the rest when the process ends, after each recording.
- Dobby's own process holds the audio for a moment too, and isn't locked. So with swap on a disk Dobby doesn't record, and
  `doctor` fails.

## Speech to text: Parakeet through sherpa-onnx, inside Dobby

**Chosen:** `dobby-transcribe`, a program of our own with sherpa-onnx, Silero VAD and NVIDIA's Parakeet TDT 0.6b v2 in its int8
form. No separate transcription server.

- Measured on the club's Raspberry Pi 5 with ten minutes of a public meeting and one microphone on the table: v2 takes 9 seconds
  for a minute of speech with two threads, uses 1.3 GB, and gets 28 of 100 words wrong. Where one person speaks alone it is 10.
- v3 gets 2 to 3 words fewer wrong in a quiet room, but invents 16 to 21 words a minute when only a crowd in the background
  talks. v2 invents 3 to 7. They look like real sentences, so v2 is the default. This was measured on GitHub's computers.
- Moonshine base and Whisper base get more than 40 of 100 words wrong.
- In a loud crowd (5 dB below the speaker) half of the words are wrong with either. Removing the noise first makes it worse.
- A third thread saves one second in nine, and the officer dashboard runs on the same computer. So it gets two.
- Not in the image: most of the 660 MB would be downloaded for nothing, at every update. `setup` asks, and the default is no.
- From sherpa-onnx's release, as measured. Its copy on Hugging Face has another encoder, which nobody here has tried.
- The Raspberry Pi's kernel ignores Docker's memory limit, so the process also watches its own memory.
- Telling speakers apart took 12 seconds for each minute and gave 22 of 100 words to the wrong person or nobody. Left out.
- Silero alone doesn't end a stretch while people talk on, and hardly ever in a crowd, so Dobby's own code makes the cuts.

**Reopen when** (proposed) a much better model runs at this speed on a Raspberry Pi.

## The recorder's page sends plain samples

**Chosen:** the page makes 16 kHz mono 16-bit samples itself and sends them as they are.

- Dobby doesn't have to read audio files from a browser, which are untrusted and differ between browsers. So it needs no
  decoder, and no separate process for one.
- Each piece stands alone. A gap, a repeat or a restart costs only that piece.
- It takes about 256 kbit/s, eight times as much as compressed sound: 115 MB an hour. Without a connection, the page keeps
  half an hour in its memory.

**Reopen when** officers record over connections that are too slow for it.

## The organizer announces the recording

**Chosen:** the organizer confirms consent, and also says it aloud at the start of the recording and for late arrivals.

- A ticked box can't show that anyone was asked.
- RCW 9.73.030 accepts an announcement to everyone, if the announcement is recorded too.

**Reopen when** (proposed) the university's own recording rules ask for more. Nobody has checked them yet.

## The calendar goes through the dashboard

**Chosen:** Dobby changes club calendars through the officer dashboard.

- The cost is that Dobby no longer sees officers' personal free and busy times, as the Python version can.

## Fewer, quieter DMs

**Chosen:** one combined reminder a day, none from 21:00 to 09:00, with snooze and mute.

- Discord requires permission to contact people. Accepting a task gives it. So Dobby sends no DM about a task that someone
  offers: it waits in `/task list`, and whoever offers it is asked to tell them.
- Dobby notes a reminder as sent just before it sends it. If it stops at that moment, the reminder is lost, not repeated.
- After a restore, no reminder is sent that day: the backup can't say what was sent since it was made.
