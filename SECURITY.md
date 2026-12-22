# Security Policy

## Supported versions

| Version | Supported          |
| ------- | ------------------ |
| 0.1.0   | :white_check_mark: |
| < 0.1.0 | :x:                |


## Reporting a vulnerability

Please report security issues privately so they can be fixed before
they become public.

The preferred channel is GitHub's private vulnerability reporting:
open the **Security** tab of the repository and choose
**Report a vulnerability**. This opens a private advisory that only
you and the maintainer can see.

If that option is not available, email
[angelo.orru@ao-squared.co.uk](mailto:angelo.orru@ao-squared.co.uk).

Include as much of the following as you can:

- the commit or version the issue was found in
- steps to reproduce the issue
- what you expected to happen and what happened instead
- a proof of concept or a patch, if you have one

### What to expect

- The project is maintained by one person in their spare time.
  There is no bug bounty program and no response SLA; handling is
  best effort, and you should normally hear back within a week.
- The report stays private while it is fixed. The fix ships on the
  default branch, and the reporter is credited in the release notes
  unless they ask not to be.
- For low impact issues, a public issue is fine and is often handled
  faster.

## Scope

In scope:

- anything in this repository: the sync engine (scans, the three-way
  reconciliation planner, the SQLite baseline, the executor), the
  wrapper around the official CLI (spawning, output parsing, error
  classification), the watcher and debouncer, the tray service
  (StatusNotifierItem over DBus, notifications, portal settings), the
  QML UI, settings and autostart handling

Out of scope:

- the official Proton Drive CLI and Proton's infrastructure: report
  those to Proton
- the Qt, cxx-qt, ksni, zbus and notify stacks: report those to their
  own projects
- issues that require physical access to the machine or an already
  compromised user account
- social engineering, and the security of the user's Proton account
  itself

## Security design

The app is a single-user desktop wrapper and keeps its attack surface
small:

- **No network endpoints, no telemetry.** Every remote operation is
  a spawn of the official Proton Drive CLI; the app itself opens no
  sockets to Proton. Authentication is entirely the CLI's business:
  the session lives in the system keyring (Secret Service) and is
  never written to app files.
- **No secrets in app files.** The config file stores only a CLI path
  override and the synced folder pair. State lives in the XDG state
  directory and holds no credentials.
- **The official CLI is the trust boundary.** The CLI is located on
  `PATH` or via an explicit user setting; its JSON output is schema
  validated before use, and its failures are classified by stderr.
- **Deletions are never permanent on the app's side.** Remote nodes
  are only ever moved to Proton trash. A remote-originated deletion
  removes the local copy only after a complete scan confirms it, and
  a locally modified file is never destroyed by a remote deletion.
  Initial syncs and account switches never delete anything.
- **Downloads are staged and moved into place atomically**; the local
  tree is only ever modified through the engine's own executor.
- **The main untrusted input is the synced folder itself.** The
  engine treats local filenames as hostile (path escaping is
  validated), and crafted names, symlinks, and unusual files are
  handled defensively. Reports about a crafted synced tree causing
  data loss or remote path confusion are treated as security issues.
- **The tray speaks DBus only**: a StatusNotifierItem registration and
  freedesktop notifications. Another local process can register a
  same-named item (cosmetic spoofing) but gains nothing beyond it.
- The single-instance lock and the keyring access follow the standard
  XDG/Secret Service mechanisms.

The threat model assumes the local user account is trustworthy: a
process running as the same user can already read every file the app
can.
