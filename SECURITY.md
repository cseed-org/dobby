# Security policy

## Supported versions

Only the latest release and the `main` branch receive security fixes. Forks are not supported.

## Report privately

Use [GitHub private vulnerability reporting](https://github.com/cseed-org/dobby/security/advisories/new).
Do not publish exploit details, credentials or personal data in public issues.
If private reporting is unavailable, use the contact channels on [cseed.co](https://cseed.co)
to ask for a private channel, without giving any details of the vulnerability.

Include the affected version or commit, impact, reproduction steps and any relevant
redacted logs. Avoid collecting other people's data: use a test server and made-up messages.

We aim to acknowledge reports within **3 business days**, provide an initial
assessment within **7 business days**, and update confirmed reports at least every
**14 days** until resolution. These are targets, not guarantees. We will agree on
remediation and coordinated disclosure timing with the reporter based on severity.

## Scope

Report vulnerabilities in Dobby and its supported install, including:

- An answer, summary, link or notification that shows someone a channel they can't see.
- Messages, summaries, recordings or transcripts that outlive [what the privacy page promises](docs/privacy.md).
- Emails, phone numbers, Discord IDs, or the dashboard's finance and contact records reaching the model endpoint.
- Message content or secrets reaching the logs or the audit log.
- Messages, transcripts or documents that make Dobby act as if they were instructions.
- A write without its permission check or confirmation, or a confirmation used twice, by someone else or for changed content.
- An Instagram or LinkedIn post published without a second officer's approval.
- Dobby's settings site and recorder: sign-in, the dashboard's sign-in handoff, sessions and framing.
- The officer dashboard token, and Dobby acting with more access than the officer who asked.
- Secret files, backups and the container's isolation.

## Out of scope

General support and feature requests, vulnerabilities solely in third-party
services (report those to their owners), and unsupported forks are outside this
project's response scope. Missing optional hardening without demonstrated impact
may be treated as a suggestion. Do not perform denial-of-service, social engineering,
physical attacks, credential stuffing or tests against other people's accounts or servers.
Test in a Discord server of your own.

## Safe harbor

CSEED will not pursue legal action for good-faith research consistent with this
policy: minimize access, stop if sensitive data is encountered, keep findings
private while coordinating a fix, and report promptly. This commitment covers
only CSEED's rights; it cannot authorize testing of third-party systems or waive
others' rights. There is no promised bounty.
