# Configuration

Settings live in three places:

| Where | What | How to change it |
| --- | --- | --- |
| Secret files on the machine | Discord token, model key, dashboard token, Cloudflare Access service token, optional Composio and Luma keys | Run `setup` again |
| `dobby.toml` on the machine | The server's ID, who runs the model and which one it is, and the addresses of the dashboard and Dobby's page | Run `setup` again |
| Dobby's page in the officer dashboard | Everything else | On the page, as an admin |

Secrets are kept in files, not in environment variables, and Dobby never prints them. Dobby's page never asks for one.

In the container, everything is in the `data` volume, at `/data`:

| File | Holds |
| --- | --- |
| `secrets/discord-token` | Discord bot token |
| `secrets/model-api-key` | Key of the club's own model endpoint |
| `secrets/openai-api-key`, `secrets/anthropic-api-key` | The key for OpenAI or Anthropic, if one of them runs the model |
| `secrets/dashboard-token` | Dobby's token for the officer dashboard |
| `secrets/dashboard-access-client-id`, `secrets/dashboard-access-client-secret` | The Cloudflare Access service token, if the dashboard is behind Cloudflare Access. Dobby doesn't start with only one of the two |
| `secrets/composio-api-key`, `secrets/luma-api-key` | Optional keys |
| `/tunnel/token` | Optional: the token of the Cloudflare Tunnel that runs beside Dobby. It has a volume of its own, because the tunnel must not see the rest |
| `dobby.toml` | What isn't secret: the server's ID and the addresses of the model, the dashboard and Dobby's page, and the public key that checks the dashboard's sign-in codes |
| `dobby.sqlite3` | The database |
| `backups/` | Backups made without naming a file |
| `speech/` | Optional: the [speech model](install.md#record-meetings-in-person). It is in no backup, and `./dobby setup speech` gets it again |

How much of the machine Dobby may use is in the file `.env` in Dobby's folder. `./dobby` writes these four only while there is a
speech model, and `./dobby doctor speech` says whether they are enough for a recording. A number of your own stays:

| Setting | Without a speech model | With one |
| --- | --- | --- |
| `DOBBY_MEMORY`: the most memory | 512 MB | 2560 MB |
| `DOBBY_MEMLOCK`: how much of it may be kept off the disk, in bytes | 8 MB | All (`-1`) |
| `DOBBY_CPUS`: the most processors | 1 | 3, or as many as there are |
| `DOBBY_CPU_SHARES`: Dobby's share when the machine is busy. 0 is the usual one | 0 | 256, which is less |

## Backups

`./dobby backup` copies the database while Dobby runs, to a new file in `/data/backups`. Dobby keeps the
last five there and deletes older ones when it makes a new one, because an old backup still holds what was forgotten since. It
makes one by itself only before an update or a restore.

**These backups are on the same disk as Dobby, and there is no copy anywhere else.** If the disk breaks, all of them are gone
with it: summaries, decisions, tasks and reminders, the meetings that Dobby knows, the log of actions, and the settings of
Dobby's page, such as which channels it remembers. The keys are gone too, so you run `setup` again. What is in Discord, on the
dashboard and in connected services such as Notion stays there.

So make a copy from time to time and keep it on another machine. This writes it to a file that only you can read, which you
then move there:

```sh
(umask 077; ./dobby backup - > dobby-backup.sqlite3)
```

A backup leaves out
messages and their search index: after a restore, Dobby reads recent messages from Discord again. It doesn't hold the
secrets or `dobby.toml` either. Keep it private all the same: it has summaries, decisions and tasks, and the exact content of
actions that wait or ended in the last 30 days, such as posts.

To restore one, give the name that `backup` printed. With a wrong name, `restore` lists the ones there are.
`./dobby restore` stops Dobby meanwhile, and starts it again:

```sh
./dobby restore dobby-20270115-180000.sqlite3
```

Or read a file of the machine with `-`:

```sh
./dobby restore - < dobby-backup.sqlite3
```

Dobby backs up what is there now before it replaces it. On a new machine, run `setup` first, then restore.

A backup can hold channels that an admin turned off since. `restore` lists them. With a file from `/data/backups` it asks whether
to remember them again. With `-` it can't ask, so it stops, and you run it again with `--channels forget`, which also removes
what was made from them, or `--channels remember`.

After a restore, no approval card from before works, so ask again for what was still waiting. Jobs that were due while Dobby
was off run, except those that must not happen twice, such as sending a reminder: they are skipped. No reminder is
sent on the day of the restore. If you restore a backup from before this week's digest and also
move the digest to a later day of the same week, a second one is posted.

After a restore, Dobby also tells nobody what changed on the dashboard before it: it notes who is an officer, how requests
stand and what is late, and speaks up again at the next change. An officer who was added while Dobby was off gets no welcome.
A request that was sent after the backup isn't in the restored database, so nobody hears about it any more: look on the
dashboard.

## On Dobby's page

| Setting | Default |
| --- | --- |
| Channels Dobby remembers | None. An admin turns on each one, which includes its threads and the last 90 days. Turning one off removes what Dobby remembers of it |
| The club's time zone, for due dates, quiet hours and the digest. The officer dashboard gives it, and the page only shows it. With an older dashboard, choose it here, the same as there. Otherwise events at the edge of a week can be missing from the digest | `America/Los_Angeles` |
| Weekly digest: channel, day and time | Off. It uses only channels that everyone who can see the digest's channel can also see. After a change of day, time or time zone, the next one comes at least 4 days after the last. Upcoming events are in it only if everyone who can see its channel is an officer. Drafts and events without a time are left out. A decision that Dobby finds more than a day late, or whose summary is just being rebuilt, can miss the digest, which then says that decisions can be missing. `/catchup` still shows it |
| Reminders | One combined DM a day about tasks due tomorrow or today, and none from 21:00 to 09:00. Each person can snooze or mute theirs |
| Channel for what a second officer has to approve, such as public posts, sharing a file with someone who isn't an active officer, and the trash | The channel or thread where someone asked, if nobody but officers can read it. Elsewhere Dobby posts nothing and says why. Best choose one: a second officer easily misses a request inside someone's thread. Only a channel that nobody but officers can read, and where Dobby can write, can be chosen. If others can read it later, Dobby posts no card and says so |
| Offered tasks | At most 5 a day from one person to another. They wait in that person's `/task list`, and Dobby sends no DM about them. This can't be changed on the page |
| Where Dobby says that something for an event is late | Nowhere. Only a channel that just officers can read, and where Dobby can write, can be chosen. Each late thing is posted once, between 9:00 and 20:00. Dobby checks before each post that only officers can see the channel, and posts nothing if others can or if it can't tell. Drafts are never named |
| Welcome for new officers: what to do first, and links. The page shows the message as it arrives | A short list, and no links. Sent once by DM to officers who are added to the dashboard after Dobby's first start |
| Notion page that new notes go under | None, so everyone names a page for each note. Paste the page's link. Dobby saves it only if the club's Notion account can open it |
| Instagram DM relay | Off. Dobby never remembers its channel, so turn that channel's memory off first. It opens at most 20 new threads an hour. Conversations with an open thread go on, the others get theirs later, and the channel is told how many wait. If more than 100 conversations have news at once, some messages may not arrive, and the channel is told that too |
| Connections | The page shows whether each one works now and did over the last 24 hours |

**Audit log** lists who changed a setting, asked for something, approved it or changed a task, and what came of it, but never
the text of a request. Admins can show only one kind, such as settings, tasks or public posts, or only one result, such as what
failed. **Older** goes further back.

## The model

Dobby uses one language model, from one of three providers. `./dobby setup model` asks which, and changes it later:

| `provider` | The model | It needs |
| --- | --- | --- |
| `"compatible"`, the default | The club's own on [Modal](https://modal.com), or any other server with OpenAI's chat completions | Its address (`base_url`) and key |
| `"openai"` | One of [OpenAI's](https://developers.openai.com/api/docs/models) | An API key |
| `"anthropic"` | One of [Anthropic's](https://platform.claude.com/docs/en/about-claude/models/overview) | An API key |

- **Dobby never changes to another provider by itself**, also not when the chosen one is down: that would send the club's text to
  a company nobody chose. [Privacy](privacy.md#what-the-models-provider-keeps) says what each one keeps.
- An API key costs money for each question. A ChatGPT or Claude subscription doesn't pay for it. Set a spending limit in the account
  at the provider. When it is reached, or no credit is left, Dobby says so and its commands still work.
- `setup` gets the list of models from the provider and suggests its newest middle-sized one. Models that the provider is about to
  switch off aren't offered.
- Each provider has a key file of its own, and Dobby uses only the one that belongs to `provider`. If another one is empty or can't be
  read, Dobby writes a line in its log and starts all the same. If you change `provider` in the file
  by hand and there is no key for the new one, the model is not set up, and nothing is sent. The key for the provider before stays
  in its file, so that you can go back. Delete that file if you won't.
- The addresses of OpenAI and Anthropic are fixed. `base_url` counts only for `"compatible"`, and its key belongs to that address: to
  change it, run `./dobby setup model`, which asks for the key again. `api_url` is for tests. `setup` says if it is there, and removes
  it when it saves.
- If OpenAI or Anthropic is too busy for a question, Dobby waits as long as it is asked to, at most 20 seconds, and tries twice more.

`dobby.toml` has all this under `[model]`, with the model's `name`, and `thinking` for models that think before they answer. For a
server of your own:

| `thinking` | For |
| --- | --- |
| `"off"`, the default | Tells the server to switch thinking off, in the way that vLLM takes (`enable_thinking`). Models that never think ignore it |
| `"on"` | A model whose thinking can't be switched off. Dobby leaves room for it, and answers take longer |
| `"never"` | A server that refuses the switch as an unknown setting, with a model that doesn't think |

With OpenAI and Anthropic, `"off"` asks the model to think only a little (`effort: low`). `"on"` and `"never"` leave it to the model,
and `setup` chooses `"never"` for one that doesn't know that setting. There is always room to think: 8,192 tokens on top of the answer with
`"off"`, and 25,000 otherwise. The provider charges for what is used.

A server of your own may sleep while nobody asks. Dobby gives it ten minutes to wake up. A Web Function on Modal keeps the question
until then. A Modal [Server](https://modal.com/docs/guide/servers) or [Endpoint](https://modal.com/docs/guide/endpoints) answers
503 meanwhile, so Dobby asks again every five seconds. For these two, the key is a proxy token of Modal's, with both parts in one
line and a dot between them: `wk-….ws-…`.

A server of your own must be able to call tools and to answer in a given JSON form (`response_format` with a JSON schema). vLLM calls tools
only if it is started with both of these options:

- `--enable-auto-tool-choice`
- `--tool-call-parser <parser>`, with the parser for its model, such as `hermes` for Qwen2.5.
  [vLLM's list](https://docs.vllm.ai/en/latest/features/tool_calling/) has the others.

`setup` tries all this with a few small questions and sets `thinking` itself. `doctor` tries it again, and says what the model
can't do. With OpenAI or Anthropic, these questions cost a little each time.

Mention Dobby in a channel with a question, and it answers in a thread on your message. What needs no thought, such as a
limit that was reached, it says in the channel. To go on, mention it again in that thread: there it
knows what you two said in the last 30 minutes. A new mention in the channel starts a new thread. In a DM you need no mention.

One question in chat usually takes 2 or 3 requests to the model: one to find out what is needed, one to answer or to choose a tool, and
one more if the tool reads a text for the answer. An answer that Dobby can't read is asked for once more, so it can be 5. A question with
`/ask` takes 1 or 2. So the 300 questions a day below are at most 1,500 requests, and summaries and meeting notes have limits of their own.

In chat, Dobby answers 20 questions an hour and 60 a day for each person, and 300 a day for the whole club, because every
question costs money or time on the endpoint. A question that never went to the model doesn't count, and a restart starts the count
again. Questions with `/ask` count too, and other commands still work after that. So that nobody uses up a connected service for
all, each person can use 60 commands an hour and 200 a day, `/ask` among them. `/help` always works. An answer that isn't there within ten
minutes is given up.

For summaries, Dobby asks the model at most 300 times a day for the whole club, and at most 150 of them for one channel with
its threads, so that a busy channel leaves room for the others. The day follows the club's time zone, and a restart doesn't
start the count again. A conversation takes one request, sometimes up to four, and begins only if there is room for four. If
there is more to do than fits, Dobby takes in turns the conversation that has waited longest and the newest one, and the rest
waits for the next day: so after you turn on busy channels, the last 90 days can take several days, and new conversations are
still summarized meanwhile.

After messages of a conversation were edited or deleted, it is summarized again within about an hour, but at most once in
24 hours. At most 100 of the 300 are for conversations that had a summary before, so many edits can make this take longer.

`/catchup` says when summaries are behind, and so does the weekly digest if it has something else to say. The log says, once a
day, when a limit was reached, and also how many messages reached 90 days before a summary had read them.

For meeting notes, Dobby asks the model at most 100 times a day, apart from the summaries. A short meeting takes two
requests, and one of three hours up to about 20. If the limit is reached or the model is away, Dobby tries again for 24 hours.
The same if the officer dashboard is away or has no Meeting Notes yet. Whoever started the meeting gets a DM then.

A meeting that is held in writing ends by itself after three hours. Dobby reads its first 1,500 messages, up to about 150,000
characters, and the notes say from when on something is missing.

## What each officer may do

Your Discord roles decide what you may do, and Dobby answers you only from channels you can see. For anything in the officer
dashboard, Dobby can do only what both you and Dobby's token may do.

## Connections

**Give the club's Notion and Google accounts only pages and folders that every officer may see.** Any officer can find, and
ask Dobby about, everything these accounts can open, also what wasn't shared with that officer.

Officers name a document by its exact title or its link. In Drive, a search also finds words inside documents; in Notion it
finds only titles. Dobby can replace a text inside a Google Doc if it is there exactly once and within one paragraph.
It can also create a folder, and move a file but not a whole folder: the card shows from where to where. A file
in another folder has that folder's sharing, and so does a new folder inside one.

The officer dashboard is the main one: it covers people, events, purchases, design requests and the club calendar. Dobby
doesn't see anyone's personal calendar.

| Service | Through | What it needs |
| --- | --- | --- |
| Officer dashboard | Dobby's token | A token that an admin creates and can revoke |
| Notion | [Composio](https://composio.dev) | Share each page Dobby may use with the integration, inside Notion |
| Google Drive and Google Docs | Composio, as two connections | Sign in to both with the club's Google account. Dobby can open only what that account can |
| Instagram | Composio | A Business or Creator account, linked to a Facebook Page, and your own Meta app with `instagram_basic` and `instagram_content_publish`; for the DM relay also `instagram_manage_messages` |
| LinkedIn | Composio | Your own LinkedIn app with **Share on LinkedIn** (`w_member_social`) and **Sign In with LinkedIn using OpenID Connect** (`openid`, `profile`), which tells Dobby whom it posts as |
| Luma | Directly | A key of the club's Luma calendar, which needs a **Luma Plus** subscription. Used only for what the dashboard doesn't cover: guests, invitations, and approving or declining a guest. Dobby creates no events there and gives no refunds. Approving someone who waits with a paid ticket charges them |

These need the requester's confirmation and then a different officer's approval:

- every Instagram or LinkedIn post;
- sharing a file in Drive with an address that isn't an active officer's;
- moving a file into a folder in Drive that anyone but active officers and the club's account can open;
- moving a file to Drive's trash.

Until the second approval, any officer can reject it on its card, and Dobby tells the requester who did.

The officer dashboard says whose an address is. Only the address counts that an active officer signs in to the dashboard with,
not a second one or one for the calendar. While the dashboard doesn't answer, or is too old to have this check, every address
counts as someone else's. It also does if whoever asks has no active account there with their Discord linked, and in a folder that
more than 15 people can open, besides the club's own account. The same goes for a folder that belongs to someone else or to a shared drive if the club's own
account is listed there: Dobby can't tell that this address is the club's.

In Composio, connect each service for the user ID `dobby`: Dobby uses no other. Keep the connections private, which is
the default: Dobby doesn't see shared ones. Composio keeps these sign-ins, so revoking one
there cuts Dobby off.
