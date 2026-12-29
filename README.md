<div align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/images/cseed-logo-white.png">
    <img src="docs/images/cseed-logo.png" alt="CSEED" width="160">
  </picture>
  <h1>Dobby</h1>
  <p>The CSEED officers' Discord assistant: catch-up, tasks, meeting notes and events.</p>

[![Status](https://img.shields.io/badge/1.0-in_progress-orange)](#status)
[![CI](https://img.shields.io/github/actions/workflow/status/cseed-org/dobby/ci.yml?branch=main&label=CI)](https://github.com/cseed-org/dobby/actions/workflows/ci.yml)
[![License](https://img.shields.io/badge/license-Apache--2.0-blue)](LICENSE)
[![Last commit](https://img.shields.io/github/last-commit/cseed-org/dobby)](https://github.com/cseed-org/dobby/commits/main)
[![PRs welcome](https://img.shields.io/badge/PRs-welcome-brightgreen)](CONTRIBUTING.md)

[Install](docs/install.md) · [Docs](docs/README.md) · [Privacy](docs/privacy.md) · [Contributing](CONTRIBUTING.md) · [Security](SECURITY.md) · [Report a bug](https://github.com/cseed-org/dobby/issues/new?template=bug_report.yml)
</div>

Dobby is a Discord bot for the officers of CSEED, a student club. It follows the channels an admin chooses, answers
questions about them, keeps track of tasks and events, and turns meetings into short notes. It works with the club's
[officer dashboard](https://github.com/cseed-org/officer-dashboard), which holds the club's people, events and purchases.

## Status

> [!IMPORTANT]
> **Dobby 1.0 is being written and can't be installed yet.** This page and the docs describe what 1.0 will do. The bot
> the club runs today is the older Python version, [kept here](https://github.com/cseed-org/dobby/tree/cfb123fe7808bc71cc5411240d3e486dafb353e9).
> It needs five containers and remembers nothing between requests; 1.0 is one small program with a memory.

## What 1.0 will do

| Feature | What it is for |
| --- | --- |
| Catch me up | `/catchup` sends you a private summary of a channel, with links to the messages |
| Ask the server | Ask in plain words; answers come only from channels you can see, with links |
| Tasks | `/task`, for yourself or another officer, who finds it in `/task list`; it counts once its owner accepts |
| Reminders | One DM a day about your own tasks, with Done, Snooze and Reassign |
| Meeting notes | `/meeting start`, or record in the browser; notes of about 120 words per event, filed in the dashboard |
| Weekly digest | One post a week, in a channel and at a time you choose |
| Event countdown | `/event` shows design, purchases, RSVPs and hosts, and warns only when something is late |
| Requests | Send purchase and design requests by DM, with receipts and status updates |
| Onboarding | One DM with a checklist and links for each new officer |
| Calendar | `/events` shows meetings, events and programs of a day or period; changes after you confirm, with guests by first name, and who gets an email before anything is sent; `/email` shows and changes the address for your own invitations |
| Notion, Drive and Luma | Find and use the club's pages, files and events. A second officer approves sharing a file outside the officers, and the trash |
| Instagram and LinkedIn | Posts, once you confirm and a second officer approves; an Instagram DM relay, off by default, that posts new messages to the club in a channel an admin chooses |

Dobby asks before it posts in public or changes a date, venue, owner or money. Nobody can use it to send Discord DMs to other people.
[Privacy](docs/privacy.md) says what it reads, what it keeps and for how long.

## Install

On a Raspberry Pi 5, or another 64-bit machine with Debian or Ubuntu:

<!-- x-release-please-start-version -->

```sh
curl -fsSLO https://raw.githubusercontent.com/cseed-org/dobby/v0.1.0/install.sh
sh install.sh
```

<!-- x-release-please-end -->

The script asks before it changes the machine. It installs Docker if needed, gets Dobby, runs `setup` and starts it. `setup` asks
for the Discord token, the server, the language model and the dashboard token, checks each
value as you enter it and prints the link that invites Dobby to your server. It also takes the optional keys for other
services, now or later. Everything else is set on Dobby's page in the officer dashboard, which
Dobby needs. **[Install](docs/install.md)** lists what to have ready.

## Develop

Dobby is one Rust program with one SQLite file in one container.

| Path | What |
| --- | --- |
| `crates/dobby` | The program: Discord, the settings site and the command line |
| `crates/dobby-app` | The features, the use of the language model, and the connections to other services |
| `crates/dobby-core` | The rules: access, redaction, confirmations, schedules |
| `crates/dobby-store` | SQLite: migrations and all SQL |
| `crates/dobby-transcribe` | A separate small program that turns speech into text on the machine itself |
| [docs/](docs/README.md) | The guides, [architecture](docs/architecture.md) and [decisions](docs/decisions.md) |

Start with [Development](docs/development.md), and read [CONTRIBUTING.md](CONTRIBUTING.md) before a pull request. For help,
see [SUPPORT.md](SUPPORT.md). Report vulnerabilities privately, as [SECURITY.md](SECURITY.md) describes.

## License

Code: Apache-2.0, see [LICENSE](LICENSE) and [NOTICE](NOTICE). The CSEED name and logo are not licensed; see
[TRADEMARKS.md](TRADEMARKS.md).
