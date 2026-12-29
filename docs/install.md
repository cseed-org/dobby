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
| A language model: the address and key of an endpoint, or an API key | The club's model runs on [Modal](https://modal.com), a hosting service; ask a maintainer. Any other OpenAI-compatible endpoint works too. Or make an API key at [OpenAI](https://platform.openai.com/settings/organization/api-keys) or [Anthropic](https://platform.claude.com), and add credit there. [Privacy](privacy.md#what-the-models-provider-keeps) compares what they keep |
| The address of the [officer dashboard](https://github.com/cseed-org/officer-dashboard) and a token for Dobby | A dashboard admin creates the token, with all three `dobby` permissions and no end date: see [who should do it](#who-creates-the-dashboard-token). If the dashboard is behind Cloudflare Access, also ask for the client ID and secret of its service token |
| Optional: a [Composio](https://composio.dev) key and a Luma key | Only for the [connections](configuration.md#connections) that use them. You can add them later |

Dobby's page, where admins choose its settings and officers record meetings, needs an HTTPS address of its own. Without one
Dobby still answers in Discord, but remembers no channel. [Give the page an address](#give-dobbys-page-an-address) has the steps.

**Memory:** Dobby gets at most 512 MB. If officers [record meetings](#record-meetings-in-person), it gets up to 2.5 GB, and uses
about 1.3 GB while people speak. On a Raspberry Pi 5, Dobby with the speech model loaded took 617 MB before anyone spoke.
Raspberry Pi OS doesn't enforce these limits.

**Storage:** the image is a download of about 50 MB. The speech model takes 660 MB more, and 1.2 GB while it installs. Keep at
least 1 GB free besides, because Dobby [warns](#disk-space) below that.

## The short way

For Raspberry Pi OS, Debian and Ubuntu, 64-bit. Open a terminal and paste this. If it says that `curl` isn't found, run
`sudo apt install -y curl` first:

<!-- x-release-please-start-version -->

```sh
curl -fsSLO https://raw.githubusercontent.com/cseed-org/dobby/v0.1.0/install.sh
sh install.sh
```

<!-- x-release-please-end -->

Run `less install.sh` between the two lines to read it first. The script installs Docker if it isn't there, keeps memory off
the disk, gets this version of Dobby into the folder `dobby` in your home folder, runs [`setup`](#what-setup-asks), starts Dobby and checks it. It
asks before each change to the machine, and leaves a Docker or a Dobby that is there already alone. If it stops, run
`sh install.sh` again: it goes on where it was.

The files come from the release's tag, which never moves. The script starts the image only if it says that it was built from the
same commit. To check the image's signature too, see [Releases](development.md#releases).

Then go on with [what `setup` asks](#what-setup-asks), and [check it](#check-it).

## By hand

The same steps, one by one. Skip this part if you used the script.

### Prepare the machine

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

### Install and start

<!-- x-release-please-start-version -->

```sh
git clone --branch v0.1.0 https://github.com/cseed-org/dobby.git
cd dobby
./dobby pull
./dobby setup
./dobby start
```

<!-- x-release-please-end -->

This installs exactly that version, and it stays until you [update](#update). `./dobby pull` downloads its image. Git's note about a "detached HEAD" is
expected.

If Dobby was already running before `setup`, the last command changes nothing: run `./dobby restart` instead.

## What setup asks

`setup` goes through eight parts, tries each value for real and saves it as soon as it works:

| Part | It asks for |
| --- | --- |
| Discord bot | The bot's token. It shows where to click to get one, and waits until **Message Content Intent** is on |
| Discord server | Which of the bot's servers is Dobby's. If it isn't in the right one yet, `setup` prints the link that adds it |
| Language model | Who runs it, the key, and which model if there are several. Only an endpoint of your own needs an address. It tries [what Dobby needs from it](configuration.md#the-model). A model that is asleep can take a few minutes to answer |
| Officer dashboard | Its address and Dobby's token, and the service token if it is behind Cloudflare Access |
| Dobby's page | Its HTTPS address, or `tunnel` to [run a Cloudflare Tunnel beside Dobby](#give-dobbys-page-an-address). Press Enter to do this later |
| Composio, Luma | Their keys. Press Enter if you don't use them. Later, `setup composio` or `setup luma` can change or remove one |
| Recording meetings | Whether officers want to [record meetings in person](#record-meetings-in-person). If you press Enter, nothing is downloaded |

What you paste as a key or token stays hidden. `setup` writes them to files that only Dobby can read; [Configuration](configuration.md)
lists the files. If you stop halfway, run it again: it continues where you were, and names what is still missing in Discord.

To change one value later, name its part (`discord`, `server`, `model`, `dashboard`, `page`, `composio`, `luma` or `speech`), then restart Dobby:

```sh
./dobby setup model
./dobby restart
```

Never enter a key on Dobby's page: it never asks for one.

> [!WARNING]
> Use a Discord application of its own for Dobby 1.0, also for a trial. It can't share one with the old Python bot: Dobby 1.0
> empties the server's list of commands, and both would answer every message. Never run two Dobbys with one token either:
> they answer everything twice.

The link gives the bot only what it needs: View Channels, Send Messages, Send Messages in Threads, Attach Files,
Read Message History, Create Public Threads and Manage Threads. Keep the bot out of a channel by removing its **View Channel** permission there.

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

- **stays in the club:** the token stops working as soon as they leave or lose the right to make it. Dobby then gets nothing
  from the dashboard any more. Its status page and `./dobby doctor` say so, and also when a token ends within 30 days. With
  a new token, run `./dobby setup dashboard` and restart Dobby. It goes on where it stopped.
- **doesn't usually approve purchases, and isn't the club's only owner:** whoever created the token can't approve or settle
  purchases that are made through Dobby.

Before that admin leaves, have one who stays make a new token. Give it to Dobby, and restart it:

```sh
./dobby setup dashboard
./dobby restart
```

Then have the old token revoked on the dashboard.

### Give Dobby's page an address

Dobby listens on port 8080 of its own machine only. A tunnel or proxy gives it an HTTPS address. Never open Dobby's port to
the internet without a proxy. Use a subdomain **of the dashboard's domain**, such as `dobby.example.org` next to
`dashboard.example.org`: browsers then treat the two as one site, and the sign-in works inside the dashboard.

#### The dashboard's tunnel, on the same machine

If the officer dashboard runs on this machine with its own Cloudflare Tunnel, add Dobby's address to that one. The dashboard
itself isn't changed. Its tunnel runs in a container and can't reach `localhost`, so Dobby also opens its page on the address
that this machine has on that container's network. Other programs on this machine can then open it there too. They see what
anyone on the internet sees: a page that asks them to sign in.

1. In Dobby's folder, paste this. It looks up that address and writes it to `compose.override.yaml`, which Docker Compose reads
   by itself:

   ```sh
   gateway=$(docker network inspect officer-dashboard_tunnel --format '{{(index .IPAM.Config 0).Gateway}}') &&
     case "$gateway" in *:*) false ;; *.*.*.*) ;; *) false ;; esac &&
     printf 'services:\n  dobby:\n    ports:\n      - "%s:8080:8080"\n' "$gateway" >compose.override.yaml &&
     cat compose.override.yaml
   ```

   The last line shows the address, such as `10.250.89.1:8080:8080`. If it shows no address, that network has no IPv4 address
   for this machine, and this way doesn't work there. If it says that there is no such network, `docker network ls` lists the
   names there are. If another program uses port 8080, change the first `8080` in the file to a free number, such as `8081`,
   and use that number in the next step too.
2. In [Cloudflare's dashboard](https://dash.cloudflare.com), open **Networking > Tunnels** and the dashboard's tunnel. On its
   **Routes** tab, press **Add route**, then **Published application**. Choose the subdomain and the domain. As the
   **Service URL**, enter `http://` and the address from step 1 with its first number, such as `http://10.250.89.1:8080`. Don't
   put Cloudflare Access in front of it: officers sign in through the dashboard.
3. Run `./dobby setup page`, enter the new address, and run `./dobby restart`. Then `./dobby doctor page` checks it from outside.

**If Dobby doesn't start afterwards**, delete the file and start it again. It then runs as before, without the page:

```sh
rm compose.override.yaml
./dobby start
```

Without the dashboard's network, Dobby can't start either, and Docker doesn't try again. If that network was gone, for example
after a restart of the machine, bring the dashboard back first, then run `./dobby start`. A firewall on this machine has to let
the network reach the port.

#### A tunnel of Dobby's own

Without another tunnel on this machine, Dobby can run one. Your domain has to be at Cloudflare.

1. Run `./dobby setup page` and type `tunnel`.
2. In [Cloudflare's dashboard](https://dash.cloudflare.com), open **Networking > Tunnels**, press **Create a tunnel**, name it
   `dobby` and press **Create Tunnel**. Copy the command that Cloudflare shows, but don't run it. Paste it into `setup`, which
   keeps only the token in it. **Never paste the command of the dashboard's tunnel:** Cloudflare would then send some of the
   dashboard's visitors to Dobby's machine, where they get an error.
3. On the tunnel's **Routes** tab, press **Add route**, then **Published application**. Choose the subdomain and the domain, and
   enter `http://dobby:8080` as the **Service URL**. Don't put Cloudflare Access in front of it: officers sign in through the
   dashboard.
4. Give `setup` the address, and run `./dobby restart`.

The tunnel is a small container that opens no port on your machine. The network has to let it out on port 7844.
`./dobby doctor tunnel` says whether it is connected, and `./dobby doctor page` whether the page answers from outside. To stop
using it, run `./dobby setup page` again and choose **Remove it**, and delete the tunnel at Cloudflare.

#### Another tunnel or proxy

Send the address to `http://localhost:8080` on Dobby's machine. If the file `.env` in Dobby's folder has a line `DOBBY_PORT=`,
use the number there instead of 8080. A tunnel or proxy that runs in a container can't reach `localhost`: put it on Dobby's
Docker network and use `http://dobby:8080`. Then run `./dobby setup page`, enter the address, and run
`./dobby restart`.

## Record meetings in person

Officers can record a meeting on Dobby's page, and this machine turns the speech into text. That needs a speech model, which
isn't part of Dobby. `setup` asks for it, and you can add it at any time:

```sh
./dobby setup speech
./dobby restart
```

- **Needs:** a download of 480 MB, which then takes 660 MB of disk, and 1.2 GB while it installs. `setup` looks first whether
  there is enough space. While someone records, Dobby uses about 1.3 GB of memory and up to three processor cores, two of
  them for the speech, and lets other programs go first. It understands English.
- **If it breaks off,** run the first command again: it goes on where it stopped. Enter alone deletes nothing. Each file's checksum is checked, and Dobby uses
  the model only when all of it is there and right.
- **If a file is damaged,** which `./dobby doctor speech` finds out, the same two commands get the model again.
- **Remove it:** run the same two commands, and say yes when `setup` asks whether to remove it. Finished notes stay.
  [Uninstalling](#uninstall) Dobby deletes it too.

Without the model everything else works, and the recorder says what is missing. An update of Dobby never downloads a model. If a
new version comes with a better one, the old one works on until `./dobby setup speech` got the new one.

`./dobby` writes what a recording needs of the machine to the file `.env` in Dobby's folder, and takes it out again with the
model: `DOBBY_MEMORY`, `DOBBY_CPUS`, `DOBBY_CPU_SHARES` and `DOBBY_MEMLOCK`. A number that you choose there yourself stays.
Raspberry Pi OS ignores a container's memory limit. There, the speech program watches its own memory: above 2 GB, or when the
machine runs short, it ends, and the notes have a gap at that place. `doctor` warns about this. It also says
that this system has no Landlock, which would keep the speech program to its model while it loads. Nothing has to be done
about either.

**Try it** with `./dobby doctor speech`. It reads the whole model and compares the checksums, looks whether this machine has
enough memory and can keep a recording off the disk, starts the speech program and lets it hear a second of made-up sound. The
plain `./dobby doctor` does the same without the checksums. While a meeting is being recorded there may not be enough memory for
the test; then `doctor` says so and leaves it out.

The model is [Parakeet TDT 0.6B v2](https://huggingface.co/nvidia/parakeet-tdt-0.6b-v2) by NVIDIA, licensed under
[CC BY 4.0](https://creativecommons.org/licenses/by/4.0/). The [sherpa-onnx](https://github.com/k2-fsa/sherpa-onnx) project
converted it to a smaller form, and Dobby downloads it from that project's releases on GitHub. With it comes
[Silero VAD](https://github.com/snakers4/silero-vad), under the MIT license, which tells speech from silence.

## Check it

Run this in the `dobby` folder, like every command that starts with `./dobby`. `./dobby help` lists them all; each only starts
Docker Compose.

```sh
./dobby doctor
```

`doctor` tries each part and prints one line for it: `ok`, `unused`, `WARNING` (Dobby works, but not all of it) or `BROKEN`,
with the fix. It also asks the model, which wakes one that is asleep: that can take minutes, and cost a little. `doctor --list` lists the checks, and `doctor swap` does only that one. If you are still stuck, see
[Support](../SUPPORT.md).

### Every day

| To | Run |
| --- | --- |
| See whether Dobby runs | `./dobby status` |
| See what it did last | `./dobby logs` |
| Stop it, and start it again | `./dobby stop`, then `./dobby start` |

Dobby starts again by itself after the machine restarts or loses power, unless you stopped it. Without the internet it keeps running, and
connects by itself when the internet is back. `./dobby status` calls it healthy meanwhile, but `doctor` names what it can't
reach.

### The clock

Dobby goes by the machine's clock. When that is wrong, reminders come at the wrong time and its page lets nobody in. `doctor`
compares it with Discord's, and so does Dobby at every start, in its log. To set it right, let the machine ask the internet for the
time:

```sh
sudo timedatectl set-ntp true
timedatectl
```

After a minute, the second command should say `System clock synchronized: yes`. A Raspberry Pi has no
battery for its clock, so after a start without the internet it is wrong until the internet is back.

### Disk space

While Dobby runs, it also looks at the disk every hour. With less than 1 GB left it writes a warning to the log
(`./dobby logs`), and with less than 100 MB an error, because it may then lose data. `doctor disk` has the same
limits, and dashboard admins see it on the status page of Dobby's page. Free some space, for example with `docker image prune`.

### Swap

When memory runs short, Linux can move parts of it to disk, which is called swap. A recording must never end up there, so
Dobby doesn't record while swap is on a disk, or when it can't tell. `doctor` fails then, even if you don't record. Raspberry Pi OS uses the disk by default.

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

Once Dobby is installed, run `./dobby doctor swap` after a restart: some systems turn swap on again.

**To fill in** (hardening stage): a test of these commands on a Raspberry Pi 5.

## Update

Dobby never updates itself. To hear about new versions, open the [repository](https://github.com/cseed-org/dobby), choose
**Watch**, then **Custom**, then **Releases**. Update soon when a release fixes a security problem: only the newest version
gets fixes.

Read the [release notes](https://github.com/cseed-org/dobby/releases), then:

```sh
./dobby update
```

It names the newest version and asks. Then it downloads that version, makes a backup, starts the new version and runs `doctor`.
If the download fails, Dobby stays as it was. If the update is broken off, run it again. `./dobby update X.Y.Z` goes to that
version without asking.

`compose.yaml` names the image of its own version. If you set `DOBBY_IMAGE`, that decides instead.

[Backups](configuration.md#backups) says where the backup is and how to restore it.

### Go back a version

Put the version you had in place of `X.Y.Z`:

```sh
./dobby stop
git fetch --depth 1 origin tag vX.Y.Z
git checkout vX.Y.Z
./dobby pull
./dobby start
./dobby status
```

If `./dobby status` says `Restarting`, the newer version has changed the database, and the old one can't read it. Then restore
the backup you made before the update. **What came after that backup is lost.**

```sh
./dobby stop
./dobby restore --discard-current dobby-20270115-180000.sqlite3
./dobby start
```

With a wrong name, `restore` lists the backups there are.

## Uninstall

This deletes everything Dobby knows, with its keys and backups. To keep a backup, first
[copy one to the machine itself](configuration.md#backups), outside this folder.

```sh
./dobby uninstall
cd ..
rm -rf dobby
```

Then take away its access: delete the application in Discord's [Developer Portal](https://discord.com/developers/applications),
have a dashboard admin revoke Dobby's token, and delete its Composio and Luma keys if it had any. If it had a page, delete
its tunnel, or its address in yours.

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
