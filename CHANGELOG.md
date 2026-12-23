# Changelog

All notable changes to ZYFT are documented here.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and ZYFT uses [Semantic Versioning](https://semver.org/spec/v2.0.0.html).
While the version is 0.x, minor releases may change behavior or config keys.

## [Unreleased]

## [0.5.2] - 2026-12-23

### Changed

- Expanded sidebar: the space left of the icons is the same as the one
  between an icon and its name.

## [0.5.1] - 2026-12-23

### Changed

- Very big folders are much lighter: 50,000 files take about half the memory
  in the icon view and a quarter of the work to open, refresh or go back to.
- Less work to open and scroll normal folders in the icon view.

### Fixed

- No green outline around the view or the sidebar while dragging files:
  only the folder or place under the pointer is marked, in the theme's
  accent.
- Right and Left expand and collapse the folder at the cursor in the list view
  again.

## [0.5.0] - 2026-12-23

### Added

- New look for files and folders ("Prism"): flat, simple shapes drawn by
  ZYFT in the theme's colors instead of enlarged line icons:
  - Folders show a sheet of what is in them, carry a sign when special
    (Documents, Music, a git repository...), and open under the pointer or
    a dragged file to show up to three pictures or kinds of file.
  - Code and text files show the shape of their own first lines, with the
    extension below.
  - Music is a record in its sleeve, with the album cover if it has one;
    videos are frames with a play sign, archives zipped boxes, ISO files discs. They
    move under the pointer in the icon view.
  - Small flat versions of the same icons in the list and in Disk Stats.
- `icons = "line"` in the config brings the line icons back.

### Changed

- Icons are a little bigger at most zoom levels of both views.

## [0.4.0] - 2026-12-22

### Added

- Files on the clipboard are drawn faded, with a small sign next to the
  name (or on the icon in the icon view): scissors when cut (Ctrl+X), two
  sheets when copied (Ctrl+C), until they are pasted (copied files can
  still be pasted again) or something else is copied. Files cut or copied
  in another file manager show the same way.

### Fixed

- Recent shows new files: besides the files apps put on the desktop's
  recently-used list, it now has the files added or changed in the last 30
  days in Downloads, Desktop, Documents, Pictures, Videos, Music (and one
  level of subfolders) and on top of your home folder, so downloads,
  screenshots and screen recordings show up. Newest first, with a Location
  column; it updates while shown, and searching in it searches its files.
  It no longer needs gvfs.
- Text fields (search bar, path bar, rename) get their editing keys: Ctrl+V
  pastes text into the search bar instead of pasting files into the folder,
  and Ctrl+C, Ctrl+X, Ctrl+A, Ctrl+Z, Ctrl+Shift+Z and Ctrl+Y edit the text.
  Delete in the search or path bar no longer moves the selected files to
  the Trash.

## [0.3.1] - 2026-12-11

### Fixed

- Dragging a file or folder no longer starts a selection box as well: the
  box only starts from empty space, and a drag that starts on an item
  (any column of its row, or anywhere on its tile) drags the item.
- In the icon view, empty space below or beside the icons no longer counts
  as the first icon: dropping files there puts them in the folder shown
  (not into the first folder), right click shows the folder's menu, and
  middle click does nothing.

## [0.3.0] - 2026-12-08

### Added

- Disk Stats panel (the pie chart button next to Search, or Ctrl+Shift+D): a
  ring of how full the current drive is, the folder's total size, kinds of
  files and biggest items (counted in the background, shown as it goes),
  and every mounted drive. Click an item or drive to go to it.

### Changed

- Properties (Ctrl+I) opens in the same right-side panel instead of a
  window, and follows the selection while open. Ctrl+I again closes it.

### Fixed

- Properties of a small folder no longer stays on "Counting…".
- Header buttons' hover and selected highlight is a true circle (it was
  taller than wide).

## [0.2.2] - 2026-12-08

### Added

- Row spacing: ☰ > Row Spacing > Compact or Comfortable (the new default,
  roomier rows). Saved as `density`; every window follows at once.
- Empty states: an empty folder, empty Trash, Starred or Recent with nothing
  in it, and a search with no results say so in the middle of the view,
  with a hint.
- While files are dragged over the view, the folder they would land in is
  outlined and a label says what the drop does ("Move to Projects", "Copy
  here").
- Short animations: the list fades in when a folder opens, menus fade in,
  and the sidebar slides when it collapses or expands. They take 100-180
  ms, never delay anything, and follow GTK's animation setting.

## [0.2.1] - 2026-12-08

### Changed

- The right-click menu is shorter and has icons. On files, Cut, Copy,
  Rename and Move to Trash are a row of icon buttons at the top. Below them
  are the everyday items, each shown only when it applies (Open in New Tab,
  Open With…, Star, Compress…, Extract Here, Copy Path, Properties), and
  the rest is under More. The folder and Trash menus have icons too.

### Removed

- Open in the right-click menu: double click or Enter opens.

## [0.2.0] - 2026-12-06

### Added

- A colored background instead of near-black: one solid color, the theme's
  background tinted with its accent made vivid (same hue, more saturation),
  so muted themes get color too. It follows theme changes live. The faint
  accent glow in the corner is gone.
- Built-in sidebar places (Recent, Starred, Home, the standard folders,
  Computer, Network, Trash) can be removed with Remove from Sidebar in their
  right-click menu and brought back with Add Back to Sidebar (also on the
  Collapse row). Saved as `sidebar_hidden`, the same in every window.
- The sidebar collapses to its icons with "Collapse" above Trash (or F9).
  Collapsed, the names show as tooltips, the current place is its icon in
  the accent color and a hovered one a darker shade of it, without
  backgrounds. The state is the same in every
  window and saved (`sidebar_collapsed`); dragging a collapsed sidebar wider
  expands it.

### Changed

- Trash is pinned at the bottom of the sidebar.
- The sidebar is narrower (156 px by default). The current place is an
  accent-tinted background without the accent edge on its left, and it and
  the hovered place are tinted across the sidebar's full width.
- The status bar (item count, composition bar, selection) sits under the
  file view, next to the sidebar, which now runs the full window height.

### Fixed

- File names were black with a dark Omarchy theme when the system color
  scheme is light (GTK 4.16+ colors views through its own variables).

## [0.1.2] - 2026-12-06

### Added

- `scripts/bench_vs_nautilus.sh`: compares ZYFT's RAM and CPU with
  Nautilus', each in its own headless session.
- A new app icon that follows the Omarchy theme: on Omarchy, `make install`
  adds it to the papercraft and arcade icon sets, so the dock and app
  launcher draw it in the current theme's colors and redraw it on every
  theme switch. Other systems get the plain icon.

### Changed

- The README's performance numbers are now relative to Nautilus, so they
  hold on any machine, instead of timings from the development machine.
- The window's see-through background follows Omarchy's window
  transparency, live: solid under Opaque, as see-through as Nautilus under
  Transparent (the default), and faded by Hyprland like every window under
  Glassy. It used to be a fixed 80%.
- The icon is one SVG instead of eight PNG sizes; `make install` removes
  the old PNGs.

### Fixed

- The daemon no longer leaks every window it closes. A closed window, its
  folder listing, thumbnails and views were never freed (about 11 MB each
  with a folder of photos), so `zyft --daemon` kept growing. Closing a
  window or tab now frees it, and the daemon gives the memory back to the
  system: it stays flat however many windows are opened and closed.

## [0.1.1] - 2026-12-06

### Fixed

- Undo after pasting with Replace now also brings back the item that was
  replaced (it was left in the Trash). Redo replaces it again.
- Saving settings or starred files no longer turns a symlinked
  `config.toml` (e.g. from a dotfiles repository) into a plain file; the
  file the link points to is updated.
- `zyft some/file.txt` opens the file's folder with the file selected,
  instead of a window saying "Not a directory".
- A `start_dir` that does not exist falls back to the home folder instead
  of opening an error window.
- Compress works for files whose names start with `@` (bsdtar read them as
  "include this archive").
- A config file with an invalid byte is still read; before, every setting
  was ignored.

### Changed

- `zyft A B` opens a window for each path (before: only the last), and
  `--` ends the options (`zyft -- -folder`).
- The desktop file passes URIs (`%U`), so `sftp://`, `smb://` and other
  network locations handed over by other apps open in ZYFT.

## [0.1.0] - 2026-12-06

First public release.

### Added

- Breadcrumb path bar, places sidebar (Recent, Starred, XDG folders, Trash,
  GTK bookmarks, drives with eject, Network), history navigation.
- List view with sortable and optional columns, expandable folders, and an
  icon view with thumbnails; five zoom steps.
- Tabs, multiple windows and split view (F3).
- Copy, cut, paste, drag and drop, rename and batch rename, new folder, new
  document from `~/Templates`, symlinks; conflict dialog with Replace / Skip /
  Keep Both; several operations at once with progress and Cancel.
- Trash with restore, delete permanently and empty; undo / redo for every
  file operation, shared by all windows.
- Recursive search with date, kind and content filters; type to find;
  select by pattern.
- Quick preview (Space), properties with live folder size and permissions.
- Compress and extract (zip, tar.*, 7z) through bsdtar, including
  password-protected zip archives.
- Network locations (sftp, smb, ftp, dav, nfs) through GVfs.
- Context menu extras: Open With, Open Terminal Here, Set as Wallpaper,
  Mount Disk Image, Open as Administrator, Nautilus-compatible scripts.
- Prism look: live Omarchy theme colors, glass window, colored line icons,
  folder composition bar.
- Resident daemon (`zyft --daemon`) for instant windows; `--version`.

[Unreleased]: https://github.com/BoRedo-64/ZYFT/compare/v0.5.2...HEAD
[0.5.2]: https://github.com/BoRedo-64/ZYFT/compare/v0.5.1...v0.5.2
[0.5.1]: https://github.com/BoRedo-64/ZYFT/compare/v0.5.0...v0.5.1
[0.5.0]: https://github.com/BoRedo-64/ZYFT/compare/v0.4.0...v0.5.0
[0.4.0]: https://github.com/BoRedo-64/ZYFT/compare/v0.3.1...v0.4.0
[0.3.1]: https://github.com/BoRedo-64/ZYFT/compare/v0.3.0...v0.3.1
[0.3.0]: https://github.com/BoRedo-64/ZYFT/compare/v0.2.2...v0.3.0
[0.2.2]: https://github.com/BoRedo-64/ZYFT/compare/v0.2.1...v0.2.2
[0.2.1]: https://github.com/BoRedo-64/ZYFT/compare/v0.2.0...v0.2.1
[0.2.0]: https://github.com/BoRedo-64/ZYFT/compare/v0.1.2...v0.2.0
[0.1.2]: https://github.com/BoRedo-64/ZYFT/compare/v0.1.1...v0.1.2
[0.1.1]: https://github.com/BoRedo-64/ZYFT/compare/v0.1.0...v0.1.1
[0.1.0]: https://github.com/BoRedo-64/ZYFT/releases/tag/v0.1.0
