# Development

> [!NOTE]
> The Rust code is being built on the `rewrite/rust` branch. Branch from it and open pull requests against it until 1.0 is
> released.

## Set up

You need [rustup](https://rustup.rs) and a C compiler, which SQLite needs. `rust-toolchain.toml` picks the Rust version. The
checks also use [cargo-nextest](https://nexte.st) and [cargo-deny](https://embarkstudios.github.io/cargo-deny/).

The commands are in [CONTRIBUTING.md](../CONTRIBUTING.md#checks). `AGENTS.md` in the repository root has the conventions and
shows how to add a feature.

**To fill in** (foundation stage): how to build in Docker, and how to run Dobby locally against the fakes.

## Tests

- Store tests use a real SQLite database.
- Discord, the model, the dashboard, the connections and the transcriber have in-memory fakes, so tests need no accounts
  and no network.
- The Python version's behavior cases are carried over as evals: requests, with the tools that must and must not be used.
  Until then, [read them here](https://github.com/cseed-org/dobby/blob/cfb123fe7808bc71cc5411240d3e486dafb353e9/scripts/eval_cases.py).
- Evals run against a real model, so their results vary. Run a failed case again before you call it a regression.

To try Dobby in Discord, use your own test server and a separate bot token, never the club's.

## Workflows

| Workflow | Runs on | What it does |
| --- | --- | --- |
| `ci.yml` | Pull requests, `main`, `rewrite/rust` | Format, lints, tests, dependencies, secrets, image |
| `pr-title.yml` | Pull requests | Requires a Conventional Commit title |
| `docs-links.yml` | Pull requests, `main` | Checks relative links and headings in the docs |
| `codeql.yml` | Pull requests to `main`, `main`, `rewrite/rust`, weekly | Code scanning of the Rust code and the workflows |
| `security.yml` | Weekly | New advisories, and secrets on any branch |
| `release-please.yml` | `main` | Keeps the release pull request up to date and makes the release |
| `release-image.yml` | A published release | Builds, publishes and signs the image |

Actions are pinned to full commit hashes. Dependabot proposes updates weekly, once a version has been out for seven days;
security updates don't wait. The tools that a workflow downloads (lychee, gitleaks, cargo-deny) are pinned by version and
checksum, and a person updates those.

## Releases

1. Every push to `main` updates one release pull request. Only `feat`, `fix`, `perf` and `deps` commits cause a release. A
   `feat` raises the middle number, a breaking change (`!`) the first, and the others the last.
2. A person reviews and squash merges it. That creates the `vX.Y.Z` tag and the GitHub Release.
3. `release-image.yml` waits for that commit's CI on `main`, then publishes `ghcr.io/cseed-org/dobby` for amd64 and arm64
   as `X.Y.Z`. The newest release also becomes `X.Y`, `X` and `latest`. A published version is never replaced.

The first release is 1.0.0. Only the `dobby` crate has a version: release-please writes it to `crates/dobby/Cargo.toml` and
`Cargo.lock`. That crate must say `version = "X.Y.Z"`, not `version.workspace = true`; the other crates stay at `0.0.0`.

To check where an image came from:

```sh
gh attestation verify oci://ghcr.io/cseed-org/dobby:X.Y.Z --repo cseed-org/dobby \
  --signer-workflow cseed-org/dobby/.github/workflows/release-image.yml
```

### Set up releases

Repository admins do this once. Until then `release-please.yml` fails and says what is missing.

1. In **Settings > Environments**, create `release`. Under **Deployment branches and tags**, allow only the branch `main`.
   Add no reviewers.
2. [Create a GitHub App](https://github.com/organizations/cseed-org/settings/apps/new) for this repository, for example
   `cseed-release-dobby`. Turn the webhook off. Give it **Contents** and **Pull requests**, both read and write.
3. Install the App on this repository only, and generate a private key.
4. Save both values in the environment. The first command asks for the App ID:

   ```sh
   gh secret set RELEASE_APP_ID --env release --repo cseed-org/dobby
   gh secret set RELEASE_APP_PRIVATE_KEY --env release --repo cseed-org/dobby < /path/to/private-key.pem
   ```

5. In **Settings > Rules > Rulesets**, make two tag rulesets for `v*`: one that blocks updating and deleting for everyone,
   and one that blocks creating, with this App on its bypass list.

The officer dashboard has its own App. Don't reuse its key here: a leak in one repository would reach the other.
