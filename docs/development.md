# Development

> [!NOTE]
> The Rust code is being built on the `rewrite/rust` branch. Branch from it and open pull requests against it until 1.0 is
> released.

## Set up

You need [rustup](https://rustup.rs) and a C compiler, which SQLite needs. `rust-toolchain.toml` picks the Rust version. The
checks also use [cargo-nextest](https://nexte.st) and [cargo-deny](https://embarkstudios.github.io/cargo-deny/).

The commands are in [CONTRIBUTING.md](../CONTRIBUTING.md#checks). `AGENTS.md` in the repository root has the conventions and
shows how to add a feature.

Without Rust on your computer, run the checks in Docker: [AGENTS.md](../AGENTS.md#checks) has the command.

To try the program, build the image and start it. It needs no accounts yet:

```sh
docker build -t dobby:local .
DOBBY_IMAGE=dobby:local docker compose up
```

Tests run the same program against simulated services and a simulated clock, set in `dobby.toml`. `run` and `doctor` warn
when a simulated setting is on.

## Tests

- [AGENTS.md](../AGENTS.md#tests) lists the suites, one CI job each.
- Store tests use a real SQLite database.
- Discord, the model, the dashboard, the connections and the transcriber have in-memory fakes, so tests need no accounts
  and no network.
- `tests/evals/cases.json` has the behavior cases, the Python version's among them: what people write, which tools may and
  may not be used, and what the answer needs. In CI a script plays the model, which checks the cases and what must hold
  whatever a model says.
- The cases get the program's own tools, by name, description and schema, and the real meeting tools also read each request.
  What the Python version could do and Dobby can't yet is in `GAPS` in `tests/evals/tools.rs`. Its cases have to fail until it
  is built. Then the test asks you to take the gap off the list, which has to be empty for 1.0.
- [Testing](testing.md#try-the-real-model) says how to try the cases on the real model, or to talk to it in the terminal.

### Speech to text

`dobby-transcribe` has the speech libraries only with its feature `speech`. Everything else is tested with a made-up model,
`crates/dobby-transcribe/src/bin/pretend.rs`. For the real one you need Linux, a C++ compiler, 1.5 GB of free memory and about
1.2 GB of disk:

```sh
scripts/speech.sh /tmp/speech
export SHERPA_ONNX_ARCHIVE_DIR=/tmp/speech/libs DOBBY_SPEECH_MODEL=/tmp/speech/model
sudo prlimit --memlock=unlimited:unlimited --pid $$
cargo test -p dobby-transcribe --features speech --test speech
```

One of these tests needs `strace`. It prints what the real model asks the system for after loading: the list of what is allowed then
is `ALLOWED` in `crates/dobby-transcribe/src/wall.rs`. If an update needs more, the test names it.

To update sherpa-onnx, change its version and checksums in `Cargo.toml`, `Dockerfile` and `scripts/speech.sh`. Its
`cmake/onnxruntime-linux-aarch64-static.cmake` says which ONNX Runtime it has: the `Dockerfile` gets the notices of that version,
and `docs/third-party-licenses.txt` names it.

To try Dobby in Discord, use your own test server and a separate bot token, never the club's.

## Workflows

| Workflow | Runs on | What it does |
| --- | --- | --- |
| `ci.yml` | Pull requests, `main`, `rewrite/rust` | Format, lints, tests, dependencies, secrets, image |
| `pr-title.yml` | Pull requests | Requires a Conventional Commit title |
| `docs-links.yml` | Pull requests, `main` | Checks relative links and headings in the docs |
| `codeql.yml` | Pull requests to `main`, `main`, `rewrite/rust`, weekly | Code scanning of the Rust code and the workflows |
| `browser.yml` | Pull requests, `main` and `rewrite/rust`, when Dobby's page or its tests change | [Dobby's page in browsers](testing.md#dobbys-page-in-browsers) |
| `speech.yml` | Pull requests that change `tests/speech`, by hand | Tries the speed test for speech to text |
| `nightly.yml` | Every night, once it is on `main`, and by hand | Long random runs, and more random inputs. A failure opens an issue |
| `security.yml` | Weekly | New advisories, and secrets on any branch |
| `release-please.yml` | `main` | Keeps the release pull request up to date and makes the release |
| `release-image.yml` | A published release | Builds, publishes and signs the image |
| `test-image.yml` | A tag `test-<number>` | The same for a [test image](#test-images) |

Actions are pinned to full commit hashes. Dependabot proposes updates weekly, once a version has been out for seven days;
security updates don't wait. The tools that a workflow downloads (lychee, gitleaks, cargo-deny,
nextest, cargo-llvm-cov) are pinned by version and
checksum, and a person updates those.

## Releases

1. Every push to `main` updates one release pull request. Only `feat`, `fix`, `perf` and `deps` commits cause a release. A
   `feat` raises the middle number, a breaking change (`!`) the first, and the others the last.
2. A person reviews and squash merges it. That creates the `vX.Y.Z` tag and the GitHub Release.
3. `release-image.yml` waits for that commit's CI on `main`, then publishes `ghcr.io/cseed-org/dobby` for amd64 and arm64
   as `X.Y.Z`. The newest release also becomes `X.Y`, `X` and `latest`. A published version is never replaced.

The first release is 1.0.0. Only the `dobby` crate has a version: release-please writes it to `crates/dobby/Cargo.toml` and
`Cargo.lock`. That crate must say `version = "X.Y.Z"`, not `version.workspace = true`; the other crates stay at `0.0.0`.
It also writes the version to `compose.yaml`, `install.sh`, `README.md` and `docs/install.md`, so that an installation gets a fixed one.

To check where an image came from:

```sh
gh attestation verify oci://ghcr.io/cseed-org/dobby:X.Y.Z --repo cseed-org/dobby \
  --signer-workflow cseed-org/dobby/.github/workflows/release-image.yml \
  --source-ref refs/tags/vX.Y.Z
```

### Test images

To try a commit of `rewrite/rust` on a real machine before a release, give it the next free number. It has to be the last
commit of a push, because only that one has a CI run of its own.

**Before the first one,** this repository needs **Write** on the package: step 7 of [Set up releases](#set-up-releases). As
long as the package is private, a machine gets the image only with a login at `ghcr.io`, or as a file, as below.

```sh
git tag test-1 <commit>
git push origin test-1
```

`test-image.yml` waits for that commit's CI, then publishes and signs `ghcr.io/cseed-org/dobby:test-1` for amd64 and arm64. It
never moves `latest` or a version, and never replaces an image. To check one, use the command above with `test-image.yml` and
`refs/tags/test-1`.

The workflow also keeps the image for arm64 as a file for five days, and shows its SHA-256 in its summary. For a machine that
can't get it from GHCR, download that file, compare it, and load it on the machine:

```sh
gh run download <run> --repo cseed-org/dobby --name dobby-test-1-arm64
sha256sum dobby-test-1-arm64.tar.gz
docker load --input dobby-test-1-arm64.tar.gz
```

To run it, get the files of the same commit, because `./dobby` starts no image that was built from others:

```sh
git clone --depth 1 --branch test-1 https://github.com/cseed-org/dobby.git dobby
cd dobby
echo DOBBY_IMAGE=ghcr.io/cseed-org/dobby:test-1 >> .env
./dobby setup
./dobby start
```

**If the Python version of Dobby is on that machine,** do that only after [moving from
it](install.md#move-from-the-python-version): both are called `dobby` in Docker Compose. The test below can run beside it.

`sh install.sh` in that folder works too. `./dobby update` refuses there, so a test version never becomes another one by
itself. To leave it, take the line out of `.env`, and [check out a release](install.md#go-back-a-version).

Whether a machine can record a meeting, and how much that slows down another program on it, is measured by
`tests/pi/recording.sh`. It takes at most 25 minutes, stops when the other program gets slow, and removes everything
afterwards. Give it the whole address that it should ask for, with the path. It has to answer with 200:

```sh
sh tests/pi/recording.sh test-1 http://localhost:8080/health
```

It uses an image that is on the machine already, and leaves it there. With `--remove-image` at the end it removes that too.

### Set up releases

Do this once, **before 1.0 reaches `main`**. A repository admin does all steps except 2 and 3, which need an organization
owner. Until then `release-please.yml` fails and says what is missing.

1. In **Settings > Environments**, create `release`, or open it if it exists: GitHub
   creates it without protection when a workflow names it. Under **Deployment branches and tags**, allow only the branch `main`.
   Add no reviewers.
2. [Create a GitHub App](https://github.com/organizations/cseed-org/settings/apps/new) for this repository, for example
   `cseed-release-dobby`. Turn the webhook off. Give it **Contents** and **Pull requests**, both read and write.
3. Install the App on this repository only, and generate a private key.
4. Save the App's client ID and key in the environment. The first command asks for the client ID:

   ```sh
   gh secret set RELEASE_APP_CLIENT_ID --env release --repo cseed-org/dobby
   gh secret set RELEASE_APP_PRIVATE_KEY --env release --repo cseed-org/dobby < /path/to/private-key.pem
   ```

5. In **Settings > Rules > Rulesets**, make two tag rulesets for `v*`: one that blocks updating and deleting for everyone,
   and one that blocks creating, with this App on its bypass list. They matter for security: a release runs the workflow
   that is in its tag, so nobody else may create one.
6. In **Settings > General > Pull Requests**, allow only squash merging and set the default commit message to the pull
   request title. `pr-title` checks only that title, and the commit decides the version.
7. In the [`dobby` package's settings](https://github.com/orgs/cseed-org/packages/container/dobby/settings), make it
   **Public**, or a new machine can't download the image. Under **Manage Actions access**, give this repository **Write**.

The officer dashboard has its own App. Don't reuse its key here: a leak in one repository would reach the other.

## Switch-over to 1.0

A person does these in order. Delete this section afterwards.

1. **On the Pi, turn off the old update timer first**, then stop the Python bot: [the steps](install.md#move-from-the-python-version).
   The old setup would otherwise load the new image.
2. Finish [Set up releases](#set-up-releases).
3. In the repository settings, turn on private vulnerability reporting, Discussions, secret scanning with push protection,
   and Dependabot alerts and security updates. `SECURITY.md`, `SUPPORT.md` and the issue menu link to the first two. Turn
   the wiki off and delete merged branches automatically.
4. Allow only GitHub's own actions and `docker/setup-buildx-action@*`, `docker/login-action@*`, `docker/build-push-action@*`,
   `Swatinem/rust-cache@*`, `googleapis/release-please-action@*` and any others `ci.yml` uses. Require full commit hashes.
5. Add the labels in `.github/labels.yml`, and topics.
6. Protect `main`, for admins too: no force pushes or deletion, up-to-date branches, and these required checks: `pr-title`,
   `docs-links`, `CodeQL`, `CodeQL (rust)`, `CodeQL (actions)` and every job in `ci.yml`.
7. Tag the Python version `python-final`.
8. Remove the "in progress" notes and `rewrite/rust` from the docs, `CONTRIBUTING.md` and `codeql.yml`.
9. Merge `rewrite/rust` into `main` with a title that starts with `feat!:`. Then merge the release pull request.
