# Icon attribution

The icons in this directory are copied unmodified from the official
[Proton Drive app for Windows](https://github.com/ProtonDriveApps/windows-drive)
repository, path `src/Proton.Drive.App.Windows/Resources/Icons/`:

- `Logo.png`: application logo (reserved for the `.desktop` launcher icon;
  the app itself does not embed it since cxx-qt-lib has no window-icon API
  and Wayland takes the icon from the launcher file)
- `notification/*.ico`: tray/menu-bar status icons (multi-size, 16-64 px)

The upstream repository states that its code **and data files** are licensed
under the terms of the GNU General Public License, version 3 or (at your
option) any later version, see the upstream
[README](https://github.com/ProtonDriveApps/windows-drive#license) and
[LICENSE.md](https://github.com/ProtonDriveApps/windows-drive/blob/main/LICENSE.md).

"Proton" and the Proton Drive logo are trademarks of Proton AG. These icons
are used here for an interoperable wrapper around the official Proton Drive
CLI; their inclusion grants no trademark rights.
