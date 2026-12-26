# Privacy

What Dobby reads, what it keeps, what leaves the machine, and how to have your data removed.

> [!IMPORTANT]
> Dobby 1.0 is being written. These are the rules it is built to, and tests must prove them before release. They don't
> describe the Python version the club runs today.

## In short

- Dobby remembers only channels that an admin turned on.
- It deletes its copy of messages after 90 days. Summaries, decisions and tasks stay.
- It answers you only from channels you can see at that moment.
- Meeting audio never leaves the machine and is never written to disk. **The transcript's text does leave it**, for the
  club's model endpoint.
- What you delete in Discord is hidden in Dobby at once, then removed from its summaries, search and backups.

## What is kept, and for how long

| What | Kept |
| --- | --- |
| Messages in remembered channels | 90 days |
| Summaries and decisions made from them | Until removed. After 90 days they point to their messages only by ID and a fingerprint (hash), without quotes |
| Tasks, reminders and requests | Until removed |
| Meeting audio | In memory only, until the notes are made |
| Meeting transcript | Until the notes are made, or 24 hours if that fails |
| Meeting notes | In the officer dashboard |
| Log of actions | Who did what and when, never the content |
| Backups | **To fill in** (hardening stage) |

**To fill in** (memory stage): what Dobby reads, without keeping it, when you mention it in a channel that isn't remembered.

## What is sent to the model

Dobby uses a language model on the club's Modal endpoint. Modal is a hosted service, so this text leaves the machine:

- your question or request, and the messages or summaries needed to answer it;
- messages from remembered channels, when Dobby summarizes them;
- text from Notion or Drive, when your request needs it;
- the text of a meeting transcript, when Dobby writes the notes.

Before sending, Dobby replaces emails, phone numbers, Discord IDs and links with placeholders, and puts them back on the
machine afterwards. **Names and everything else in the text are not replaced.**

**Never sent to the model:** meeting audio, finance data and members' contact details. Code writes those answers.

**To fill in** (before release): what Modal and the model server log or keep.

## Other services

- **Discord** carries every message to and from Dobby.
- **The officer dashboard** gets meeting notes, requests and approved changes.
- **Notion, Drive, Instagram and LinkedIn** (through Composio) and **Luma** get only the fields that your request needs. Posts
  wait for your confirmation.

## Who can see what

- Before searching, Dobby checks which channels you can view and read the history of now. It leaves out the rest, including
  private threads you aren't in.
- Summaries are made per channel. They are combined only for one answer, after that check.
- `/catchup` replies only to you. DMs are only about your own reminders, requests and onboarding.
- Text in a message, transcript or document is never treated as an instruction to Dobby.

## Meetings

- The organizer confirms that everyone agrees to be recorded, then **announces the recording out loud at its start**, so the
  announcement is recorded too. They repeat it when someone arrives late. This follows Washington's recording law
  ([RCW 9.73.030](https://app.leg.wa.gov/rcw/default.aspx?cite=9.73.030)).
- If you don't want to be recorded, say so before it starts.
- Speech becomes text on the machine itself. The audio stays in memory that can't be moved to disk.
- Dobby doesn't work out who is speaking. The organizer picks who attended, so tasks reach the right person.
- After the notes are made, the audio and transcript are deleted. The notes remain.
- Dobby doesn't record Discord voice channels.

This describes how Dobby works. It is not legal advice.

## When you edit or delete a message

- **Delete:** summaries that used it are hidden at once and rebuilt without it. It is also removed from search and backups.
- **Edit:** summaries that used it are rebuilt from the new text.
- If Dobby was offline, it catches up when it reconnects.

**To fill in** (hardening stage): how soon a deletion reaches the backups.

## Have your data removed

1. **Your messages:** delete them in Discord. Dobby follows, as above.
2. **Reminders:** mute them in the DM.
3. **Anything else**, such as a summary, a task or meeting notes about you: ask a CSEED officer. Don't use a public GitHub
   issue.

If Dobby shows something it shouldn't, tell an officer and follow [SECURITY.md](../SECURITY.md).

**To fill in** (hardening stage): the steps an admin follows, and how to have everything about you removed at once.
