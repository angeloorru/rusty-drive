# Privacy

Rusty Drive is a local desktop application. It has no telemetry, no
analytics, and no third-party services. Everything it does happens
between your computer, the official Proton Drive command-line client,
and Proton's servers.

## What this app stores locally

| Path | What is in it |
|---|---|
| `~/.config/rusty-drive/config.json` | Sync settings: the local and remote folder paths, a CLI path override if you set one, your account cache (email, display name, plan, storage usage, last update time), and the profile image extension. Written owner-only (0600). |
| `~/.config/rusty-drive/avatar.png` or `.jpg` | The profile image you pick. Written owner-only (0600). |
| `~/.local/state/rusty-drive/pairs/<hash>/state.db` | The sync baseline: names, hashes, sizes, and timestamps of the files in your synced folder, plus the folder paths. It never contains file contents. |

The baseline exists for safety, not convenience: it is what lets the app
recognize its own uploads (preventing echo loops), confirm remote
deletions before removing local files, and never delete anything on
initial syncs or account switches. Names map local files to remote
files, and a hash plus size and timestamp is enough to detect changes,
so file contents are never needed or kept.
| `~/.local/state/rusty-drive/pairs/<hash>/staging/` | Transient copies of files while they are being downloaded or uploaded. Emptied after each batch. |
| `~/.local/state/rusty-drive/pairs/<hash>/quarantine/` | A fallback trash for locally deleted files, used only when the system trash is unavailable. |
| `~/.config/autostart/rusty-drive.desktop` | Created only if you enable Start at login. |
| `~/.cache/rustydrive/`, the runtime lock file, and the KDE file-dialog state file | Caches and bookkeeping only. |

Older versions wrote `config.json` with default permissions. If you
upgraded from one of them, run
`chmod 600 ~/.config/rusty-drive/config.json` once; new saves are
owner-only.

## What the official CLI stores

All authentication, encryption, and transfers are handled by the
official Proton Drive command-line client, which stores its own state:

- `~/.local/state/proton-drive-cli/` and `~/.cache/proton-drive-cli/`
- the account session in your OS keyring under
  `ch.proton.drive/drive-sdk-cli`, protected by the keyring.

This app never reads the session to copy or store it anywhere else.

## What is transmitted

- One read-only request over HTTPS to Proton's user endpoint
  (`https://drive.proton.me/api`) to fetch your account name, plan, and
  storage usage, using the CLI's stored access token. This app never
  refreshes that token itself, so it can never invalidate the CLI's
  session.
- All file transfers, encryption, and authentication go through the
  official CLI, exactly as if you used it directly.
- The sign-in and download pages open in your browser only when you
  click those links.
- File and folder pickers use the local freedesktop portal.

Nothing is sent to anyone other than Proton, and nothing is sent
automatically in the background except the CLI's own sync traffic.

## What is never stored or sent

- Your password: the app never sees it. Sign-in happens in the browser
  through the CLI.
- Your account session: it lives in the OS keyring, handled by the CLI.
- The contents of your synced files: the app's metadata stores names
  and hashes, not contents, outside the transient staging area.

## Deleting everything

See the complete uninstall steps in the README. Removing
`~/.config/rusty-drive` and `~/.local/state/rusty-drive` deletes
everything this app stored.
