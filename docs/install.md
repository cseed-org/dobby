# Install

> [!IMPORTANT]
> Dobby 1.0 is not released, so these steps don't work yet. They show what installing will be like.

Dobby runs as one container. The published image covers amd64 and arm64, so nothing is compiled on your machine.

## Have ready

| What | Where it comes from |
| --- | --- |
| A Raspberry Pi 5, or another 64-bit Linux machine | It must stay on and have internet access |
| Docker with Compose v2 | [Docker's guide for Debian](https://docs.docker.com/engine/install/debian/), which also fits 64-bit Raspberry Pi OS |
| A Discord bot token | [Discord Developer Portal](https://discord.com/developers/applications): create an application, open **Bot**, copy the token and turn on **Message Content Intent** |
| A Discord server where you may add bots | `setup` prints the link that invites Dobby |
| The address and key of a model endpoint | The club's Modal endpoint, or another one that is OpenAI-compatible |
| A Dobby token for the officer dashboard | An admin creates it in the [officer dashboard](https://github.com/cseed-org/officer-dashboard) |

To record meetings in person, you also need:

| What | Why |
| --- | --- |
| An HTTPS address for Dobby's site | Browsers allow the microphone only over HTTPS. A subdomain on the dashboard's Cloudflare Tunnel is the simplest |
| Swap that never reaches the disk | See [Swap](#swap) |

## Install and start

```sh
git clone https://github.com/cseed-org/dobby.git
cd dobby
docker compose run --rm dobby setup
docker compose up -d
```

`setup` asks for the values above and checks each one as you enter it. It writes the secrets to files, not to environment
variables. If you stop halfway, run it again and it continues where you were.

Then open **Dobby** in the officer dashboard's sidebar. Choose the channels Dobby may remember and where the weekly digest
goes. Until you choose a channel, Dobby remembers none. [Configuration](configuration.md) covers the rest.

**To fill in** (setup stage): the exact questions, where the files go, and how to restore a backup during setup.

## Check it

```sh
docker compose run --rm dobby doctor
```

`doctor` tests each part, says what is wrong and how to fix it. It can also list its checks or run just one.

### Swap

When memory runs short, Linux can move parts of it to disk, which is called swap. A recording must never end up there, so
`doctor` fails if swap is on a disk. Raspberry Pi OS does this by default.

**To fill in** (hardening stage): the tested change for Raspberry Pi OS.

## Update

```sh
git pull
docker compose pull
docker compose up -d
```

**To fill in** (hardening stage): the tested update, backup and restore steps.

## Move from the Python version

1.0 starts with empty data. People and events come from the officer dashboard.

Stop the old bot first: two bots must not run with the same token. If you installed its update timer, turn that off
**before** you stop the bot. Otherwise the timer starts the bot again, and could load the new image into the old setup.

In the old checkout:

```sh
sudo systemctl disable --now dobby-update.timer   # only if you installed it
docker compose down
```

Don't add `-v` to the second command: that would delete the old database.
