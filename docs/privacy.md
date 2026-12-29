# Privacy

What Dobby reads, what it keeps, what leaves the machine, and how to have your data removed.

> [!IMPORTANT]
> Dobby 1.0 is being written. These are the rules it is built to, and tests must prove them before release. They don't
> describe the Python version the club runs today.

## In short

- Dobby remembers only channels that an admin turned on, with their threads. It then also reads what was posted there in the
  last 90 days. That includes private threads that Dobby can read. Only people who can read such a thread get answers from it.
  Threads that Dobby itself started, for its answers or for Instagram DMs, are not remembered. Neither are messages that
  mention Dobby.
  `/meeting start` also reads what is written in the channel it is used in, from then until the meeting ends.
- It deletes its copy of messages after 90 days, and backups never hold messages. Summaries, decisions and tasks stay.
- It answers you only from channels you can see at that moment. If you ask in a channel, everyone there can read the
  answer, so it uses only what all of them can see.
- Meeting audio goes from the recorder's browser to Dobby over HTTPS and is turned into text there. If Dobby's page has its
  address through a Cloudflare Tunnel, the audio passes through Cloudflare on the way. Dobby never writes it to disk or sends
  it to the model. **The transcript's text does go to the model.**
- What you delete in Discord is hidden in Dobby at once, then removed from its summaries and search. An older backup
  never holds the message, but can hold a summary that used it.

## What is kept, and for how long

| What | Kept |
| --- | --- |
| Messages in remembered channels | 90 days. Never in a backup |
| Which messages, channels and threads were deleted | Only their IDs and when, so that nothing late brings them back and a restored summary can be checked. For the whole server |
| Which messages in remembered channels got a mention of Dobby by an edit | Only their IDs and when, about 90 days, so that nothing late brings the words before the edit back |
| When a message was last summarized again, after its conversation was edited or partly deleted | Only the time, as long as the message. Never in a backup |
| How often the model was asked for summaries of each channel | Only the day, the channel's ID and the number, and how many were for summaries made again. Until the first summary of a later day |
| Summaries and decisions made from them | Until removed, or until an admin turns off their channel, which also deletes its messages at once. [A backup made before that](#when-you-edit-or-delete-a-message) still holds them. After 90 days they point to their messages only by ID and the time of the last edit, without quotes or a hash. This list has every message the model read for a summary, not only the quoted ones |
| Which messages held a decision that a later one replaced | Only their IDs and the time of their last edit, so that an outdated decision doesn't come back. Until their channel is turned off or deleted |
| Tasks: a title of at most 80 characters, who proposed it, whom it was offered to and what they answered, its dates, event and channel | Until its owner deletes it with `/task remove`, or whoever proposed it does while nobody has it. Finished and declined ones: 30 days |
| Who offered a deleted task to whom, without its title | About a day, for the daily limit |
| Whether you turned Dobby's DMs about tasks off, or your DMs were closed, and the day of your last reminder | [Stays](#what-an-admin-does) |
| A purchase or design request that you are filling in: your answers, and the funds, cost accounts and events you can choose from | Until you send or cancel it, or a day after your last answer. Never in a backup |
| A receipt | Never on the machine. Dobby keeps the file's name and size and where it is in your DM, and reads it from Discord when you add it and when you approve the request |
| Requests you sent with Dobby, late events, and which officers were welcomed | The dashboard's ID, the statuses Dobby told you about, and for requests your Discord ID. No text. [Stays](#what-an-admin-does) |
| The email your calendar invitations go to | In the officer dashboard. Dobby reads and changes only your own, and only when you use `/email`. It answers you alone, and a change waits for approval like any other action |
| An action that waits for approval, with its exact content, such as a post's text, an event's guests, the address that gets a file, or your new address for invitations | The content: until 30 days after it was done, skipped or expired. Who asked, approved or rejected, when, and the IDs of the card and of what it changed: [stays](#what-an-admin-does). The card in Discord stays until someone deletes it. A picture for a post is only on the card: Dobby keeps no copy |
| For the Instagram DM relay, if an admin turns it on (it is off by default): which conversation belongs to which thread or waits to be passed on, how often that failed, the other person's ID and the times. The messages themselves are only in Discord and on Instagram | 90 days after the last message |
| What people write in a meeting that `/meeting start` notes | In memory only, until the notes are made, or 24 hours if that fails. Dobby reads it in Discord when the meeting has ended |
| How often the model was asked for meeting notes | Only the day and the number, until the first request of a later day |
| That such a meeting was held | Who started it, where and when, the name and ID of the event or project it is about, and the IDs of Dobby's two messages around it. [Stays](#what-an-admin-does). While Dobby works on the notes, also the ID of their draft on the dashboard, whether not every officer can read the channel, and which of Dobby's DMs about the notes were sent |
| Meeting audio | In memory only, until it is text. What Dobby hasn't received yet is in the memory of the recorder's browser tab, never in the browser's storage |
| Meeting transcript, with the times when nothing was recorded | Until the notes are made, or at most 24 hours after the end of the recording if that fails. If Dobby is off at that time, it deletes it within minutes of running again. If the meeting is deleted or shared in the dashboard while the recording goes on, Dobby deletes it within about a minute, or five when the recorder's tab is closed or has no connection. After the end, Dobby asks the dashboard before it makes the notes and at least every hour after that. It deletes the transcript when it hears that the meeting was deleted or shared, or that whoever recorded it is no officer any more. Never in a backup |
| Who recorded a meeting | Their Discord ID, the dashboard's ID of the meeting, the times, and a fingerprint (hash) of the cookie that may send its sound. Also what is missing in it, and whether its notes were made. About three days, or until the transcript is deleted because the meeting was. Never in a backup |
| Finished meeting notes that the officer dashboard doesn't have yet | Until it has them, at most 24 hours after the meeting ended. Then Dobby deletes them, also if that failed. If Dobby is off at that time, when it runs again. Never in a backup |
| Meeting notes | On the officer dashboard. Dobby keeps nothing of them |
| What Dobby said in a chat | In memory only, for its next answers. Used for 30 minutes, and gone after a restart. Your own messages are read from Discord again, so deleted ones are left out |
| Log of actions | Who did what and when, never the content. For something that waited for approval: who asked, approved or rejected, and its kind, such as "Shared a file in Drive", without the file's name or who got it. **This stays**, also after the content is deleted. For a change on Dobby's page also the old and the new value: a channel, the roles' access, the digest's day and time, or the time zone. For a recording: who confirmed that everyone agreed, when, and the dashboard's ID of the meeting, without its title |
| Whether calls to Notion, Drive, Instagram, LinkedIn and Luma worked | Counts per hour and service, for at most two days |
| Who is signed in to Dobby's page | Their Discord ID, until when they count as an admin, a fingerprint (hash) of their cookie, a random key for the page's forms, and the ID of the sign-in code. It counts for one hour, and is deleted when they sign out or at the next sign-in after that. Never in a backup |
| Backups | Summaries, decisions, tasks, settings, planned jobs, the log of actions, and actions that wait or ended in the 30 days before, **with their exact content**, such as a post's text or an event's guests. Also which meetings were noted, but no text of a meeting and no notes, the counts of calls to connected services and of requests for summaries and notes, and the Instagram DM relay's IDs and times. No messages and no search index of them. Dobby keeps the last five and deletes older ones when it makes a new one. Copies that an admin put elsewhere stay until someone deletes them |

**In a channel that isn't remembered**, Dobby answers from memory only with your question itself. It doesn't keep the
question, and memory reads nothing else there.

## Where Dobby answers

When you ask Dobby a question in a channel, it answers in a public thread on your message. Everyone who sees the channel can read
that thread, also people who join later, just as they could read an answer in the channel. The thread is called "Dobby and"
with your display name. It has no words of your question in its name, because the thread and its name stay when you delete
your message. Discord archives it after a day without messages. In a DM, Dobby answers there.

## What is sent to the model

Dobby uses a language model from one provider, which an admin chose in `setup`: the club's own endpoint on Modal, which is the default,
or OpenAI or Anthropic. Dobby never changes to another by itself. All of them are outside services, so this text leaves the machine:

- your question or request, and the messages, summaries and decisions needed to answer it, with their dates and the
  authors' names;
- when you mention Dobby or write it a DM: that message, and your own last exchanges with it in that thread or DM, at most six from the
  last 30 minutes. If you delete or edit one of those messages, it is left out, and so is every answer made from it. Nobody
  else's messages go along. What a tool answered is left out: the model only learns which tool it was;
- messages from remembered channels with their authors' names and times, when Dobby summarizes them, and the messages of a
  `/meeting`;
- decisions of one channel, when Dobby checks whether a new one replaces an earlier one;
- text from Notion or Drive, when your request needs it;
- the text of a meeting transcript, when Dobby writes the notes.

Before sending, Dobby replaces emails, phone and card numbers, Discord IDs and links with placeholders, and puts them back
on the machine afterwards, only where the people who read the answer could already see them. **Names and everything else in
the text are not replaced.**

An officer who tells Dobby their own address in chat, such as "my email is …", is pointed to `/email`. Code writes that
answer: nothing of the message is sent to the model, and Dobby doesn't keep it.

Dobby finds these values by their form, so some are sent as they are: seven-digit phone numbers without a dash and without a
word such as "call" nearby, foreign ones without `+` or a leading 0, phone numbers with slashes, card numbers with a typing
error or with anything but single spaces or dashes between the digits, a card's expiry date and security code, web addresses
with a rare ending and without a `/`, and anything split over two lines.

**Never sent to the model:** meeting audio, and the finance and member contact records that Dobby looks up in the officer
dashboard. Code writes those answers. Amounts and other details that people write or say themselves **are** sent.

What is on the club calendar isn't sent either: code writes that answer too, for the asker alone. When a guest's name fits
several officers, Dobby asks you with their names, and the model doesn't get those. It also doesn't get who is invited to
a meeting, or how many. For guests invited by an email address, the dashboard tells Dobby only their number.

No part of a receipt is sent to the model, and neither are your answers to the questions of `/request`: code reads them. What
you wrote before the questions began, such as "I need to buy pizza", was an ordinary message to Dobby.

### What the model's provider keeps

As their own pages said in December 2026. Dobby can't check any of it.

| Provider | Keeps requests and answers | Trains on them |
| --- | --- | --- |
| Modal, as a Server or an Endpoint | [Not at all](https://modal.com/docs/guide/security): it only passes them on | The model is the club's own, so nobody does |
| Modal, as a Web Function | [Up to 7 days](https://modal.com/docs/guide/security) | As above |
| OpenAI | [Up to 30 days](https://developers.openai.com/api/docs/guides/your-data), in logs against abuse; longer if a law or a case of abuse demands it. Dobby asks it not to store answers for later use (`store: false`) | Not unless the account's owner allows it |
| Anthropic | [Up to 30 days](https://privacy.claude.com/en/articles/7996866-how-long-do-you-store-my-organization-s-data). What it flags as against its rules: up to 2 years, and the scores of its safety checks up to 7. Longer if a law demands it | [Not without permission](https://platform.claude.com/docs/en/manage-claude/api-and-data-retention) |
| Any other server | Ask whoever runs it | Ask whoever runs it |

Modal also keeps what a program there writes to its log: a day, or 30 days on the Team plan. The model server must not write requests
into it. Anthropic keeps the form that Dobby asks answers in for up to a day. That form is the same for every club and holds nothing
that anyone wrote.

**To fill in** (before release): whether the club's endpoint on Modal is a Server or a Web Function, and what its model server logs.

## Other services

- **Discord** carries every message to and from Dobby.
- **The officer dashboard** gets meeting notes, requests with their receipts, and approved changes. Each comes with the
  Discord ID of the officer who asked or confirmed, or who started the meeting. With the notes come its times, the event it
  is about, which officers wrote something, and whether not every officer can read the channel. When you share a file in Drive or move one, Dobby sends it the address, or
  the addresses of who can open the folder, and learns only whether each is an active officer's. Dobby holds the dashboard's answers in memory and reuses them for 30
  seconds at most. Every minute Dobby also tells it its version, when it started, and which of its own parts work, and nothing else.
- **Cloudflare**, in the suggested setup, carries Dobby's page and the recorder's audio, and can technically read both.
- **Notion, Drive, Instagram and LinkedIn** (through Composio) and **Luma** get only the fields that your request needs. Posts
  wait for approval. For a picture, Composio and Instagram get the address of the file on the approved card. Whoever has that
  address can open the picture for about a day. Dobby first removes what a photo says about itself, such as the place, the
  device, the time, small previews and comments. How it is turned and its colour profile stay. The file you attached stays in
  Discord as you sent it. The Instagram DM relay is off until an admin
  chooses a channel for it. It then copies new messages from people outside the club there: a thread for each conversation, with
  the sender's name on Instagram, the time and the text. Of a picture it says only that there is one. The thread also
  shows what an officer answered, and the channel how many conversations wait for a thread. Whoever can read the channel can read all
  that. It never goes to the model.

## Who can see what

- Before searching, Dobby checks which channels you can view and read the history of now. It leaves out the rest, including
  private threads you aren't in.
- Summaries are made per channel. They are combined only for one answer, after that check.
- `/catchup` and `/ask` reply only to you, from what you can see. When you ask Dobby in a channel, it uses only what
  everyone who can read that channel can also see.
- Dobby checks again right before it answers. If a source was deleted or hidden from you meanwhile, it shows nothing of it.
- If a private answer, or a change that only you confirm, doesn't work out, Dobby tells you why in a DM, not in the channel: the
  reason can say whether a document or meeting exists.
- If an officer rejects what you asked for, Dobby tells you in a DM who it was. Their name is on the card too.
- Something you can't see gets the same reply as something that doesn't exist.
- What a second officer has to approve is shown on a card only where nobody but officers can read: drafts of public posts, and
  for a file in Drive its title, the address that gets it, or the folders it moves between. Dobby checks that
  before each card. In a private thread it also checks the members. If it can't tell, it posts nothing.
- Dobby starts a DM to you only for:
  - reminders of your own tasks;
  - your purchase and design requests;
  - what you asked Dobby to do: the card to confirm, what came of it, or who rejected it;
  - a meeting that you started or recorded;
  - one welcome, if you are a new officer.
- Officers can propose a task to another officer. Dobby sends no DM about it: it waits in that person's `/task list`, to take
  or decline there, and answers to their other `/task` commands say how many wait. The list shows who proposed it and the task's
  title, date and event, nothing else they wrote. One person can offer another at most 5 tasks a day, also if they delete
  some. Nobody is asked again about a task they declined.
- Whoever proposed a task sees in their own `/task list` whether you answered and what you said. They get no DM about it.
- If you are no officer any more, an admin (the leadership role) sees your open tasks in `/task list` and can delete them.
- The weekly digest uses only channels that everyone who can see the digest's channel can also see. The chat of a voice
  channel is left out, unless the digest is posted in that channel. It names the club's events only if everyone who can see
  its channel is an officer, except where someone wrote one into a task's title.
  It shows decisions, and accepted tasks that are due or late with their owners' names. A decision
  that was only proposed, or is unclear, is marked so. What comes from a public thread counts like what comes from its
  channel. Nothing from a private thread is in it, and no task made in a DM, or in the Instagram DM
  relay or its threads.
- On Dobby's page, officers see whether the connections work. Only dashboard admins see and change the settings: the names of all
  channels that Dobby can see, also private ones, the server's roles, and the log of actions with names.
- **Documents:** any officer can find, and ask about, every document that the club's Notion and Google accounts can open,
  also one that wasn't shared with that officer. Notion and Google tell Dobby only what the club's accounts may see.
  A link opens no more than that: Dobby takes only the document's ID from it and asks the service with the club's account.
- Text in a message, transcript or document is never treated as an instruction to Dobby.

## Meetings

In writing, with `/meeting start` in a channel or thread:

- Only officers can start one. Dobby says so openly in that channel, with the latest time it ends and how to end it. If it
  can't post that message, it notes nothing.
- Only what is written there between that message and the end counts. In a channel, its threads don't. This also holds for a
  channel that isn't remembered, and there Dobby reads nothing from before or after.
- Any officer can end it with `/meeting stop`. Otherwise it ends by itself after three hours.
- Dobby reads the messages in Discord only when the meeting has ended, as they are then. What you delete before that is never
  read, and of an edited message only the last text.
- The text goes to the language model with the names of those who wrote it and the times, after the usual replacements. The
  club's list of events and projects isn't sent: code compares it with the words that people used. Only the name
  of the one that a statement is about can go with that statement.
- Each statement in the notes needs an exact quote from a message of that meeting, and code checks it. The quotes and links
  aren't in the notes, with one exception: where the model's sentence could say the opposite of what was
  said, the notes have the whole sentence from the message, with the name of who said it.
- **The notes go to the officer dashboard, never to the channel.** First they are a draft that only the officer who started
  the meeting sees. That officer checks it and can share it with all officers or keep it private. Dobby sends them a DM with
  the link, without anything from the notes.
- **Whoever started the meeting gets the notes only if they still are an officer and can read that channel or thread.** Dobby
  asks Discord before anything goes to the language model, and again right before it sends the notes. If they can't, it keeps
  nothing and tells the channel that there are no notes, without a name or reason. If Discord doesn't answer, Dobby waits.
- The draft lists the officers who wrote something in the meeting, and an item can name who does a task.
- The draft is marked as restricted, so that the dashboard asks before it is shared, unless every officer role and every
  active officer with a linked Discord account can read the channel. **Officers without a linked account don't count.** If
  Dobby can't check a role or an officer, the draft is marked. A private thread always is.
- What you delete or edit before the dashboard has the notes isn't in them: Dobby reads the messages again right before it
  sends them. **After that they stay.** Ask the officer who started the meeting to change or delete them.
- If the dashboard is away, Dobby tries again for 24 hours. Then, or if the notes can't be made, it gives up, tells whoever
  started the meeting, and keeps nothing. It also keeps nothing if the draft or the channel was deleted.
- The name of an event that isn't published yet isn't said in a channel that others than officers read.
- Dobby takes no notes where Instagram DMs arrive. If a channel is chosen for them during a meeting, that meeting gets none.

In person, with a recording:

- The organizer confirms that everyone agrees to be recorded, then **announces the recording out loud at its start**, so the
  announcement is recorded too. They repeat it when someone arrives late. This follows Washington's recording law
  ([RCW 9.73.030](https://app.leg.wa.gov/rcw/default.aspx?cite=9.73.030)).
- If you don't want to be recorded, say so before it starts.
- Speech becomes text on Dobby's own machine. There, the audio is only in memory. Dobby refuses to record on a machine that may
  move memory to its disk, or that doesn't say whether it does.
- When an admin checks whether recording works, Dobby uses a made-up sound, never one from a meeting.
- The speech model comes from GitHub once, when an admin adds it. Nothing about a meeting ever goes there, and the model learns
  nothing from what it hears. [Install](install.md#record-meetings-in-person) says how to remove it.
- Dobby doesn't work out who is speaking. The notes name someone for a task only if that was said. Nobody gets a task or a
  reminder from it.
- If Dobby crashes, no copy of its memory is written to disk.
- After the notes are made, the audio and transcript are deleted. The notes remain.
- Dobby doesn't record Discord voice channels.

This describes how Dobby works. It is not legal advice.

## When you edit or delete a message

- **Delete:** the message leaves search, and summaries and decisions that used it are hidden at once. They are rebuilt if
  their other messages are kept for at least 7 more days. Otherwise only the sentences and decisions that point to it are
  removed, because rebuilding could come too late.
  The other sentences of that summary stay, though the model had read the message when it wrote them.
  Rebuilding takes about an hour, but happens at most once in 24 hours for a conversation, and later if
  [the day's limit](configuration.md) is reached. The old summary stays hidden all that time.
  So someone who changes a message of a conversation every day keeps its summary and decisions hidden most of the time. The
  messages themselves can still be found with `/ask`.
- **Edit:** summaries and decisions that used it are rebuilt in the same way.
- **Tasks** stay, because Dobby makes none from messages: people do, with `/task new`. **A title can repeat what a message
  said**, until someone deletes the task. DMs that Dobby already sent are not changed.
- **Backups:** they hold no messages. A summary in an older backup can still rest on a message you deleted since. After a
  restore, Dobby reads recent messages from Discord again and compares the summaries' messages with it.
- **Search:** a deleted message, or what you edited out, can't be found any more at once. Single words of it can stay
  inside the search index's file, unreadable through Dobby, until the index is made again: within ten minutes, or at the
  next start.
- **A channel that an admin turned off:** a backup from before still holds its summaries and decisions. `restore` lists
  such channels, and brings them back only if the admin says so. Otherwise it removes what was made from them.

**A private thread that Dobby was removed from:** no answer uses it any more, but its messages can stay in the database for
up to 90 days, and its summaries and decisions until an admin turns the channel off.

**While Dobby is offline** it hears nothing. When it is back, it compares the last 90 days of every remembered channel with
Discord and handles what changed as above. Until that is done, which takes minutes, or about an hour on a busy
server, an answer can still use a message you deleted meanwhile. If Discord is away for longer, or Dobby can't see a channel for a while, it follows within a
day after that has passed. Older messages, which only a summary points to, are compared once a week. After a restore,
summaries and decisions stay hidden until their messages were compared.

**When an admin turns a channel off**, Dobby removes its messages, summaries and decisions at once.

## Have your data removed

1. **Your messages:** delete them in Discord. Dobby follows, as above.
2. **Reminders:** press **Stop these DMs** in the DM, or use `/task reminders`. Delete a task with `/task remove`.
3. **Your calendar email:** use `/email`, or change it on the officer dashboard, under Settings → Calendar.
4. **Anything else**, such as a summary or meeting notes about you, or a task after you left: ask a CSEED officer, who follows
   the steps below. Don't use a public GitHub issue.

If Dobby shows something it shouldn't, tell an officer and follow [SECURITY.md](../SECURITY.md).

### What an admin does

No single command removes everything about a person. An admin goes through these steps, in this order:

1. **Messages:** delete the person's messages in Discord, which needs **Manage Messages** there. Dobby must be running and see the
   channel. It removes its copy, and the sentences and decisions that point to them. Other sentences of the same summary
   [can stay](#when-you-edit-or-delete-a-message): step 2 removes those too.
2. **What others wrote about them:** a summary or decision from other people's messages can still name them. On Dobby's page, turn
   that channel off, which removes all its summaries and decisions at once. If you turn it on again, Dobby reads the last 90 days
   anew, and can write the name again while those messages are in Discord. What it knew from before is gone.
3. **Tasks:** they delete their own with `/task remove`. Once they are no officer any more, `/task list` shows an admin (the
   leadership role) their open tasks, and `/task remove` deletes them. Finished and declined ones go after 30 days.
   A task that nobody accepted yet is deleted by whoever proposed it. If they left, whoever it is offered to declines it.
   Whoever has a task that the person proposed or was once offered, or whose title names them, deletes that one.
4. **What Dobby posted in Discord,** such as answers, cards and the relay's threads: delete it there.
5. **On the officer dashboard:** meeting notes, requests, and the address for invitations. Dobby can't delete these there.
6. **Waiting:** the content of what they asked Dobby to do goes 30 days after it ended. For someone who
   wrote to the club on Instagram, their ID goes 90 days after the last message. Nobody can make either faster.
7. **Backups:** they don't end by age. Dobby keeps the last five, and deletes the oldest only when it makes a new one. So run
   `./dobby backup` five times, after step 6. That replaces all in Dobby's folder that it named itself. Delete copies
   that someone named or put elsewhere by hand. Restoring an old backup brings back what was in it.

**What can't be removed alone.** It has the person's ID on Discord or the dashboard, and no text that anyone wrote except
the names of events and projects:

- the log of actions: what they asked for, approved, rejected or changed, and when;
- for each of these actions, the IDs of its card and of what it changed, such as a file or a meeting;
- which meetings in writing they started, where and when, and the name of the event or project. That name stays also if
  it names someone else;
- which settings they changed last, until someone changes them again, and which channels they turned on, until those are
  turned off;
- which requests they sent, and that they were welcomed as an officer;
- whether they turned reminders off, and when Dobby last sent them one.

Everything else in this list goes only with all of Dobby's data, when someone [uninstalls](install.md#uninstall) it. What the
model's provider keeps is [above](#what-the-models-provider-keeps).
