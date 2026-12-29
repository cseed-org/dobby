# Architecture

One Rust program, one SQLite file, one container. The reasons are in [Decisions](decisions.md).

```mermaid
flowchart LR
    D[Discord] <--> B[dobby]
    P[Dobby's page<br/>and recorder] <--> B
    B <--> S[(SQLite)]
    B -->|audio, on the machine| T[dobby-transcribe]
    T -->|text| B
    B -->|redacted text| M["Model: Modal, OpenAI or Anthropic"]
    B <--> O[Officer dashboard]
    B <--> C[Composio, Luma]
```

## Crates

| Crate | Owns |
| --- | --- |
| `dobby-core` | Access rules, redaction, confirmations, note rules, schedules. No I/O |
| `dobby-store` | SQLite: numbered migrations and all SQL |
| `dobby-app` | Features, model lanes, connections, dashboard client and meetings, as modules |
| `dobby` | The program: Discord, the web site, `run`, `setup`, `doctor` and `backup`, and the wiring |
| `dobby-transcribe` | A separate small program for speech to text, so the speech libraries stay out of the rest |
| `dobby-testkit` | Stand-ins and harnesses for the tests. Never part of the program |

A feature is one module in `dobby-app` with its commands, tools, jobs and help text, plus one line that registers it.

## From a question to an answer

A router sends each request down one of three lanes, so that no text from outside can make Dobby change something:

| Lane | What the model does | Limit |
| --- | --- | --- |
| Selector | Picks a tool from the asker's own words | Code runs the tool and writes the reply |
| Extractor | Turns a transcript, or Notion or Drive text into typed fields | Has no tools |
| Chat | Answers in conversation | Has no tools that write |

Before anything goes to the model, emails, phone numbers, Discord IDs and links become placeholders.
[Privacy](privacy.md#what-is-sent-to-the-model) lists what is sent.

A question that goes to the model gets a thread on its message, and from then on everything Dobby says to it goes there. The
limits for questions so limit the threads too. If a thread can't be started, the answer goes to the channel.

Everything Dobby posts in Discord goes through one place. It switches mentions off and inserts only links that
code knows. Addresses that people or the model wrote are removed, also escaped or disguised ones, and a label in their text
never becomes a link.

## Memory

- Messages are grouped by thread, then replies, then time. They are summarized in batches once a channel goes quiet, or
  after a maximum wait. A day has [a limit](configuration.md), also for how often one conversation is built again.
- A summary covers one channel and is built from the messages themselves. It is never edited: when a source changes, a new
  one replaces it. Each claim lists the messages it came from, and the summary lists every message the model read for it.
- A decision is a record. A later one marks it as superseded instead of overwriting it.
- Every statement in a summary or answer needs an exact quote from a message that the model was really given. Code checks
  the quotes and adds the links. An answer with one unproven sentence is dropped: Dobby then says that it doesn't know and
  shows the closest messages.
- `/catchup` asks no model. It puts together what is stored.
- Search is SQLite full-text search. The permission check comes first, before the search and before any model call.
- Deleting a message removes it from search and hides what was built from it at once. The rebuild follows. If the other
  messages are gone, only the parts that used it are removed.
- Backups leave out messages and their search index, and keep the IDs of deleted messages. After a restore, Dobby reads
  recent messages again and checks its summaries.

## Confirmations

Calendar changes, Notion pages, public posts, and changes to a date, venue, owner or money wait for approval. The requester
confirms. **A different officer must then approve** the same content for an Instagram or LinkedIn post, for moving a file to Drive's
trash, and for whatever opens a file in Drive to people who aren't active officers. Until it runs, any officer can reject it.

A confirmation is tied to its approvers, tool, target and exact content. It expires, works once and survives a restart.

Its state is pending, executing, done, failed or unknown. Unknown means that Dobby can't tell whether the action happened. A
public post in that state is never retried.

## Signing in to Dobby's page

Officers don't get a password for Dobby. The officer dashboard, where they are signed in already, vouches for them. This is
the contract between the two:

1. Someone opens Dobby's page without a session. Dobby makes a random secret, keeps it in a cookie, and sends the browser to
   `GET <dashboard>/api/dobby/sign-in?state=<state>`. The state is the SHA-256 of the cookie's secret.
2. The dashboard checks its own session and sends the browser back to `<Dobby>/sign-in?state=<state>` with either `&code=<code>`
   or `&error=signed_out`, `no_discord` (the account has no Discord ID) or `not_officer`. It takes Dobby's address from its own
   settings, never from the request.
3. Dobby checks that the state belongs to the cookie, checks the code, uses it up, and starts its own session of one hour.
4. Being an admin counts for 10 minutes. After that, opening Settings or the audit log, or saving something, goes through
   steps 1 to 3 again. While the person is signed in to the dashboard, this needs no click. A form they just sent is kept for
   up to 5 minutes, in memory only, and saved once the dashboard has said that they are still an admin.

So someone who stops being an admin can change Dobby's settings for at most 10 more minutes, and someone who stops being an
officer can see the status page for at most one more hour. **Signing out of the dashboard doesn't end Dobby's session.** On
a shared computer, also press "Sign out of Dobby" at the bottom of Dobby's page.

**The code** is `<payload>.<signature>`. The payload is this JSON as UTF-8, in base64url:

| Field | Holds |
| --- | --- |
| `aud` | Dobby's origin, such as `https://dobby.example.org`, without a slash at the end |
| `iat`, `exp` | When it was made and when it ends, in whole Unix seconds. At most 60 seconds apart |
| `jti` | A random ID, different for every code, of 1 to 128 characters |
| `state` | The state from step 1, unchanged. The dashboard refuses a request whose state isn't 43 characters of base64url |
| `discordId` | The officer's Discord ID, as a string |
| `admin` | `true` if they are a dashboard admin. Only admins may see and change Dobby's settings |

For every code, the dashboard reads from its database whether the person is an active officer and an admin. Its own session
can be older than a change of these.

The signature is Ed25519 (RFC 8032), in base64url, over the ASCII text `dobby-sign-in-v1.` followed by the encoded payload.

**The key:** the dashboard keeps the private half. It gives the public half to `setup` as
`GET /api/agent/dobby/sign-in-key`, with Dobby's token: `{"publicKey": "<key>"}`. The key is the 32 raw bytes of the public
key in base64url, so exactly 43 characters: not PEM, DER or a JWK. In a JWK of the same key it is the value of `x`.
`dobby.toml` holds it as `dashboard.sign_in_key`. It only checks codes and can't make one, so it is not a secret. After the
dashboard changes its key, run `dobby setup dashboard`.

Base64url is always the alphabet of RFC 4648, section 5, without `=` at the end.

**In a frame:** the dashboard shows Dobby's page in a frame, so its `frame-src` needs Dobby's origin and its own, and
`/api/dobby/sign-in` may be framed by the dashboard itself. Dobby lets only the dashboard's origin frame it.

- **Dobby and the dashboard have to be on the same domain**, such as `dobby.example.org` and `dashboard.example.org`. On
  different ones, the first sign-in works, but after 10 minutes the browser no longer sends the dashboard's `SameSite=Lax`
  cookie when Dobby asks again, and the person looks signed out.
- The dashboard's API sends `X-Frame-Options: DENY` and `frame-ancestors 'none'` with every answer. Browsers ignore both on a
  redirect, so the sign-in route must always answer with one, also for its errors. Any other answer needs an exception from both.
- Dobby's page has no scripts, so it can't tell the dashboard how high it is. Give the frame the height that is left in the
  window; Dobby's page scrolls inside it.
- Dobby's page has the dashboard's colors, light and dark. Chrome and Firefox take light or dark from the CSS `color-scheme`
  that the dashboard sets, so the frame changes together with the dashboard's own theme. Safari takes it from the computer or
  phone: someone who chose the other theme in the dashboard sees Dobby's page in the computer's colors there.
- If the frame has a `sandbox` attribute, it needs `allow-forms`, `allow-same-origin`, `allow-scripts`, `allow-popups` and
  `allow-popups-to-escape-sandbox`. Without the first two, nobody can sign in or save, and without the last two, the
  recorder doesn't open. The page has no scripts and works without `allow-scripts` in Chromium and Firefox; WebKit wasn't
  tried. The dashboard gives it anyway. That costs nothing: Dobby is another origin, and its own policy allows no scripts there.

**Limits:** Dobby reads forms only from people who are signed in, up to 64 KB and for up to 10 seconds, and answers at most 64
requests at once. It keeps at most 64 KB of a request's headers, and closes a connection whose headers don't end within 100
seconds. It doesn't limit how many connections there are. **Never open Dobby's port to the internet without a proxy.**

## Jobs

Reminders, the digest and the 90-day cleanup are stored in SQLite, so a restart never repeats them. If Dobby stops
at the moment it sends a reminder, [that one can be lost](decisions.md#fewer-quieter-dms). The digest uses only channels that everyone who can see its channel can also see. Times are
stored in UTC. Schedules also keep their time zone and local time, so 9:00 stays 9:00 when the clocks change.

## Meetings

A meeting in writing is a row with the place, the organizer, and the IDs of Dobby's messages that say that it began and ended.
What people wrote is not stored: Dobby reads what stands between those messages once the meeting has ended. A job ends one that
nobody stopped, and a restart changes nothing.

1. The text becomes a transcript: numbered pieces with a time and a speaker or "unknown", and the gaps between them. The steps
   after this don't know where it came from.
2. The extractor lane lists decisions, changes and tasks, each with quotes and with "decided", "proposed" or "unclear". Code
   drops what has no exact quote, or a number, name, weekday, month, owner or date that isn't in it, and the notes say so. If
   an item is negated and the whole sentence around its quote, with the heading it stands under, isn't, or the other way round, that sentence takes its place.
3. Each can belong to several events or projects, or to none. Code finds them from the words people used. If more than one
   fits a name, none is chosen.
4. Each item is read without the others, so a text that doesn't name its event gets the name in front.
5. The model writes one summary of the meeting and a shorter wording of each item. Status, owner, date and event stay as they
   were found, and a wording that loses the name of its event or its subject isn't used. Code counts the words for each event,
   asks once for a shorter version above 120, and then drops the least certain and says how many.
6. Dobby reads the meeting again. If anything changed, it begins anew with the part in which that is. Then it files the notes.

The notes go to a draft on the dashboard, which Dobby makes when the meeting has ended, in the name of whoever started it.
Before the draft is there, the model isn't asked. The finished notes are stored with their key and sent with the same key until
the dashboard answers, so a lost answer or a restart files nothing twice. Notes that were written anew get a new key. While they
wait, the dashboard hears every hour that Dobby is at it. After 24 hours, or when the channel is deleted, Dobby deletes them and
tells the dashboard that there will be none.

What the model found stays in memory until the notes are finished, so a slow model isn't asked for the same twice. `deliver` in
`dobby-app/src/meetings` does all this for any transcript and any draft.

A recorded meeting:

1. The recorder is its own HTTPS page, `/recorder?meeting=<id>`, opened from the dashboard's Meeting Notes tab. It is the only
   page of Dobby's with scripts, exactly two of them. It makes 16 kHz mono 16-bit samples itself, so Dobby never reads a
   browser's audio format, and sends them in numbered pieces of five seconds. Each one stays in the page's memory until Dobby
   has confirmed it. Dobby counts them once and in order.
   - The club has one recording at a time. It ends when the officer stops it, after three hours, after 35 minutes without a
     sign of the browser, or when the dashboard says that they may not record it. Dobby asks that every minute while the page
     is there, otherwise every five; no answer doesn't end it.
   - The page keeps half an hour of sound without a connection. Dobby waits longer than that, and sound from before the end of
     the three hours still counts when it arrives after them. The page says until when Dobby waits, and afterwards how much is
     lost.
   - Only a whole answer counts as one. If Dobby expects another piece than the page has, the page counts on from there, after a
     gap. A refusal ends the tab's recording only if Dobby itself says why.
   - When sound is lost, or the text is more than 70 seconds behind and none has come for 35 seconds, Dobby says so with each
     piece, and the page tells people to take notes by hand, until sound becomes text again. Text that is behind but goes on, as
     after a lost connection, is no alarm: the page says that Dobby is catching up. A piece may
     take as long as a new start of the speech to text, so that one that hangs doesn't look like a lost connection.
   - A tab that was taken over says how much of its sound had not arrived.
   - A start ends what it began even if the browser hangs up. The recording begins when the speech to text is ready.
   - The page measures time by a clock that nobody can set, and corrects it by Dobby's answers.
   - Being signed in lasts an hour, a recording longer. So a recording has its own cookie and key, which are good only for its
     sound. Going on in another tab gives new ones, and the old ones stop working.
   - Pauses, a closed tab and lost sound are kept as gaps, for the notes. The page says where the recording ended, and what is
     missing before that is a gap too. If the speech to text breaks, everything since its last finished words is one.
   - Before the start, the page compares one sentence with three seconds of the room. Below 5 dB, starting needs a second press.
     It tells people again when a minute of the recording is that loud. The limits in `recorder.js` are estimates.
   - It asks the browser not to remove noise, cancel echoes or adjust the volume: speech to text understood less after noise
     was removed.
2. The audio goes to `dobby-transcribe`, a process that runs only while something is recorded, and one recording at a time. It
   turns speech into text during the meeting:
   - Silero VAD tells speech from silence. Speech is cut at pauses, and after at most 30 seconds at the quietest moment.
   - Parakeet, a speech model, writes each piece down, through sherpa-onnx, with two threads and the lowest priority.
   - Audio that comes faster than the model works waits in memory, a whole recording if need be.
   - The process locks its memory before it takes any audio, and refuses to work if the system doesn't allow that. It leaves no
     dump after a crash. It ends itself above 2 GB, when the computer runs out of memory, and when Dobby ends or says nothing
     for five minutes.
   - The model is not in the image. `setup` gets it when someone asks for it: one archive from sherpa-onnx's releases, with the
     SHA-256 of everything in Dobby's code. It is unpacked beside the place where it is used, and moved there as a whole.
   - Finished text goes to Dobby during the recording, so a restart of Dobby loses only the audio that waits.
   - Every step has a time limit: 35 seconds to load the model, a minute to take a piece of audio, three minutes without a sign
     of life.
   - If it breaks off or hangs, Dobby ends it and starts it again, up to five times in a recording. The audio that was not text yet
     is lost, and the transcript has a gap there. If that doesn't help, or memory is short, Dobby tries again after a minute.
   - The process runs as Dobby's user in the same container, so it gives up what it doesn't need, in two steps. Before it loads
     the model: the network, starting programs and other processes, reaching them, and changing or deleting files. Before any sound:
     everything but a short list, which is reading and writing its open pipes, memory, time and its own end. So it opens no file
     and starts nothing any more. If the computer doesn't let it, it takes no sound.
   - While it loads, it can read only the model and what describes the computer, if the kernel has Landlock. Raspberry Pi OS
     builds its kernel without it, which `doctor` and one line in the log say. There, the speech libraries could read Dobby's
     files in this moment, but send them nowhere: all that leaves the process is what it says to Dobby.
   - **This wall is against a sound or a model that misuses a fault in the speech libraries, not against the libraries
     themselves.** Their own first code runs when the program starts, before the wall is there, and could do what Dobby can. What
     protects from that is the checksum: only the exact libraries that were tested get into the image.
3. The extractor lane turns the text into notes. Code checks that they stay within about 120 words per event, and asks the
   model once for a shorter version if they don't.
4. The notes go to the draft that the officer made on the dashboard, by the same `deliver`, once all of the recording is text.
   - Dobby checks that the draft still waits and that whoever recorded it is still an officer before the first request to the
     model, and asks about the officer again right before it files the notes. If not, everything is deleted. If nobody can tell, it waits.
   - It tries again for a day, and tells the dashboard every hour that it is still at it. Then it gives up, tells the officer in
     a DM, and tells the dashboard until that knows. The day counts from the end of the recording, also if Stop
     reaches Dobby late. If nobody pressed Stop, that is when the recorder's page was last there, however late Dobby notices.
   - The draft names at most 18 gaps: lost sound and what was too much for the model first, then the
     longest ones. If there are more, the last line counts the others.
   - A meeting can't be recorded again while its notes are being made: they would replace those of the first recording.
5. The transcript is deleted as soon as the dashboard has the notes, and the officer hears in a DM that the draft is ready.
