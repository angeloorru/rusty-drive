# Proton Drive for Linux

Sync client for Proton Drive, built in Rust with Qt 6: pick a
folder on your computer (e.g. `~/Drive`) and it becomes a **two-way synced
folder**:add, edit, rename, or delete files with Dolphin (or any file
manager) and the changes mirror to Proton Drive; changes from your other
devices appear in the folder. The app itself lives in the **system tray**,
showing the official Proton Drive status icons (synchronized / syncing /
error, warning, plus the inactive logo when signed out).

It is a wrapper around the official [Proton Drive
CLI](https://proton.me/download/drive/cli): **all transfers, encryption,
and authentication are handled by the official client**. This app only adds the
sync engine, the tray indicator, and the GUI.

## Features

- **Two-way sync** of a local folder with any Proton Drive folder (or the
  whole drive root, `/my-files`)
- **Tray indicator** with live status using the official Proton Drive tray
  icons: inactive / active (sign-in) / synchronized / synchronizing /
  warning (incomplete scan) / offline / error
- **Safe by design**:
  - the remote side is never permanently deleted by the app: mirrored
    deletions always move remote nodes to Proton trash, and deletions you
    make locally go to the XDG trash
  - a remote deletion mirrors locally after one complete scan confirms it:
    the unmodified local copy is removed outright (Proton trash is the
    recovery copy; restoring the node in the web UI re-syncs it back).
    Locally modified files keep the OS trash path instead
  - initial syncs and account switches never delete anything
  - a baseline database prevents echo loops (our own uploads are not seen
    as remote changes)
- **Adaptive polling**: local file events trigger instant (debounced) passes;
  settled batches that only touched the remote flip straight back to synchronized; batches that wrote locally get one confirm pass ~2 s later; errors retry every 30 s, offline every 60 s; the settled state re-scans the remote every 5 s (near-realtime remote-change detection).
- **Start at login** (tray-only mode), single-instance lock, browser-based
  login (session stored in your system keyring by the CLI)

## Building

Dependencies (Arch/Arch based): `rust`, `qt6-base`, `qt6-declarative`,
`cmake`, and the official CLI binary on `PATH`
(`~/.local/bin/proton-drive`).

```sh
cargo build --release -p proton-drive-gui
# binary at target/release/proton-drive-gui
```

Run `proton-drive auth login` once (browser-based) or sign in from the
app's login screen.

Tests (offline, no account needed):

```sh
cargo test --workspace
```

Real-account integration tests (require the CLI and a session):

```sh
PDW_REAL_CLI=1 cargo test -p proton-drive-core --test real_cli -- --ignored --nocapture
PDW_REAL_CLI=1 cargo test -p proton-drive-sync --test real_engine -- --ignored --nocapture
```

## Files and directories the app creates

### By this app

| Path | What it is |
|---|---|
| `~/.config/proton-drive-gui/config.json` | App settings: CLI path override, local root, remote root, conflict policy |
| `~/.config/autostart/proton-drive-gui.desktop` | Only if "Start at login" is enabled in the status view |
| `~/.local/state/proton-drive-gui/pairs/<hash>/state.db` | **Sync baseline** for one local⇄remote pair (the hash identifies the pair). Records what both sides looked like after the last verified operation: this is what prevents echo loops and makes deletes safe |
| `~/.local/state/proton-drive-gui/pairs/<hash>/staging/` | Transient download staging (files land here, then move into place atomically; emptied after each batch) |
| `~/.local/state/proton-drive-gui/pairs/<hash>/quarantine/` | Fallback trash, used only when the system (XDG) trash is unavailable |
| `~/.cache/proton-drive-gui/` | Qt QML disk cache (compiled QML; safe to delete) |
| `$XDG_RUNTIME_DIR/proton-drive-gui.lock` | Single-instance lock (advisory; auto-released when the app exits) |
| `~/.local/state/proton-drive-guistaterc` | KDE file-dialog state ("recent folders"): written by KDE's platform plugin with its own naming quirk; harmless |

The **synced folder itself** contains none of the app's state: older
versions kept a `.pdw-tmp/` directory inside it, which is automatically
migrated to `~/.local/state/...` and removed on first run.

### From the official Proton Drive CLI

| Path | What it is |
|---|---|
| `~/.local/bin/proton-drive` | The CLI binary (installed manually) |
| System keyring entry `ch.proton.drive/drive-sdk-cli` | Your Proton session (stored via libsecret; removed by `proton-drive auth logout`) |
| `~/.local/state/proton-drive-cli/` | CLI state |
| `~/.cache/proton-drive-cli/` | CLI cache |

## Complete uninstall (nothing left)

```sh
# 1. Quit the app: tray icon → right-click → Quit (or kill the process)

# 2. Remove the Proton session from your keyring:
proton-drive auth logout

# 3. Remove everything the app created:
rm -rf ~/.config/proton-drive-gui \
       ~/.local/state/proton-drive-gui \
       ~/.cache/proton-drive-gui
rm -f  ~/.config/autostart/proton-drive-gui.desktop \
       ~/.local/state/proton-drive-guistaterc \
       ${XDG_RUNTIME_DIR:-/run/user/$(id -u)}/proton-drive-gui.lock

# 4. Optional: remove the official CLI too:
rm -f  ~/.local/bin/proton-drive
rm -rf ~/.local/state/proton-drive-cli \
       ~/.cache/proton-drive-cli

# 5. Optional: if built from this repository, delete the repo directory.
```

Your **synced folder and its contents are your data**. It's never
removed by the app unless you delete the
folder yourself.

## Icons

The app logo and tray icons come from the official
[Proton Drive Windows app](https://github.com/ProtonDriveApps/windows-drive)
(GPL-3.0-or-later); see
[resources/icons/ATTRIBUTION.md](resources/icons/ATTRIBUTION.md).

## License

This project is licensed under the GNU General Public License,
version 3 or (at your option) any later version. See [LICENSE](LICENSE).
"Proton", "Proton Drive", and the Proton logo are trademarks of
Proton AG.

## How it works (crates)

- `crates/core`: typed wrapper around the official CLI: commands, JSON
  parsing, error classification, process-group management, login handling
- `crates/sync`: the sync engine: local/remote scans (parallel, retrying),
  a pure three-way reconciliation planner (baseline vs local vs remote),
  SQLite baseline store, and an executor with atomic applies
- `crates/app`: Qt GUI: login/setup/status views, the background service
  actor, and the tray indicator (a small C++ bridge for
  `QSystemTrayIcon`/`QApplication`, since cxx-qt-lib has no widget support)

See `docs/cli-surface.md` for the probed behavior of the official CLI.
