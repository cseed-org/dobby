# Contributing

Start with [Development](docs/development.md). Follow our [Code of Conduct](CODE_OF_CONDUCT.md). `AGENTS.md` in the
repository root has the code conventions, for people and coding agents alike.

## Branches and pull requests

- Until 1.0 is released, branch from `rewrite/rust` and open the pull request against it. After that, use `main`.
- Keep each branch to one change. Open an issue first for a substantial change in behavior.
- Say what the problem was, what happens now, and what you tested with real results.
- Use a Conventional Commit title, such as `feat: add catch-up for threads` or `fix: keep a snoozed reminder`. The title
  becomes the commit on `main` and decides the next version, and the `pr-title` check reads it. When you squash merge, keep
  it as the commit title.

## Checks

CI runs these on every pull request. Run the ones that fit your change first:

```sh
cargo fmt --all --check
cargo clippy --workspace --all-targets -- -D warnings
cargo nextest run --workspace
cargo test --workspace --doc
cargo deny check
```

After changing a Markdown file, check its links with [lychee](https://github.com/lycheeverse/lychee):

```sh
git ls-files -z '*.md' | xargs -0 lychee --offline --include-fragments
```

CI also scans for secrets, and builds and starts the image for amd64 and arm64.

## Rules that protect people

This repository is public, and Dobby handles private conversations.

- Use made-up names, emails, Discord IDs and messages in code, tests, commits, issues and screenshots.
- Never log message text, transcripts, tool arguments or secrets.
- If Dobby reads, stores or sends something new, change [Privacy](docs/privacy.md) in the same pull request.
- Every write goes through the permission check in code and, where the [architecture](docs/architecture.md#confirmations)
  asks for one, a confirmation.
- Never change a migration that is on a shared branch. Add the next numbered one.

## Releases

Maintainers: see [Releases](docs/development.md#releases). Contributions need no release credentials.
