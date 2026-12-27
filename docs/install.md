# Install

> [!IMPORTANT]
> Dobby 1.0 is not released, so these steps don't work yet. They show what installing will be like. **To fill in** marks
> what is still being decided or tested.

Dobby runs as one container. You download a ready-made image, for a Raspberry Pi 5 (arm64) or a PC (amd64).

**Is the Python version still running? [Stop it first](#move-from-the-python-version).**

## Have ready

| What | Where it comes from |
| --- | --- |
| A Raspberry Pi 5, or another 64-bit Linux machine | It must stay on and have internet access |
| Docker with Compose v2 | [Docker's guide for Debian](https://docs.docker.com/engine/install/debian/), which also fits 64-bit Raspberry Pi OS. `docker compose version` must print 2 or higher |
| Swap that never reaches the disk | Raspberry Pi OS needs a change for this: see [Swap](#swap) |
| A Discord bot token | [Discord Developer Portal](https://discord.com/developers/applications): create an application, open **Bot**, copy the token and turn on **Message Content Intent** |
| A Discord server where you may add bots | `setup` prints the link that invites Dobby to it |
| The address and key of a model endpoint | The club's language model runs on [Modal](https://modal.com), a hosting service; ask a maintainer. Any other OpenAI-compatible endpoint works too |
| A Dobby token for the officer dashboard | An admin creates it in the [officer dashboard](https://github.com/cseed-org/officer-dashboard) |
| Optional: a [Composio](https://composio.dev) key and a Luma key | Only for the [connections](configuration.md#connections) that use them. You can add them later |

To record meetings in person, you also need an HTTPS address for Dobby's site, because browsers allow the microphone only
over HTTPS. A subdomain on the dashboard's Cloudflare Tunnel is the simplest.

**To fill in** (hardening stage): memory and storage needed, and the steps for that subdomain.

## Install and start

```sh
git clone https://github.com/cseed-org/dobby.git
cd dobby
docker compose run --rm dobby setup
docker compose up -d
```

`setup` asks for the values above and checks each one as you enter it. It writes the secrets to files, not to environment
variables. If you stop halfway, run it again and it continues where you were. Run it again too when you want to
add or change a key. Never enter a key on Dobby's page.

Then open **Dobby** in the officer dashboard's sidebar. Choose the channels Dobby may remember and where the weekly digest
goes. Until you choose a channel, Dobby remembers none. [Configuration](configuration.md) covers the rest. In Discord,
`/help` lists what you can ask.

When someone asks Dobby something in a channel, it answers in a thread on their message. For that it needs **Create Public
Threads** and **Send Messages in Threads**, besides **View Channel**, **Send Messages** and **Read Message History**. Where
it may not start a thread, it answers in the channel.

**To fill in** (setup stage): the exact questions, the other Discord permissions, where the files go, and how to
restore a backup during setup.

## Check it

```sh
docker compose run --rm dobby doctor
```

`doctor` tests each part, says what is wrong and how to fix it. It can also list its checks or run just one. If
you are still stuck, see [Support](../SUPPORT.md).

### Swap

When memory runs short, Linux can move parts of it to disk, which is called swap. A recording must never end up there, so
`doctor` fails if swap is on a disk, even if you don't record. Raspberry Pi OS uses the disk by default.

**To fill in** (hardening stage): the tested change for Raspberry Pi OS.

## Update

Make a backup first.

```sh
docker compose run --rm dobby backup
git pull
docker compose pull
docker compose up -d
```

**To fill in** (hardening stage): where backups go, how to restore one, and how to go back a version.

## Move from the Python version

1.0 starts with empty data. People and events come from the officer dashboard.

Stop the old bot first: two bots must not run with the same token. If you installed its update timer, turn that off
**before** you stop the bot. Otherwise the timer starts the bot again, and could load the new image into the old setup.

In the folder the old bot was installed from (`/opt/dobby` if you followed its Pi guide):

```sh
sudo systemctl disable --now dobby-update.timer   # only if you installed it
docker compose down
```

Don't add `-v` to the second command: that would delete the old database. Install 1.0 in a new folder.

Your connections in Composio can stay. Use a key of the same Composio project, then look at `COMPOSIO_ENTITY_ID` in the old
`.env`:

- If it is `dobby`, empty or missing, your Notion, Instagram and LinkedIn connections keep working. One that has expired,
  as Notion's may have, needs a new sign-in.
- If it is something else, connect them again for the user ID `dobby`.

Connect Google Drive and Google Docs in any case: the Python version had neither.
