# Configuration

Settings live in two places:

| Where | What | How to change it |
| --- | --- | --- |
| Secret files on the machine | Discord token, model endpoint and its key, dashboard token, keys for the connections | Run `setup` again |
| Dobby's page in the officer dashboard | Everything else | On the page, as an admin |

Secrets are kept in files, not in environment variables, and Dobby never prints them.

**To fill in** (setup stage): the name and place of each file.

## On Dobby's page

| Setting | Default |
| --- | --- |
| Channels Dobby remembers | None. An admin turns on each one |
| Weekly digest: channel and time | **To fill in** |
| Reminders | One combined DM a day, and none from 21:00 to 09:00. Each person can snooze or mute theirs |
| Instagram DM relay | Off |
| Connections | The page shows whether each one works now and did over the last 24 hours |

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
| Google Drive and Docs | Composio | **To fill in** (connections stage) |
| Instagram | Composio | A Business or Creator account, linked to a Facebook Page, and your own Meta app with `instagram_basic` and `instagram_content_publish` |
| LinkedIn | Composio | Your own LinkedIn app with **Share on LinkedIn** (`w_member_social`) |
| Luma | Directly | Used only for what the dashboard doesn't cover |

Composio keeps the sign-ins for its services, so revoking one there cuts Dobby off. The needs for Notion, Instagram and
LinkedIn come from the Python version; the connections stage checks them again.
