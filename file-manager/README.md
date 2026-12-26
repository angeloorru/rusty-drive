# File manager integration

Status emblems in the OS file manager for the synced folder: each file
and folder gets a small overlay icon at the corner of its icon showing
the sync state. Dolphin draws the first overlay at the bottom-left
(its fixed corner order is bottom-left, top-right, bottom-right).

**Supported: Dolphin only.** The badges render in Dolphin's **Icons
and Compact views**. Dolphin's Details and Columns views never draw
overlay icons at all (a Dolphin limitation). No other file manager is supported: Nautilus, Nemo,
Caja, Thunar, Windows Explorer, and macOS Finder would each need
their own small frontend against the same DBus service, and are out
of scope for now.

## Architecture

Two pieces, split across the two halves of the repository:

1. **Status source (Rust, in the app)**: the sync engine already tracks
   per-path state for the GUI. The app exposes it on the session bus
   with a small DBus interface, so out-of-process plugins can ask "what
   is the sync state of this path".
2. **File manager plugin (C++, this directory)**: a Dolphin overlay
   icon plugin that keeps a path to state cache fed by the DBus
   interface and returns the matching emblem per item. Dolphin draws it
   at the bottom-right of the icon.

```
                    sync engine (crates/sync)
                            |
                            v
         app DBus service (io.github.angeloorru.rusty-drive)
                            ^
                            | DBus
                 Dolphin plugin (this directory)
                            |
                            v
               emblem at the corner of the icon
```

## Status vocabulary

Three states, matching `resources/icons/file-manager/`:

| FM state | Meaning |
|---|---|
| `synced` | In sync with the cloud |
| `syncing` | Download or upload in flight, or pending |
| `not-synced` | Error, conflict, offline, or otherwise not in sync |

Folders roll up: not-synced if any descendant is not-synced, syncing if
any descendant is syncing, otherwise synced.

## Dolphin: how the overlay works

Dolphin supports custom overlay icons through KIO's
`KOverlayIconPlugin` (header
`/usr/include/KF6/KIOCore/koverlayiconplugin.h`, from the `kio`
package).
Verified against the KF6 installed on the dev machine with Dolphin
26.12.

The plugin implements one method:

```cpp
virtual QStringList getOverlays(const QUrl &item) = 0;
```

It returns the icon names to draw at the corner of the file icon.
This is called on Dolphin's main thread and must not block. The
pattern recommended by the API docs is a cache: return the cached
state; if it is not cached yet, return an empty list and emit
`overlaysChanged(url, overlays)` once the state arrives. The cache is
kept warm with the app's DBus `StatusChanged` signal.

Two facts learned the hard way (all verified against Dolphin 26.12):

- Dolphin instantiates these plugins with a plain `QPluginLoader` and
  `qobject_cast<KOverlayIconPlugin *>`, so the class must use
  `Q_PLUGIN_METADATA(IID ...)` directly; a KPluginFactory wrapper
  (K_PLUGIN_CLASS_WITH_JSON) loads but is never instantiated.
- Overlays render only in the Icons and Compact views; Details and
  Columns views ignore the role entirely.

Registration and install:

- `kcoreaddons_add_plugin(... INSTALL_NAMESPACE "kf6/overlayicon")`
  (example in the header docs), linked against `KF6::KIOCore`.
- The plugin must land in the system Qt plugin dir,
  `/usr/lib/qt6/plugins/kf6/overlayicon/`. Dolphin discovers plugins through
  `KPluginMetaData::findPlugins("kf6/overlayicon")`, which only
  searches Qt's library paths; on this system those are
  `/usr/lib/qt6/plugins` plus the app dir, so a user-dir install
  under `~/.local/lib/qt6/plugins` is never picked up (verified
  against KF6 6.33). The pacman package installs the plugin there.
- The emblems are ordinary icon theme lookups, so the user icon dir
  works: `~/.local/share/icons/hicolor/32x32/emblems/`.

Overlay icons are looked up by name in the icon theme, so the three
`resources/icons/file-manager/proton-drive-fm-*.png` files (32x32) are
installed as hicolor emblems:
`/usr/share/icons/hicolor/32x32/emblems/` (a 64x64 set can be added
later). They must be system icons: Qt resolves a theme only through
its `index.theme`, so emblems under `~/.local/share/icons/hicolor`
(no `index.theme` there) are ignored. Icon name per state:

| FM state | Icon |
|---|---|
| synced | `proton-drive-fm-synced` |
| syncing | `proton-drive-fm-syncing` |
| not-synced | `proton-drive-fm-not-synced` |

Paths outside any sync root get no overlay. If the app is not running,
the DBus service is absent and no overlays show (the plugin returns an
empty list; it can also watch `org.freedesktop.DBus.NameOwnerChanged`
to repopulate the cache when the app starts).

## DBus interface

Implemented in `crates/app/src/service/fm.rs` (pure Rust; zbus was
already a workspace dependency). Well-known name:
`io.github.angeloorru.rusty-drive` (the app's desktop id; only owned
while the app runs, which is how the plugin knows the app is alive).

Interface `io.github.angeloorru.rustydrive.FmStatus` on path
`/FmStatus`:

- `as SyncRoots()`: absolute paths of all sync roots (today: the
  single pair's local root, or empty).
- `a{ss} StatusForPaths(as paths)`: state string per requested
  absolute path (`synced` / `syncing` / `not-synced`); paths outside
  every sync root are omitted (the plugin then shows no overlay).
- signal `StatusChanged(s path, s state)`: emitted when the global
  state or the pair changes, with `path` = the sync root. An empty
  `state` means the path lost its overlay (pair removed or signed
  out). The plugin should re-query what it currently displays.

Without a session bus the service stays disabled and the app runs
normally. Tests: `crates/app/tests/fm.rs` (model logic always; the
full session-bus round trip behind `RD_SESSION_BUS=1`).

### State mapping (phase 1)

The engine tracks one global sync state, so every path under the root
currently shares it. Per-path status is the next step; the interface
already answers per path, so finer granularity will not change the
contract.

| App status | FM state |
|---|---|
| Running, settled | synced |
| Running, not settled | syncing |
| Syncing (pass in flight) | syncing |
| Offline | syncing |
| Error / Warning | not-synced |
| Paused (user or engine) | synced |
| Unconfigured / signed out | no overlays |

## Plugin structure

Implemented: `src/proton_drive_overlay.{h,cpp}` (one
`KOverlayIconPlugin` subclass), `src/proton_drive_overlay.json`
(embedded KPlugin metadata), and `CMakeLists.txt` (ECM,
`kcoreaddons_add_plugin(... INSTALL_NAMESPACE "kf6/overlayicon")`,
links `KF6::KIOCore` and Qt6 DBus), plus install rules for the three
PNGs into hicolor `emblems/`.

Build dependencies: `cmake`, `extra-cmake-modules`, `qt6-base`,
`kcoreaddons`, `kio`. Independent of the Rust workspace: cargo does
not build this directory.

Since `getOverlays` must not block, all DBus traffic is asynchronous:
a miss starts one refresh pass (SyncRoots + StatusForPaths) and
returns nothing; the reply emits `overlaysChanged` for everything seen
meanwhile. The app's `StatusChanged` signal and a service watcher
re-sync the cache when the state or the app changes. No worker thread
is needed.

## Building and installing

```sh
# From the repository root:
cmake -S file-manager -B file-manager/build -DCMAKE_BUILD_TYPE=Release -DCMAKE_INSTALL_PREFIX=/usr
cmake --build file-manager/build

# Tests: state to icon mapping, root prefix logic, and a full DBus
# round trip against a mock service on a private session bus (the
# round trip skips itself when dbus-daemon is not installed):
ctest --test-dir file-manager/build --output-on-failure

sudo cmake --install file-manager/build
```

That installs the plugin to
`/usr/lib/qt6/plugins/kf6/overlayicon/` and the emblems to
`/usr/share/icons/hicolor/32x32/emblems/`. Restart Dolphin afterwards
(new plugins load only at startup). The pacman package performs the
same install.

A user-prefix install (`~/.local`) cannot work for the plugin, because
Dolphin only scans the system Qt plugin paths, and the emblems need
the system hicolor theme too (see above). To uninstall, remove the
plugin `.so` and the three `proton-drive-fm-*.png` emblems (or let
pacman remove them with the package).

## Status and scope

Both halves are implemented and working: the DBus status service
(`crates/app/src/service/fm.rs`, phase 1: global state) and the
Dolphin plugin in this directory. Next: per-path status in the sync
engine. Nautilus, Nemo, Caja, Thunar, Windows, and macOS are out of
scope for now and would each get their own plugin in this directory.
