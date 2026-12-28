# Working in this repository

Dobby is one Rust program, one SQLite file and one container. The Python version it replaces is on `main` until 1.0:
`git show origin/main:<path>`.

## Crates

| Crate | Holds | May use |
| --- | --- | --- |
| `dobby-core` | Types, rules and the ports (traits for outside systems). No I/O | none of ours |
| `dobby-store` | The database: migrations and all SQL | `dobby-core` |
| `dobby-app` | What Dobby does: features, agent, clients, and the registry, router and job runner that run them | `dobby-core`, `dobby-store` |
| `dobby` | The program: commands, settings file, Discord connection, site, wiring | `dobby-app`, `dobby-core`, `dobby-store` |
| `dobby-transcribe` | Speech to text, a separate program with its own process | `dobby-core` |
| `dobby-testkit` | Fakes, `TestApp`, contract checks and `DobbyProcess`. Only ever a dev-dependency | `dobby-app`, `dobby-core`, `dobby-store` |

`crates/dobby/tests/architecture.rs` tests this table and the rules below that name it.

## Where things go

Each lane owns its modules. They all exist already, so no lane has to edit a list of modules or features.

| Lane | Owns |
| --- | --- |
| A. Discord, access, confirmations | `dobby/src/discord/`, `ports/discord.rs`, `router.rs`, `events.rs`, `actions.rs`, `app.rs`, `registry.rs`, `feature.rs`, `command.rs`, `tool.rs`, `core/output.rs`, `features/{confirmations,help}.rs` |
| B. Memory, catch-up, ask | `dobby-app/src/memory/`, `dobby-store/src/{messages,topics,decisions,changes}.rs` |
| C. Agent, redaction, evals | `dobby-app/src/agent/`, `ports/model.rs`, `conversation.rs`, `http.rs`, `core/redaction.rs`, `wiring/{model,redactor}.rs` |
| D. Dashboard, requests, countdown, onboarding | `dobby-app/src/dashboard/`, `ports/dashboard.rs`, `features/{requests,countdown,onboarding,calendar}.rs` (`calendar` has `/email`), `wiring/dashboard.rs` |
| E. Connectors | `dobby-app/src/connectors/`, `ports/connectors.rs`, `wiring/connectors.rs` |
| F. Site, setup, doctor | `config.rs`, `cli.rs`, `run.rs`, and new `dobby/src/{web,setup,doctor}/` |
| T. Test suite | `tests/`, `dobby-testkit`, `jobs.rs` and every simulated service |
| Meetings | `dobby-app/src/meetings/`, `dobby-store/src/meetings.rs`, `ports/transcriber.rs`, `wiring/transcriber.rs`, `dobby-transcribe` |
| G. Tasks, reminders, digest | `features/{tasks,reminders,digest}.rs`, `dobby-store/src/tasks.rs` |

`ports/` is in `dobby-core/src`, `features/` in `dobby-app/src`, `wiring/` in `dobby/src`. Need a change in another lane's file?
Agree on it with that lane first. Whoever changes a port also changes its fake, its contract check and its `NotBuilt`.
Until lane T's simulated Discord and lane A's client are there, test with `TestApp`.

These files belong to everyone: `Cargo.toml`, `Cargo.lock`, `dobby-store/src/lib.rs`, `migrations.rs`, `backup.rs`, `tests/coverage.json`, `docs/`.
On a conflict in `Cargo.lock`, take the base branch's and let `cargo` add yours again.

## Add a feature

1. Write `crates/dobby-app/src/features/<name>.rs`, or a folder: a type that implements `Feature`.
   `crates/dobby-app/tests/example_feature.rs` is a complete one, with its tests.
2. Return it from its module's `features()`.
3. New data: a typed method in `dobby-store`, and a migration if the schema changes.
4. Test it through `App` with the fakes and a real database. Test who may not use it, too.

A feature declares what it has, and the program does the rest:

| Method | For |
| --- | --- |
| `commands` | Slash commands. Each states the access it needs and whether its reply is private |
| `buttons` | Presses of its buttons, from the access it states. An error is told to that person alone and leaves the message as it is |
| `conversation` | Answering messages: in a flow or thread it keeps open, or (one feature only) every other DM and mention |
| `tools` | What the model may ask for. A write tool says what would happen (`prepare`), and runs only when that was approved |
| `jobs` | Scheduled work, or runs added with `App::add_job`. Work that waits for the model goes to `Runner::Model`, and long reading from Discord to `Runner::Reading` |
| `listener` | Keeping the database in step with messages posted, edited and deleted. In order, quick, database only, safe to repeat |
| `help` | Its lines in `/help` |

## Add a migration

Take the next number, add the file to `FILES` in `dobby-store/src/migrations.rs`, and use `STRICT` tables. If another
branch merged that number first, renumber yours. Never edit, rename or renumber one that is on `main` or `rewrite/rust`.
The one exception: before 1.0, one pull request may join all of them into `0001`, because no installation exists yet.

To rebuild a table that a `readable_` view reads, drop the view first and create it again afterwards. Otherwise SQLite
refuses the rename.

A new table also goes into a list in `backup.rs`: copied, or left out because it holds what people wrote (tested).

## Rules

- **SQL** only in `dobby-store`. Tested.
- **Outside systems** only behind a port. The store is not one: tests use real SQLite.
- **What Dobby says** is a `Message`. It cannot ping anyone, and it removes every URL from its text and parts `](`. Add links with `Link`
  or `LinkPolicy`, and sources with `cite`. It can be any length: sending splits it. Only `dobby/src/discord/render.rs`
  turns it into Discord messages.
- **Approvals**: a card shows what will happen with `Message::exact`, never shortened and in messages of its own. Everything a write needs is in its
  parameters, also the channel. Give `ApprovedCall::key` to services that ignore a repeat.
- **HTTP** goes through `dobby_app::http`, which maps failures to an `ErrorKind` and never repeats a write. `Http::new`
  follows no redirect; `Http::following_results` is for the model only,
  and `Downloads` for public files with a checksum.
- **What the model gets** is `RedactedText`, from an `agent::redaction_scope()` made for that one request. What it returns
  is untrusted: check it, and restore placeholders only for the audience that will see them. Only `agent` asks the model
  (tested): turn text into fields with `agent::extract`, and offer actions as tools. A schema must suit every
  provider: `FakeModel` checks it against `dobby_testkit::schemas`. A tool that reads answers in a DM,
  unless its `visibility` says that everyone in the channel may see it.
  Tool schemas are strict (tested): every property is in `required`, and one that people may leave out also allows `null`,
  which the tool gets as not given.
- **Remembered messages**: ask `Discord::visible_channels` first and pass the result to the query. Never cache it. Read
  through the `readable_` views, which hide what was just edited or deleted. Delete with `Store::purge`.
- **Errors**: `Error::new(kind, "what Dobby was doing")`. People see only `user_text()`. For a write, use a kind that
  `had_no_effect()` accepts only when nothing can have changed; every other kind makes the action `unknown`.
- **Logs** hold names of things, IDs and counts. Text people wrote is `Sensitive`; traced functions use
  `#[instrument(skip_all)]` (tested). Never log a cause's text.
- **Time**: ask `app.now()`. Store UTC milliseconds; keep a zone and local time for what repeats. Local means
  `app.time_zone()`.
- **Limits**: 800 lines a file (tested), 150 a function (Clippy). No `unsafe`, and no `unwrap`, `expect` or `panic!`
  outside tests.
- **Dependencies**: versions in the root `Cargo.toml`, only ones in use. `rusqlite` moves together with
  `rusqlite_migration`. Only the `dobby` crate has a version; the others stay `0.0.0`. Rust's version is in
  `rust-toolchain.toml` and the `Dockerfile`; a test compares them.
- **Test data** is made up. The repository is public.

## Tests

| Suite, and its CI job | Where | Holds |
| --- | --- | --- |
| `unit` | beside the code, and other crates' `tests/` | Rules, properties (`proptest`), features on `TestApp`, architecture |
| `store` | `dobby-store` | Queries, migrations, reopening and backup, on real SQLite |
| `contract` | `dobby-app/tests/contract/`; for the Discord client `dobby/src/discord/tests.rs`, in `unit` | `dobby_testkit::contract` on each fake and on each real client in front of a mock server or a simulated service |
| `e2e` | `tests/e2e/` | The real program against simulated services |
| `unit` | `tests/evals/` | How Dobby behaves in chat, with a scripted model |
| `speech` | `dobby-transcribe/tests/speech.rs`, and the scripts beside it | The real speech model, on both architectures. The rest of that crate is in `unit`, with a made-up model |
| `browser` | `tests/browser/` | Dobby's page in Chromium, Firefox and WebKit, only when it changes ([how](docs/testing.md#dobbys-page-in-browsers)) |
| `privacy` | `tests/privacy/` | Promises to people: a failure blocks every merge |
| `image` | `tests/install/`, `tests/pi/` | `install.sh` and `./dobby` on a clean Debian, with real Docker packages, and the test for a real machine |
| `coverage` | `tests/coverage.json` | The least coverage, overall and for sensitive files. Raise a number, never lower it. Add new files that decide about access, approvals or private text, with their tests in a sibling `tests.rs`, which does not count |

- Time is simulated: move `FakeClock`, or `DobbyProcess::set_time` for the real program, which returns when everything due
  at that time has ended. Don't sleep.
- `DobbyProcess::new` takes extra settings: point `discord.api_url`, `discord.gateway_url`, `model.base_url`,
  `dashboard.url` and `connectors.*_url` at the simulated services. A new outside address needs a setting too.
- Test refusals and failures as well. A fixed bug gets a test that failed before.
- No secrets and no network: pull requests from forks run every suite.

## Checks

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo nextest run --workspace        # or cargo test --workspace
cargo test --workspace --doc
cargo deny check
```

CI (`.github/workflows/ci.yml`) runs these, with one job per suite, coverage, a secret scan, and the image for amd64 and
arm64.

Without Rust on your computer, or on Windows, where some suites need Unix, run them in Docker. The volumes keep the downloads and the build:

```sh
docker run --rm -v "$PWD:/src" -w /src \
  -v dobby-cargo:/usr/local/cargo/registry -v dobby-rustup:/usr/local/rustup -v dobby-target:/target \
  -e CARGO_TARGET_DIR=/target -e CARGO_BUILD_JOBS=2 \
  rust:1.100.0-slim-trixie cargo test --workspace
```

In Git Bash on Windows, put `MSYS_NO_PATHCONV=1` before it. To try the image:
`docker build -t dobby:local . && DOBBY_IMAGE=dobby:local docker compose up`.
