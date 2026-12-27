# Install

> [!IMPORTANT]
> Dobby 1.0 is not released, so these steps don't work yet. They show what installing will be like. **To fill in** marks
> what is still being decided or tested.

Dobby runs as one container. You download a ready-made image, for a Raspberry Pi 5 (arm64) or a PC (amd64).

**Is the Python version still running? [Stop it first](#move-from-the-python-version).**

## Have ready

| What | Where it comes from |
| --- | --- |
| A Raspberry Pi 5 with 64-bit Raspberry Pi OS, or another 64-bit Linux machine | It must stay on and have internet access |
| A Discord account that has **Manage Server** in the club's server | `setup` explains how to make the bot's account, and prints the link that adds it to the server |
| The address and key of a model endpoint | The club's language model runs on [Modal](https://modal.com), a hosting service; ask a maintainer. Any other OpenAI-compatible endpoint works too |
| The address of the [officer dashboard](https://github.com/cseed-org/officer-dashboard) and a token for Dobby | A dashboard admin creates the token, with all three `dobby` permissions and no end date: see [who should do it](#who-creates-the-dashboard-token). If the dashboard is behind Cloudflare Access, also ask for the client ID and secret of its service token |
| Optional: a [Composio](https://composio.dev) key and a Luma key | Only for the [connections](configuration.md#connections) that use them. You can add them later |

Dobby's page, where admins choose its settings and officers record meetings, needs an HTTPS address of its own. Without one
Dobby still answers in Discord, but remembers no channel. [Give the page an address](#give-dobbys-page-an-address) has the steps.

**To fill in** (hardening stage): memory and storage needed.

## Prepare the machine

These steps start at a fresh 64-bit Raspberry Pi OS (Bookworm or newer). Open a terminal and copy the blocks in order. On
another Linux, follow [Docker's guide](https://docs.docker.com/engine/install/) instead of step 2. If `docker compose version`
already prints 2 or higher, go on with step 3.

1. Install what the next steps need:

   ```sh
   sudo apt update
   sudo apt install -y git ca-certificates curl
   ```

2. Install Docker from Docker's own packages ([its guide for Debian](https://docs.docker.com/engine/install/debian/) explains them):

   ```sh
   sudo install -m 0755 -d /etc/apt/keyrings
   sudo curl -fsSL https://download.docker.com/linux/debian/gpg -o /etc/apt/keyrings/docker.asc
   sudo chmod a+r /etc/apt/keyrings/docker.asc
   echo "deb [arch=$(dpkg --print-architecture) signed-by=/etc/apt/keyrings/docker.asc] https://download.docker.com/linux/debian $(. /etc/os-release && echo "$VERSION_CODENAME") stable" | sudo tee /etc/apt/sources.list.d/docker.list
   sudo apt update
   sudo apt install -y docker-ce docker-ce-cli containerd.io docker-buildx-plugin docker-compose-plugin
   ```

3. Allow yourself to use Docker. Whoever is in this group is as powerful as root on this machine.

   ```sh
   sudo usermod -aG docker $USER
   ```

4. Keep memory off the disk, and restart, which step 3 needs too. This is for a new Raspberry Pi OS; [Swap](#swap) says why,
   and what to do on an older one or another Linux.

   ```sh
   sudo mkdir -p /etc/rpi/swap.conf.d
   printf '[Main]\nMechanism=zram\n' | sudo tee /etc/rpi/swap.conf.d/80-dobby.conf
   sudo reboot
   ```

5. After the restart, this must print 2 or higher:

   ```sh
   docker compose version
   ```

## Install and start

<!-- x-release-please-start-version -->

```sh
git clone --branch v0.1.0 https://github.com/cseed-org/dobby.git
cd dobby
docker compose run --rm dobby setup
docker compose up -d
```

<!-- x-release-please-end -->

This installs exactly that version, and it stays until you [update](#update). Git's note about a "detached HEAD" is
expected.

If Dobby was already running before `setup`, the last command changes nothing: run `docker compose restart` instead.

`setup` goes through seven parts, tries each value for real and saves it as soon as it works:

| Part | It asks for |
| --- | --- |
| Discord bot | The bot's token. It shows where to click to get one, and waits until **Message Content Intent** is on |
| Discord server | Which of the bot's servers is Dobby's. If it isn't in the right one yet, `setup` prints the link that adds it |
| Language model | Its address and key, and which model if there are several. It tries [what Dobby needs from it](configuration.md#the-model). A model that is asleep can take a few minutes to answer |
| Officer dashboard | Its address and Dobby's token, and the service token if it is behind Cloudflare Access |
| Dobby's page | Its HTTPS address. Press Enter to do this later |
| Composio, Luma | Their keys. Press Enter if you don't use them. Later, `setup composio` or `setup luma` can change or remove one |

What you paste as a key or token stays hidden. `setup` writes them to files that only Dobby can read; [Configuration](configuration.md)
lists the files. If you stop halfway, run it again: it continues where you were, and names what is still missing in Discord.

To change one value later, name its part (`discord`, `server`, `model`, `dashboard`, `page`, `composio` or `luma`), then restart Dobby:

```sh
docker compose run --rm dobby setup model
docker compose restart
```

Never enter a key on Dobby's page: it never asks for one.

> [!WARNING]
> Use a Discord application of its own for Dobby 1.0, also for a trial. It can't share one with the old Python bot: Dobby 1.0
> empties the server's list of commands, and both would answer every message. Never run two Dobbys with one token either:
> they answer everything twice.

The link gives the bot only what it needs: View Channels, Send Messages, Send Messages in Threads, Read Message History,
Create Public Threads and Manage Threads. Keep the bot out of a channel by removing its **View Channel** permission there.

Then open **Dobby** in the officer dashboard's sidebar. Choose the channels Dobby may remember and where the weekly digest
goes. Until you choose a channel, Dobby remembers none. [Configuration](configuration.md) covers the rest. In Discord,
`/help` lists what you can ask.

The server's owner and administrators see every channel. For any channel to count as for officers only, which approvals and
late events need, give the owner an officer role. Take the **Administrator** permission from each role that isn't for
officers, or make the role Officer or higher on Dobby's page: everyone who has it then gets officer access in Dobby.

When someone asks Dobby something in a channel, it answers in a thread on their message. Where it lacks **Create Public
Threads** or **Send Messages in Threads**, it answers in the channel.

### Who creates the dashboard token

Choose an admin who

- **stays in the club:** the token stops working when they are no longer an admin.
- **doesn't usually approve purchases, and isn't the club's only owner:** whoever created the token can't approve or settle
  purchases that are made through Dobby.

### Give Dobby's page an address

Dobby listens on port 8080 of its own machine only. A tunnel or proxy gives it an HTTPS address. Never open Dobby's port to
the internet without a proxy. If the dashboard uses a
Cloudflare Tunnel, add a subdomain **of the same domain**, such as `dobby.example.org` next to `dashboard.example.org`: browsers
then treat the two as one site, and the sign-in works inside the dashboard.

1. In Cloudflare's dashboard, open the tunnel and add a published application (a public hostname).
2. Enter the subdomain and domain. As the service, choose HTTP and `localhost:8080` if the tunnel runs on Dobby's machine.
   A tunnel that runs in a container can't reach that address: put it on Dobby's Docker network and use `dobby:8080`.
3. Don't put Cloudflare Access in front of it. Officers sign in through the dashboard.
4. Tell Dobby, and restart it:

   ```sh
   docker compose run --rm dobby setup page
   docker compose restart
   ```

## Check it

Run this in the `dobby` folder, like every `docker compose` command here:

```sh
docker compose run --rm dobby doctor
```

`doctor` tries each part and prints one line for it: `ok`, `unused`, `WARNING` (Dobby works, but not all of it) or `BROKEN`,
with the fix. It also asks the model, which wakes one that is asleep: that can take minutes, and cost a little. `doctor --list` lists the checks, and `doctor swap` does only that one. If you are still stuck, see
[Support](../SUPPORT.md).

### Every day

| To | Run |
| --- | --- |
| See whether Dobby runs | `docker compose ps` |
| See what it did last | `docker compose logs --tail 50 dobby` |
| Stop it, and start it again | `docker compose stop`, then `docker compose up -d` |

Dobby starts again by itself after the machine restarts or loses power, unless you stopped it. Without the internet it keeps running, and
connects by itself when the internet is back. `docker compose ps` calls it healthy meanwhile, but `doctor` names what it can't
reach.

Dobby goes by the machine's clock. If reminders come at the wrong time or its page doesn't let anyone in, look at `timedatectl`: it
should say `System clock synchronized: yes`. If it doesn't, run `sudo timedatectl set-ntp true`.

### Disk space

While Dobby runs, it also looks at the disk every hour. With less than 1 GB left it writes a warning to the log
(`docker compose logs dobby`), and with less than 100 MB an error, because it may then lose data. `doctor disk` has the same
limits, and dashboard admins see it on the status page of Dobby's page. Free some space, for example with `docker image prune`.

### Swap

When memory runs short, Linux can move parts of it to disk, which is called swap. A recording must never end up there, so
`doctor` fails if swap is on a disk, even if you don't record. Raspberry Pi OS uses the disk by default.

**A new Raspberry Pi OS** has the `rpi-swap` package. Step 4 of [Prepare the machine](#prepare-the-machine) keeps swap in
compressed memory only. This also removes the old swap file. The setting is from the package's
[manual](https://github.com/raspberrypi/rpi-swap/blob/HEAD/man/man5/swap.conf.5).

**An older Raspberry Pi OS** has `dphys-swapfile`, which turns swap on at every start. If
`systemctl status dphys-swapfile` finds it, turn that off, and restart:

```sh
sudo systemctl disable --now dphys-swapfile
sudo reboot
```

**On another Linux**, turn swap off with `sudo swapoff -a` and remove its line from `/etc/fstab`.

Once Dobby is installed, run `docker compose run --rm dobby doctor swap` after a restart: some systems turn swap on again.

**To fill in** (hardening stage): a test of these commands on a Raspberry Pi 5.

## Update

Dobby never updates itself. To hear about new versions, open the [repository](https://github.com/cseed-org/dobby), choose
**Watch**, then **Custom**, then **Releases**. Update soon when a release fixes a security problem: only the newest version
gets fixes.

Read the [release notes](https://github.com/cseed-org/dobby/releases), make a backup, and put the new version in place of
`X.Y.Z`:

```sh
docker compose run --rm dobby backup
git fetch --tags
git checkout vX.Y.Z
docker compose pull
docker compose up -d
docker compose run --rm dobby doctor
```

`compose.yaml` names the image of its own version. If you set `DOBBY_IMAGE`, that decides instead.

[Backups](configuration.md#backups) says where the backup is and how to restore it.

### Go back a version

Put the version you had in place of `X.Y.Z`:

```sh
docker compose stop
git checkout vX.Y.Z
docker compose pull
docker compose up -d
docker compose ps
```

If `docker compose ps` says `Restarting`, the newer version has changed the database, and the old one can't read it. Then restore
the backup you made before the update. **What came after that backup is lost.**

```sh
docker compose stop
docker compose run --rm dobby restore --discard-current dobby-20270115-180000.sqlite3
docker compose up -d
```

With a wrong name, `restore` lists the backups there are.

## Uninstall

This deletes everything Dobby knows, with its keys and backups. To keep a backup, first
[copy one to the machine itself](configuration.md#backups), outside this folder.

```sh
docker compose down --volumes --rmi all
cd ..
rm -rf dobby
```

Then take away its access: delete the application in Discord's [Developer Portal](https://discord.com/developers/applications),
have a dashboard admin revoke Dobby's token, and delete its Composio and Luma keys if it had any. If it had a page, remove its address from the tunnel.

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
