# Changelog

All notable changes to ZYFT are documented here.

The format follows [Keep a Changelog](https://keepachangelog.com/en/1.1.0/),
and ZYFT uses [Semantic Versioning](https://semver.org/spec/v2.0.0.html).
While the version is 0.x, minor releases may change behavior or config keys.

## [Unreleased]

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

[Unreleased]: https://github.com/BoRedo-64/ZYFT/compare/v0.1.0...HEAD
[0.1.0]: https://github.com/BoRedo-64/ZYFT/releases/tag/v0.1.0
