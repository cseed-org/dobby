# Configuration

Settings live in three places:

| Where | What | How to change it |
| --- | --- | --- |
| Secret files on the machine | Discord token, model key, dashboard token, Cloudflare Access service token, optional Composio and Luma keys | Run `setup` again |
| `dobby.toml` on the machine | The server's ID, and the addresses of the model, the dashboard and Dobby's page | Run `setup` again |
| Dobby's page in the officer dashboard | Everything else | On the page, as an admin |

Secrets are kept in files, not in environment variables, and Dobby never prints them. Dobby's page never asks for one.

In the container, everything is in the `data` volume, at `/data`:

| File | Holds |
| --- | --- |
| `secrets/discord-token` | Discord bot token |
| `secrets/model-api-key` | Key of the model endpoint |
| `secrets/dashboard-token` | Dobby's token for the officer dashboard |
| `secrets/dashboard-access-client-id`, `secrets/dashboard-access-client-secret` | The Cloudflare Access service token, if the dashboard is behind Cloudflare Access. Dobby doesn't start with only one of the two |
| `secrets/composio-api-key`, `secrets/luma-api-key` | Optional keys |
| `dobby.toml` | What isn't secret: the server's ID and the addresses of the model, the dashboard and Dobby's page, and the public key that checks the dashboard's sign-in codes |
| `dobby.sqlite3` | The database |
| `backups/` | Backups made without naming a file |

## Backups

`docker compose run --rm dobby backup` copies the database while Dobby runs, and never replaces a file. A backup leaves out
messages and their search index: after a restore, Dobby reads recent messages from Discord again. It doesn't hold the
secrets or `dobby.toml` either. Keep it private all the same: it has summaries, decisions and tasks, and the exact content of
actions that wait or ended in the last 30 days, such as posts.

After a restore, no approval card from before works, so ask again for what was still waiting. Jobs that were due while Dobby
was off run, except those that must not happen twice, such as sending a reminder: they are skipped. No reminder is
sent on the day of the restore. Dobby also tells nobody what changed on the dashboard before the restore: it notes who is an
officer, how requests stand and what is late, and speaks up again at the next change. An officer who was added while Dobby
was off gets no welcome. A request that was sent after the backup isn't in the restored database, so nobody hears about it any
more: look on the dashboard.

## On Dobby's page

| Setting | Default |
| --- | --- |
| Channels Dobby remembers | None. An admin turns on each one, which includes its threads and the last 90 days. Turning one off removes what Dobby remembers of it |
| The club's time zone, for due dates, quiet hours and the digest | `America/Los_Angeles` |
| Weekly digest: channel, day and time | Off. It uses only channels that everyone who can see the digest's channel can also see. After a change of day, time or time zone, the next one comes at least 4 days after the last. Upcoming events are in it only if everyone who can read its channel is an officer. Dobby can't check that yet, so events are left out |
| Reminders | One combined DM a day about tasks due tomorrow or today, and none from 21:00 to 09:00. Each person can snooze or mute theirs |
| Channel for what a second officer has to approve, such as public posts | The channel where someone asked. Only a channel that nobody but officers can read can be chosen. If others can read it later, Dobby posts no card and says so |
| Offered tasks | At most 5 a day from one person to another, and one DM in 3 hours for each person, none from 21:00 to 09:00. This can't be changed on the page |
| Where Dobby says that something for an event is late | Nowhere. Each late thing is posted once, between 9:00 and 20:00. Dobby checks before each post that only officers can see the channel, and posts nothing if others can or if it can't tell. Drafts are never named |
| Welcome for new officers: what to do first, and links | A short list, and no links. Sent once by DM to officers who are added to the dashboard after Dobby's first start |
| Instagram DM relay | Off |
| Connections | The page shows whether each one works now and did over the last 24 hours |

## The model

`dobby.toml` has its address and name under `[model]`, and `thinking` for models that think before they answer:

| `thinking` | For |
| --- | --- |
| `"off"`, the default | Tells the server to switch thinking off, in the way that vLLM takes (`enable_thinking`). Models that never think ignore it |
| `"on"` | A model whose thinking can't be switched off. Dobby leaves room for it, and answers take longer |
| `"never"` | A server that refuses the switch as an unknown setting, with a model that doesn't think |

In chat, Dobby answers 20 questions an hour and 60 a day for each person, and 300 a day for the whole club, because every
question costs time on the endpoint. A question that never went to the model doesn't count, and a restart starts the count
again. Commands still work after that. An answer that isn't there within ten minutes is given up.

## What each officer may do

Your Discord roles decide what you may do, and Dobby answers you only from channels you can see. For anything in the officer
dashboard, Dobby can do only what both you and Dobby's token may do.

## Connections

The officer dashboard is the main one: it covers people, events, purchases, design requests and the club calendar. Dobby
doesn't see anyone's personal calendar.

| Service | Through | What it needs |
| --- | --- | --- |
| Officer dashboard | Dobby's token | A token that an admin creates and can revoke |
| Notion | [Composio](https://composio.dev) | Share each page Dobby may use with the integration, inside Notion |
| Google Drive and Google Docs | Composio, as two connections | Sign in to both with the club's Google account. Dobby can open only what that account can |
| Instagram | Composio | A Business or Creator account, linked to a Facebook Page, and your own Meta app with `instagram_basic` and `instagram_content_publish`; for the DM relay also `instagram_manage_messages` |
| LinkedIn | Composio | Your own LinkedIn app with **Share on LinkedIn** (`w_member_social`) and **Sign In with LinkedIn using OpenID Connect** (`openid`, `profile`), which tells Dobby whom it posts as |
| Luma | Directly | A key of the club's Luma calendar, which needs a **Luma Plus** subscription. Used only for what the dashboard doesn't cover |

Every Instagram or LinkedIn post needs the requester's confirmation and then a different officer's approval.

In Composio, connect each service for the user ID `dobby`: Dobby uses no other. Keep the connections private, which is
the default: Dobby doesn't see shared ones. Composio keeps these sign-ins, so revoking one
there cuts Dobby off.
