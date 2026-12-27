# Architecture

One Rust program, one SQLite file, one container. The reasons are in [Decisions](decisions.md).

```mermaid
flowchart LR
    D[Discord] <--> B[dobby]
    P[Dobby's page<br/>and recorder] <--> B
    B <--> S[(SQLite)]
    B -->|audio, on the machine| T[dobby-transcribe]
    T -->|text| B
    B -->|redacted text| M[Model endpoint]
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
| Extractor | Turns a transcript, a DM from outside, or Notion or Drive text into typed fields | Has no tools |
| Chat | Answers in conversation | Has no tools that write |

Before anything goes to the model, emails, phone numbers, Discord IDs and links become placeholders.
[Privacy](privacy.md#what-is-sent-to-the-model) lists what is sent.

Everything Dobby posts in Discord goes through one place. It switches mentions off, removes links the model wrote and
inserts only links that code knows.

## Memory

- Messages are grouped by thread, then replies, then time. They are summarized in batches once a channel goes quiet, or
  after a maximum wait.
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
confirms. For an Instagram or LinkedIn post, **a different officer must then approve** the same content.

A confirmation is tied to its approvers, tool, target and exact content. It expires, works once and survives a restart.

Its state is pending, executing, done, failed or unknown. Unknown means that Dobby can't tell whether the action happened. A
public post in that state is never retried.

## Jobs

Reminders, the digest and the 90-day cleanup are stored in SQLite, so a restart neither loses nor repeats them. The
digest uses only channels that everyone who can see its channel can also see. Times are
stored in UTC. Schedules also keep their time zone and local time, so 9:00 stays 9:00 when the clocks change.

## Meetings

1. The recorder is its own HTTPS page, opened from Dobby's page. It sends audio in short numbered pieces.
2. The audio stays in locked memory while `dobby-transcribe` turns it into text.
3. The extractor lane turns the text into notes. Code checks that they stay within about 120 words per event, and asks the
   model once for a shorter version if they don't.
4. Each item is filed under its event or project in the dashboard. If the match is unclear, Dobby asks the organizer.
5. The audio and transcript are deleted.
