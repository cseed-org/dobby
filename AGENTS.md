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

Each lane owns its modules. Shared files get one line per lane: `lib.rs`, `features/mod.rs`, `wiring.rs`, `migrations.rs`.

| Lane | Modules |
| --- | --- |
| Discord, access, confirmations | `dobby/src/discord/`, cards and buttons in `dobby-app/src/actions.rs` |
| Memory, catch-up, ask | `dobby-app/src/memory/`, `dobby-store/src/{messages,topics,decisions}.rs` |
| Agent, redaction, evals | `dobby-app/src/agent/` |
| Dashboard, requests, countdown, onboarding | `dobby-app/src/dashboard/`, `dobby-app/src/features/` |
| Connectors | `dobby-app/src/connectors/` |
| Site, setup, doctor | `dobby/src/web/`, `dobby/src/setup/`, `dobby/src/doctor/` |
| Meetings | `dobby-app/src/meetings/`, `dobby-store/src/meetings.rs`, `dobby-transcribe` |
| Tasks, reminders, digest | `dobby-app/src/features/`, `dobby-store/src/tasks.rs` |

## Add a feature

1. Write `crates/dobby-app/src/features/<name>.rs`, or a folder: a type that implements `Feature`.
   `crates/dobby-app/tests/example_feature.rs` is a complete one, with its tests.
2. Add its line to `features::all()`.
3. New data: a typed method in `dobby-store`, and a migration if the schema changes.
4. Test it through `App` with the fakes and a real database. Test who may not use it, too.

A feature declares what it has, and the program does the rest:

| Method | For |
| --- | --- |
| `commands` | Slash commands. Each states the access it needs and whether its reply is private |
| `buttons` | Presses of its buttons. Check who pressed: anyone who sees a button can |
| `tools` | What the model may ask for. `Effect::Write` runs only from an approved action |
| `jobs` | Scheduled work, or runs added with `store.jobs().add` |
| `listener` | Messages posted, edited and deleted |
| `help` | Its lines in `/help` |

## Add a migration

Take the next number, add the file to `FILES` in `dobby-store/src/migrations.rs`, and use `STRICT` tables. If another
branch merged that number first, renumber yours. Never edit, rename or renumber one that is on `main` or `rewrite/rust`.

## Rules

- **SQL** only in `dobby-store`. Tested.
- **Outside systems** only behind a port. The store is not one: tests use real SQLite.
- **What Dobby says** is a `Message`. It cannot ping anyone, and it removes every URL from its text; add links with
  `Link` or `LinkPolicy`. Only `dobby/src/discord/render.rs` turns it into a Discord message.
- **What the model gets** is `RedactedText`, from a `RedactionScope` made for that one request. What it returns is
  untrusted: check it, and restore placeholders only for the audience that will see them.
- **Remembered messages**: ask `Discord::visible_channels` first and pass the result to the query. Never cache it.
- **Errors**: `Error::new(kind, "what Dobby was doing")`. People see only `user_text()`. For a write, use a kind that
  `had_no_effect()` accepts only when nothing can have changed; every other kind makes the action `unknown`.
- **Logs** hold names of things, IDs and counts. Text people wrote is `Sensitive`; traced functions use
  `#[instrument(skip_all)]` (tested). Never log a cause's text.
- **Time**: ask `app.now()`. Store UTC milliseconds; keep a zone and local time for what repeats.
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
| `contract` | `dobby-app/tests/contract/` | `dobby_testkit::contract` on each fake and on each real client in front of a mock server |
| `e2e` | `tests/e2e/` | The real program against simulated services |
| `privacy` | `tests/privacy/` | Promises to people: a failure blocks every merge |
| `coverage` | `tests/coverage.json` | The least coverage, overall and for sensitive files. Raise a number, never lower it |

- Time is simulated: move `FakeClock`, or `DobbyProcess::set_time` for the real program. Don't sleep.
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

Without Rust on your computer, run them in Docker. The volumes keep the downloads and the build:

```sh
docker run --rm -v "$PWD:/src" -w /src \
  -v dobby-cargo:/usr/local/cargo/registry -v dobby-rustup:/usr/local/rustup -v dobby-target:/target \
  -e CARGO_TARGET_DIR=/target -e CARGO_BUILD_JOBS=2 \
  rust:1.100.0-slim-trixie cargo test --workspace
```

In Git Bash on Windows, put `MSYS_NO_PATHCONV=1` before it. To try the image:
`docker build -t dobby:local . && DOBBY_IMAGE=dobby:local docker compose up`.
