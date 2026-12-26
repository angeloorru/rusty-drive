# Rusty Drive

Sync client for your cloud storage, built in Rust with Qt 6: pick a
folder on your computer (e.g. `~/Drive`) and it becomes a **two-way synced
folder**: add, edit, rename, or delete files with Dolphin (or any file
manager) and the changes mirror to the cloud; changes from your other
devices appear in the folder. The app itself lives in the **system tray**,
showing the official status icons (synchronized / syncing /
error, warning, plus the inactive logo when signed out).

It is a wrapper around the official [command-line
client](https://proton.me/download/drive/cli/index.html): **all transfers, encryption,
and authentication are handled by the official client**. This app only adds the
sync engine, the tray indicator, and the GUI.

## Screenshots

![CLI view](resources/screenshots/cli-view.png)

![Sign-in view](resources/screenshots/sign-in.png)

![Exclusion view](resources/screenshots/exclusion.png)

![Main view](resources/screenshots/main.png)

![File Manager view](resources/screenshots/fm.png)

## Features

- **Two-way sync** of a local folder with any cloud folder (or the
  whole drive root, `/my-files`). Proton Docs and Sheets are cloud-only:
  they are never downloaded into the synced folder.
- **Tray indicator** with live status using the official tray
  icons: inactive / active (sign-in) / synchronized / synchronizing /
  warning (incomplete scan) / offline / error
- **Safe by design**:
  - the remote side is never permanently deleted by the app: mirrored
    deletions always move remote nodes to the cloud trash, and deletions you
    make locally go to the XDG trash
  - a remote deletion mirrors locally after one complete scan confirms it:
    the unmodified local copy is removed outright (the cloud trash is the
    recovery copy; restoring the node in the web UI re-syncs it back).
    Locally modified files keep the OS trash path instead
  - initial syncs and account switches never delete anything
  - a baseline database prevents echo loops (own uploads are not seen
    as remote changes)
  - editor swap and lock files (`.kate-swp`, `.swp`, `~lock` and friends)
    never sync, and never wake a sync pass: sync triggers on the actual
    save of the real file
- **Adaptive polling**: local file events trigger instant (debounced) passes;
  settled batches that only touched the remote flip straight back to synchronized; batches that wrote locally get one confirm pass ~2 s later; errors retry every 30 s, offline every 60 s; while idle the polling backs off from 10 s to 5 min, doubling after each clean pass and resetting on local events.
- **Selective sync**: in the folder-pair form, pick "Selective sync" to
  open a browser of your cloud tree and tick the folders or files that
  should never sync to this device; the form then shows a summary with a
  Manage button to change the selection. A checked folder excludes its
  whole subtree. Excluding never deletes or moves anything: existing
  local copies stay in place, frozen and untracked. Un-excluding resumes
  normal syncing, and deleting an excluded item locally is safe too:
  re-including it re-downloads the cloud copy instead of trashing it.
- **Start at login** (tray-only mode), single-instance lock, browser-based
  login (session stored in your system keyring by the CLI)
- **Account dashboard** in the sync window: signed-in account, plan,
  and cloud storage usage. Fetched read-only from Proton's user endpoint
  with the CLI's stored access token (never refreshes tokens itself, so
  it can never invalidate the CLI's session); refreshed on the tray
  menu's "Show window". See `docs/account-dashboard.md`.
- **Profile image** for the account, shown in the profile circle at the
  sync window's top-right corner: pick a PNG or JPEG (validated, up to
  10 MiB), stored locally as `~/.config/rusty-drive/avatar.png|jpg`.
  The popup behind the circle also hosts Start at login, the image
  picker, and Sign out.

See [PRIVACY.md](PRIVACY.md) for exactly what personal data the app
stores locally and transmits.

## Installing

The release workflow builds and publishes a signed pacman package, the signed pacman repository on GitHub Pages, and a Flatpak bundle on every `v*` tag; the sections below describe that release layout.

### Arch Linux

The planned release workflow will publish a signed pacman package on
every GitHub release. Install it directly:

```sh
curl -fsSL https://angeloorru.github.io/rusty-drive/signing-key.gpg | sudo pacman-key --add -
sudo pacman-key --lsign-key EFE8D2707C456EF83AA0D9999962C04BD2D034D9
sudo pacman -U rusty-drive-0.1.0-1-x86_64.pkg.tar.zst
```

Or add the signed repository to `/etc/pacman.conf` and install with
`pacman -S rusty-drive`:

```ini
[rusty-drive]
SigLevel = Required DatabaseRequired
Server = https://angeloorru.github.io/rusty-drive/x86_64/
```

### Flatpak

Each release will also ship a single-file Flatpak bundle:

```sh
flatpak install --user rusty-drive-v0.1.0.flatpak
```

The bundle deliberately does not ship the command-line client: install the official
CLI on the host (e.g. `~/.local/bin/proton-drive`, which must live under
your home directory), and the app runs it on the host via
`flatpak-spawn --host`, so the host keyring, cache and network are used.
Inside Flatpak, "Start at login" writes the autostart entry into the
sandbox and does not affect the host session, and sync folders must live
under `$HOME`.

### Official CLI

The CLI is never a package dependency: download it from the
[official download page](https://proton.me/download/drive/cli/index.html)
and see Proton's guide on
[how to use the CLI](https://proton.me/support/drive-cli). The app
records the CLI version it was tested against (`cli-tested.txt`) and
shows a notice in the window when the installed CLI differs, with a
link to the download page.

## Building

Dependencies (Arch/Arch based): `rust`, `qt6-base`, `qt6-declarative`,
`cmake`, and the official CLI binary on `PATH`
(`~/.local/bin/proton-drive`). Install the build tools with:

```sh
sudo pacman -S rust qt6-base qt6-declarative cmake
```

```sh
cargo build --release -p rusty-drive
# binary at target/release/rusty-drive
```

Run it locally from source:

```sh
cargo run --release -p rusty-drive
```

The app runs without a session DBus, but the tray icon needs a running
DBus session bus and an SNI-capable panel to be visible.

Run `proton-drive auth login` once (browser-based) or sign in from the
app's login screen.

Tests (offline, no account needed):

```sh
cargo test --workspace
```

Real-account integration tests (require the CLI and a session):

```sh
RD_REAL_CLI=1 cargo test -p rusty-drive-core --test real_cli -- --ignored --nocapture
RD_REAL_CLI=1 cargo test -p rusty-drive-sync --test real_engine -- --ignored --nocapture
```

## Files and directories the app creates

### By this app

| Path | What it is |
|---|---|
| `~/.config/rusty-drive/config.json` | App settings: CLI path override, local root, remote root, profile image path |
| `~/.config/rusty-drive/avatar.png` (or `.jpg`) | Profile image picked with "Add profile image" in the account popup |
| `~/.config/autostart/rusty-drive.desktop` | Only if "Start at login" is enabled in the account popup |
| `~/.local/state/rusty-drive/pairs/<hash>/state.db` | **Sync baseline** for one local⇄remote pair (the hash identifies the pair). Records what both sides looked like after the last verified operation: this is what prevents echo loops and makes deletes safe |
| `~/.local/state/rusty-drive/pairs/<hash>/staging/` | Transient download staging (files land here, then move into place atomically; emptied after each batch) |
| `~/.local/state/rusty-drive/pairs/<hash>/quarantine/` | Fallback trash, used only when the system (XDG) trash is unavailable |
| `~/.cache/rustydrive/rusty-drive/qmlcache/` | Qt QML disk cache (compiled QML; safe to delete) |
| `$XDG_RUNTIME_DIR/rusty-drive.lock` | Single-instance lock (advisory; auto-released when the app exits) |
| `~/.local/state/rusty-drivestaterc` | KDE file-dialog state ("recent folders"): written by KDE's platform plugin with its own naming quirk; harmless |

The **synced folder itself** contains none of the app's state: older
versions kept a `.pdw-tmp/` directory inside it, which is automatically
migrated to `~/.local/state/...` and removed on first run.

### From the official command-line client

| Path | What it is |
|---|---|
| `~/.local/bin/proton-drive` | The CLI binary (installed manually) |
| System keyring entry `ch.proton.drive/drive-sdk-cli` | Your account session (stored via libsecret; removed by `proton-drive auth logout`) |
| `~/.local/state/proton-drive-cli/` | CLI state |
| `~/.cache/proton-drive-cli/` | CLI cache |

## Complete uninstall

```sh
# 1. Quit the app: tray icon → right-click → Quit (or kill the process)

# 2. Remove the account session from your keyring:
proton-drive auth logout

# 3. Remove everything the app created (the profile image
#    ~/.config/rusty-drive/avatar.png|jpg is removed with this):
rm -rf ~/.config/rusty-drive \
       ~/.local/state/rusty-drive \
       ~/.cache/rustydrive
rm -f  ~/.config/autostart/rusty-drive.desktop \
       ~/.local/state/rusty-drivestaterc \
       ${XDG_RUNTIME_DIR:-/run/user/$(id -u)}/rusty-drive.lock

# 4. Remove the Dolphin overlay plugin and emblems (installed
#    system-wide; the pacman package removes them with -Rns):
sudo rm -f /usr/lib/qt6/plugins/kf6/overlayicon/proton_drive_overlay.so
sudo rm -f /usr/share/icons/hicolor/32x32/emblems/proton-drive-fm-*.png

# 5. Optional: remove the official CLI too:
rm -f  ~/.local/bin/proton-drive
rm -rf ~/.local/state/proton-drive-cli \
       ~/.cache/proton-drive-cli

# 6. Optional: if built from this repository, delete the repo directory.
```

Your **synced folder and its contents are your data**. It's never
removed by the app unless you delete the
folder yourself.

## Icons

The app logo and tray icons come from the official
[the official Windows app](https://github.com/ProtonDriveApps/windows-drive)
(GPL-3.0-or-later); see
[resources/icons/ATTRIBUTION.md](resources/icons/ATTRIBUTION.md).

## License

This project is licensed under the GNU General Public License,
version 3. See [LICENSE](LICENSE).
"Proton", "Proton Drive", and the Proton logo are trademarks of
Proton AG.

## How it works (crates)

- `crates/core`: typed wrapper around the official CLI: commands, JSON
  parsing, error classification, process-group management, login handling
- `crates/sync`: the sync engine: local/remote scans (parallel, retrying),
  a pure three-way reconciliation planner (baseline vs local vs remote),
  SQLite baseline store, and an executor with atomic applies
- `crates/app`: Qt GUI: login/setup/status views, the background service
  actor, and the tray indicator (a pure Rust StatusNotifierItem service
  over DBus: `ksni` for the tray icon and menu, freedesktop notifications
  for errors, and the settings portal for dark-panel icons)

See `docs/cli-surface.md` for the probed behavior of the official CLI.

## File manager integration (Dolphin)

Working: per-file sync status emblems in Dolphin at the corner of each
icon in the synced folder (Icons and Compact views), using the three
`resources/icons/file-manager` icons (synced / syncing / not-synced).
The mechanism is Dolphin's KF6 overlay icon plugin API
(`KOverlayIconPlugin`, plugin category `kf6/overlayicon`), the same one
the MEGA client uses for its Dolphin badges.

**Supported file managers:**

| File manager | Emblems |
|---|---|
| **Dolphin (KDE)** | **Yes, in the Icons and Compact views** (Details and Columns views never draw overlay icons, a Dolphin limitation) |
| Nautilus (GNOME) | No |
| Nemo, Caja | No |
| Thunar (XFCE) | No |
| Windows Explorer | No |
| macOS Finder | No |

Both parts are implemented: the DBus status interface in the app
(serves `io.github.angeloorru.rustydrive.FmStatus` with the current
global sync state; per-path status comes later) and the C++ Dolphin
plugin in `file-manager/`. See `file-manager/README.md` for the
design, the DBus contract, and build notes.

## FAQ

### Why does a Rust project use Qt (and is there C++ in the repo)?

The GUI is built on Qt 6 through
[cxx-qt](https://github.com/kdab/cxx-qt), which bridges Rust to Qt's C++
object system: the `#[qobject]` types in `crates/app/src/cxxqt_object.rs`
are compiled into C++ QObject subclasses by the build system. That
generated C++ lives only in `target/` and is never committed. The only
hand-written C++ in the repository is the optional Dolphin plugin in
`file-manager/` (see File manager integration above); the app itself
stays pure Rust.

The tray indicator is pure Rust: it speaks the StatusNotifierItem
protocol over DBus directly (`ksni`, which shares the project's zbus
dependency). Left click activates the window, right click serves a DBus
menu (Show window / Open synced folder / Sync now / Quit), the icon set
is decoded in Rust from the bundled `.ico` files (the dark Offline
variant follows the freedesktop color-scheme portal, cached and
refreshed off the UI thread, with a kdeglobals fallback), and sync
errors raise a standard freedesktop notification.

Two consequences to know:

- **The tray needs an SNI host**: KDE Plasma panels provide one natively,
  XFCE and Cinnamon do too; stock GNOME has no tray at all (install the
  AppIndicator extension, which is an SNI host). Legacy XEmbed-only
  panels are not supported. The window itself works anywhere Qt runs.
- **The window icon** (taskbar/task-switcher logo) is not set by the app:
  on Wayland it comes from the `.desktop` launcher file, which the
  packaging step will install with its `Icon=` key.

# Official CLI:

Probed on Arch, 2026-12-21, with the official binary.

```
Proton Drive CLI cli-drive@0.9.0+75612299
Proton Drive SDK js@0.22.2+75612299
```

Download: <https://proton.me/download/drive/cli/index.html> (binary URL pattern:
`https://proton.me/download/drive/cli/0.9.0/linux-x64/proton-drive`).

## Commands List (from `proton-drive help`)

```
auth login
auth logout
filesystem list [-t TYPE] path
filesystem info path
filesystem size path
filesystem create-folder parentPath name
filesystem upload [-f STRATEGY] [-d STRATEGY] [-t] localPath... parentPath
filesystem download [-f STRATEGY] [-d STRATEGY] path... localFolder
filesystem rename path newName
filesystem copy [-n NAME] sourcePath... targetParentPath
filesystem move sourcePath... targetParentPath
filesystem trash path...
filesystem restore path...
filesystem delete path...          # PERMANENT, wrapper must never call this
filesystem empty-trash             # PERMANENT, wrapper must never call this
sharing status path
sharing invite [-u USER...] [-r ROLE] [-m MESSAGE] [-n] path
sharing leave path
sharing remove [-e EMAIL...] [-a] path
sharing set-url [--role ROLE] [--password PASSWORD] [--expiration EXPIRATION] path
sharing remove-url path
invitation list | accept invitationUid | reject invitationUid
album list | create | update | delete | photos | add-photo | remove-photo
photo timeline [-d] | upload [-c STRATEGY] | download [-c STRATEGY]
takeout run [-i INCLUDE...] localFolder
```

Global flags: `-h|--help`, `-j|--json`, `-v|--verbose`.

Short unique prefixes are accepted (`fs up`, `s inv`).