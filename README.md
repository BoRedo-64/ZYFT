<p align="center"><img src="data/icons/hicolor/scalable/apps/dev.zyft.Zyft.svg" width="128" alt="ZYFT logo"></p>

<h1 align="center">ZYFT</h1>

<p align="center">
  A fast, lightweight GTK4 file manager for Omarchy (Arch Linux + Hyprland),<br>
  with the features of Nautilus and the colors of your theme.
</p>

<p align="center">
  <a href="https://github.com/BoRedo-64/ZYFT/actions/workflows/ci.yml"><img src="https://github.com/BoRedo-64/ZYFT/actions/workflows/ci.yml/badge.svg" alt="CI"></a>
  <a href="https://github.com/BoRedo-64/ZYFT/releases/latest"><img src="https://img.shields.io/github/v/release/BoRedo-64/ZYFT?sort=semver" alt="Latest release"></a>
  <a href="LICENSE"><img src="https://img.shields.io/github/license/BoRedo-64/ZYFT" alt="MIT license"></a>
</p>

<p align="center"><img src="docs/screenshots/main.png" alt="ZYFT showing a Downloads folder, with the sidebar collapsed to icons, in the Tokyo Night theme"></p>

## Highlights

- **Fast and light**: opens about 1.4× faster than Nautilus and uses about 20%
  less RAM (see [Performance](#performance)); folders load in the
  background, so a folder of 50,000 files never freezes the UI.
- **Follows your Omarchy theme live**: glass window, its own icons colored by
  file kind, and a bar showing what the folder is made of.
- **Everything you use in Nautilus**: tabs, split view, search with filters,
  batch rename, archives, network shares, Trash, undo / redo for every file
  operation.
- **Safe**: nothing is ever deleted permanently without asking; copies never
  leave half-written files behind.

<table>
  <tr>
    <td><img src="docs/screenshots/sidebar-expanded.png" alt="Icon view with the full sidebar"></td>
    <td><img src="docs/screenshots/context-menu.png" alt="The right-click menu: icon buttons, then the most used items, the rest under More"></td>
  </tr>
  <tr>
    <td align="center">Icon view with the full sidebar (F9)</td>
    <td align="center">Right-click menu</td>
  </tr>
  <tr>
    <td><img src="docs/screenshots/properties.png" alt="Properties of a PDF in the side panel"></td>
    <td><img src="docs/screenshots/disk-stats.png" alt="The Disk Stats panel: drive ring, folder size by kind, biggest items"></td>
  </tr>
  <tr>
    <td align="center">Properties in the side panel (Ctrl+I)</td>
    <td align="center">Disk Stats (Ctrl+Shift+D)</td>
  </tr>
</table>

## Install

### From a release (no Rust needed)

The latest release is **v0.5.2** ([all releases](https://github.com/BoRedo-64/ZYFT/releases)):

```sh
sudo pacman -S --needed gtk4
curl -LO https://github.com/BoRedo-64/ZYFT/releases/download/v0.5.2/zyft-0.5.2-x86_64-linux.tar.gz
tar xzf zyft-0.5.2-x86_64-linux.tar.gz
cd zyft-0.5.2-x86_64-linux
make install BINARY=./zyft   # into ~/.local (PREFIX=/usr/local for all users)
```

### From source

```sh
sudo pacman -S --needed rust gtk4 base-devel pkgconf
git clone https://github.com/BoRedo-64/ZYFT.git && cd ZYFT
make install    # release build into ~/.local/bin and ~/.local/share
```

`make uninstall` removes it again. Optional: `libarchive` (bsdtar, for
archives; installed on Arch by default) and `gvfs` with its backends
(`gvfs-smb`, `gvfs-nfs`, ...) for network locations.

Set as the default folder handler:

```sh
xdg-mime default zyft.desktop inode/directory
```

## Hyprland

```
exec-once = zyft --daemon
bind = SUPER SHIFT, F, exec, zyft
```

With the daemon running, `zyft [PATH]` only sends a D-Bus message and the
resident process opens the window. Closing the last window keeps the daemon.

## Usage

```
zyft [--daemon] [PATH...]
zyft --version
```

`PATH` defaults to `start_dir` from the config (if that folder exists),
else `$HOME`. Several paths open one window each; a file opens its folder
with the file selected; URIs like `sftp://host/dir` work too. Use `--`
before a path starting with `-`. Relative paths are resolved against the
calling shell's folder, also when the daemon opens the window.

| Key                             | Action                                    |
|---------------------------------|-------------------------------------------|
| Enter / double click            | Open folder, or file(s) in default app    |
| Backspace / Alt+Up              | Parent folder (Backspace: in the list)    |
| Alt+Left / mouse back           | Back                                      |
| Alt+Right / mouse forward       | Forward                                   |
| F5 / Ctrl+R                     | Reload the folder                         |
| F9                              | Collapse the sidebar to icons, or expand  |
| Ctrl+L                          | Edit the location as text                 |
| Ctrl+H                          | Show / hide hidden files                  |
| Ctrl+F                          | Search this folder and its subfolders     |
| Ctrl+Shift+D                    | Disk Stats panel                          |
| Ctrl+T / Ctrl+W                 | New tab / close tab                       |
| Ctrl+PgDn / Ctrl+PgUp           | Next / previous tab (also Ctrl+Tab)       |
| Alt+1 … Alt+9                   | Go to tab N                               |
| Middle click on a folder        | Open it in a new tab                      |
| Ctrl+N                          | New window                                |
| F3                              | Split view: two panes side by side        |
| Ctrl+S                          | Select items matching a pattern           |
| Right / Left (list view)        | Expand / collapse the folder at the cursor|
| Ctrl+D                          | Bookmark the folder (again: remove)       |
| Ctrl+I / Alt+Return             | Properties (selection, else the folder)   |
| F2 with several selected        | Batch rename (template or find/replace)   |
| Drag on empty space             | Select with a box                         |
| Drag items                      | Move (same disk) / copy (other disk)      |
| Ctrl / Shift while dropping     | Force copy / force move                   |
| Ctrl+1 / Ctrl+2                 | List view / icon view                     |
| Ctrl+plus / Ctrl+minus / Ctrl+0 | Bigger / smaller / default size           |
| Ctrl+mouse wheel                | Bigger / smaller                          |
| Ctrl+click / Shift+click        | Add to selection / select a range         |
| Ctrl+A                          | Select all                                |
| Escape                          | Clear the selection (or leave the entry)  |
| F2                              | Rename                                    |
| Ctrl+Shift+N                    | New folder                                |
| Ctrl+C / Ctrl+X / Ctrl+V        | Copy / cut / paste files                  |
| Delete                          | Move to the Trash                         |
| Ctrl+Z                          | Undo the last file operation              |
| Ctrl+Shift+Z / Ctrl+Y           | Redo                                      |
| Space                           | Quick preview of the selected item        |
| Ctrl+Shift+C                    | Copy the path(s)                          |
| Right click / Menu / Shift+F10  | Context menu                              |
| Typing letters                  | Jump to the first name starting with them |

The sidebar has Recent, Starred, the standard folders, your bookmarks
(`~/.config/gtk-3.0/bookmarks`, shared with Nautilus and GTK file choosers),
Computer and mounted drives (with an Eject button; unmounted volumes mount
on click), and Trash pinned at the bottom. Collapse (the arrow above
Trash, or F9) shrinks it to its icons, with the names as tooltips: the
current place is its icon in the accent color and a hovered one a darker
shade of it, without backgrounds. It stays that way in every window and is
saved.
Dragging a collapsed sidebar wider expands it. Right click a built-in place
(Recent through Videos, Computer, Network, Trash) for Remove from Sidebar;
Add Back to Sidebar, in the same menu or on Collapse, brings it back. Drop files on a place to move/copy them there (on
Trash: move to the Trash); drop a folder on empty sidebar space to bookmark
it. Drag a bookmark onto another one to move it to that place. Right click
a place for Open in New Tab / Window, Rename… and Remove from Bookmarks (on
bookmarks; an empty name brings back the folder's name), Eject. Star files from the context menu; starred files are listed in
`~/.local/share/zyft/starred` and shown under Starred with a ★ in the list.

Properties (Ctrl+I) opens in the panel on the right, where Disk Stats
also lives, and follows the selection while open (nothing selected: the
folder itself); Ctrl+I again or × closes it. It shows type, size (folders
are counted live in the background, without following links or entering
other filesystems), location, dates, free space, and for your own files
editable permissions (owner / group / others access, "allow running").

Batch rename (F2 on several items) renames with a template
(`[Original file name]`, `[1, 2, 3]`, `[01, 02, 03]`, `[001, 002, 003]`) or
find and replace, with a live preview. Extensions are kept. Clashing names
are shown and block Rename; swaps (a→b, b→a) are handled.

Compress… (zip, tar.xz, tar.gz, tar.zst, 7z) and Extract Here use `bsdtar`
(libarchive, always installed on Arch). Archives store symlinks as links;
extraction refuses `..` and absolute paths, never overwrites (a number is
added), and puts a single top item next to the archive, or several items
in a folder named after it. Both show progress with Cancel, and a cancelled
or failed run leaves nothing behind. For a password-protected archive
(zip, including AES) ZYFT asks for the password, and asks again if it is
wrong. The password goes to bsdtar on its standard input, never on the
command line, where other users could read it.

Undo and redo (Ctrl+Z, Ctrl+Shift+Z or Ctrl+Y, also in the ☰ menu) cover
rename (also batch rename), move, copy, drag and drop, new folder, trash,
compress and extract. The history is shared by all windows, like in
Nautilus. Undoing a copy, a new folder or an archive moves it to the Trash;
nothing is deleted. Undo never overwrites: if the old name was taken
meanwhile, it says "already exists; nothing was overwritten" and keeps both.

Quick preview (Space): images full size, text files (first 512 KB), a
folder's item count, and a large thumbnail for videos, PDFs and documents.
In the preview, Left/Right (or Up/Down) move to the previous or next item,
Return opens the file, Space or Escape closes.

Split view (F3, or ☰ > Split View) shows a second pane next to the first,
with its own folder, history, selection and status bar. The pane you click
or type in is the active one: the path bar, title and shortcuts follow it,
and the other pane is dimmed. Right click > Copy to Other Pane / Move to
Other Pane, or drag between panes. F3 again joins them and keeps the folder
of the active pane. Each tab can be split on its own.

Network: Ctrl+L and type `sftp://user@host/path`, `smb://server/share`,
`ftp://…`, `davs://…`, `nfs://…`; ZYFT mounts it (GTK asks for the password)
and opens it. Bookmark it with Ctrl+D. The Network place lists shares found
on the local network.

Folders in the list view have an arrow that shows their contents in
place (click it, or Right / Left on the keyboard). Expanded items can be
opened, copied, renamed, trashed and dragged like any other. Switching to
the icon view or searching collapses them.

The ☰ menu has Visible Columns (Type, Owner, Group, Permissions, Accessed,
Created, besides Name, Size and Modified) and Sort By Type. "Select Items
Matching…" (Ctrl+S) selects names matching `*.jpg`, `IMG_??.png`, several
patterns separated by `;`, or plain text (contained in the name), with a
live count.

The Trash view's context menu has Restore (back to the original folder;
undoable), Delete Permanently… and Empty Trash…, both after a
confirmation. Delete in the Trash view also asks before deleting for good.

Right click on empty space > New Document makes an empty document or a
copy of a file from `~/Templates` (XDG templates folder; subfolders one
level deep become submenus) and starts renaming it. Make Link (right click
on an item) makes "Link to NAME" symlinks in the current folder. Both are
undoable and never overwrite.

Search has filters: when modified (today, this week, month, year), what
kind (folders, documents, images, audio, video, archives, text), and
"Contents" to also match text inside text files (up to 8 MB each). With
filters set and no words, it lists everything that passes them.

Several operations can run at once (each window and tab): the status bar
shows one with its progress and Cancel, or "N operations" with their
combined progress and a button listing each with its own Cancel. Two
pastes into the same folder never pick the same "(2)" name.

The right-click menu is short and has icons. On files and folders, a row of
buttons at the top does Cut, Copy, Rename and Move to Trash (hover for the
name and shortcut). Below it are the everyday items, each shown only when
it applies: Open in New Tab (folders), Open With… (one file), Open Item
Location (search, Recent and Starred results), Star / Unstar, Compress…,
Extract Here (archives), Copy Path and Properties. To open an item,
double click it or press Enter.

Everything else is under **More**: Open in New Window, Open as
Administrator (folders, through gvfs `admin://`; asks for your password),
Copy to… / Move to… (pick a folder), Copy / Move to Other Pane (while
split), Make Link, Add to Bookmarks, Set as Wallpaper (images, through
`omarchy-theme-bg-set`), Mount Disk Image (`.iso`/`.img`, with
`gnome-disk-image-mounter` or `udisksctl`), Paste Here, New Folder, Open
Terminal Here and Scripts. Scripts are executable files in
`~/.local/share/zyft/scripts` or `~/.local/share/nautilus/scripts`. They
get the selection as arguments and the `NAUTILUS_SCRIPT_*` variables,
like Nautilus scripts.

Properties of your own folder has "Change Permissions for Enclosed
Files…": set the access of every file and every folder inside at once
(execute bits of programs are kept; links are skipped; it stays on the
folder's filesystem).

Name clashes (Replace / Skip / Keep Both) show both items side by side:
thumbnail, size and date of the existing and the incoming one.

Open Terminal Here starts `$TERMINAL`, else `xdg-terminal-exec`, else
`alacritty`, in the current folder.

While you drag files over the view, the folder they would land in is
outlined and a label at the bottom says what the drop does ("Move to
Projects", "Copy here"; hold Ctrl to copy, Shift to move). An empty folder,
an empty Trash, Starred or Recent with nothing in it, and a search with no
results each say so in the middle of the view.

Animations are short (100-180 ms) and never hold anything up: the list
fades in when a folder opens, menus fade in, and the sidebar slides when it
collapses. They follow GTK's `gtk-enable-animations` setting.

## Disk Stats

The pie chart button next to Search (or Ctrl+Shift+D) slides in a panel on the
right:

- **This drive**: a ring showing how full the current folder's drive is
  (red past 90%), with used, free and total space.
- **This folder**: its total size with every subfolder, the file and folder
  count, a bar of which kinds of files take the space (videos, images,
  archives...), and its biggest items. Click one to open it (folders) or
  select it in the list.
- **Drives**: every mounted drive with how full it is. Click one to open it.

The folder is counted on another thread, shown as it goes, without crossing
into other drives or counting hard links twice. Nothing runs while the panel
is closed; going to another folder stops the count and starts a new one.

## Look: Prism (Omarchy theme)

On Omarchy, ZYFT takes its colors from the current theme
(`~/.local/state/omarchy/current/theme/colors.toml`) and recolors itself
within a moment when you switch themes (`omarchy-theme-set`, the theme
menu), without a restart. Light themes work too.

- **Tinted background**: never flat black. The background is
  your theme's background tinted with its accent made vivid (same
  hue, more saturation), so even muted themes get color.
- **Glass**: the window follows Omarchy's window transparency (Opaque,
  Transparent or Glassy) live, see-through exactly like Nautilus and
  Folio. Dialogs stay opaque.
- **The palette as a map**: every item is drawn by ZYFT in the color its
  kind has in your theme: folders in the accent, documents yellow, code
  cyan, images magenta, video red, audio green, archives orange, programs
  bright green, anything else grey.
- **Icons with the files in them**: flat and simple, but folders show what they hold and open
  under the pointer, code and text files show the shape of their first
  lines, music sits in its album cover. `icons = "line"` has plain line
  icons instead.
- **Composition bar**: the status bar shows what the folder is made of, as
  a small bar in those colors, one segment per kind sized by count. Hover
  a segment for the count; click it to select every item of that kind
  (all images, all archives...).
- **Pills**: the selection, the active place in the sidebar and the
  current folder in the path bar are soft accent pills; the header has no
  bar; sizes, dates and the status bar are in the monospace font.

The app icon follows the theme too: `make install` adds ZYFT to Omarchy's
papercraft and arcade icon sets (`~/.config/omarchy/icons/`), so the dock
and app launcher draw it in the theme's colors and redraw it on every theme
switch. With the original set, or outside Omarchy, the plain icon shows.

Secondary text is mixed from the theme's foreground and background, so it
stays readable even with themes whose "muted" color is very dark. Without
Omarchy (no `colors.toml`), or with `theme = "system"`, ZYFT uses the plain
GTK theme and full-color icons. The look adds about 5 ms to a cold start.

## File operations and safety

- Nothing is ever deleted permanently: Delete moves to the Trash, and
  Replace in the conflict dialog moves the existing item to the Trash.
- Name conflicts always ask: Replace / Skip / Keep Both ("name (2).ext"),
  with "apply to all". Copying into the same folder makes a numbered copy
  without asking.
- Symlinks are copied as links, never followed.
- New content is written under a hidden temporary name
  (`.zyft-partial-…`) in the destination and renamed when complete, so a
  cancelled or failed copy never leaves a partial item under the real name.
- A move within one filesystem is a rename. Across filesystems it copies,
  verifies (types, sizes, link targets, folder contents) and only then
  removes the source; if anything fails the source is kept.
- All file work runs in worker threads; the UI shows a progress bar with
  Cancel for anything over 250 ms, and errors in a dialog or the status bar.
- The clipboard holds `text/uri-list`, `x-special/gnome-copied-files`
  (keeps cut vs copy) and plain text, so copy/paste works with Nautilus,
  Thunar and terminals. Files on the clipboard show faded, with scissors
  when cut or two sheets when copied.
- Recent has the files on the desktop's recently-used list plus the files
  added or changed in the last 30 days in your Downloads, Pictures and other
  user folders, so browser downloads and screenshots show up too.

## Configuration

`~/.config/zyft/config.toml` (optional; missing means defaults):

```toml
show_hidden = false            # Ctrl+H toggles and saves this
sidebar_collapsed = false      # icons only; F9 or the sidebar arrow saves this
sidebar_hidden = "music,videos" # built-in places removed from the sidebar
start_dir = "~/Documents"      # folder for `zyft` without PATH
view = "list"                  # "list" or "grid" (icons); saved on change
list_zoom = 0                  # 0..4, saved on change
grid_zoom = 1                  # 0..4, saved on change
density = "comfortable"        # list row spacing: "comfortable" or "compact"; ☰ > Row Spacing
columns = "type,owner"         # extra list columns; ☰ > Visible Columns
theme = "omarchy"              # "omarchy" (default) or "system" (plain GTK)
glass = true                   # follow Omarchy's window transparency (false: opaque)
icons = "prism"                # "prism" (ZYFT's own), "line" (colored by kind) or "color"
```

Extra columns: `type`, `owner`, `group`, `permissions`, `accessed`,
`created`.

ZYFT rewrites only the lines it changes, so comments and other keys stay.
The file is read once at startup; with `zyft --daemon` running, restart the
daemon after editing it by hand.

## Logging

`RUST_LOG=info zyft` logs `startup_ms` (process start, or command receipt for
a running instance, to the first frame drawn) with `kind=cold|warm`, and
`list_ms` when a folder finishes loading.

## Performance

Compared with Nautilus (GNOME Files 51) on the same machine. The numbers are
relative, so they hold on other hardware; absolute times and sizes depend on
your CPU, GPU, screen and folder.

| | ZYFT compared with Nautilus |
|---|---|
| Window appears, new process | about **1.4× faster** |
| Window appears, with the daemon / service running | about **1.4× faster** |
| CPU used to open a folder of photos | about **55% less** |
| RAM, waiting in the background (`--daemon`) | about **40% less** |
| RAM, with a window open | about **20% less** |
| CPU while idle | **none**, like Nautilus |

How it is measured, so you can check it on your own machine:

- **Window appears**: each app is launched 15 times in a headless sway
  session, timed from starting it to its window opening (median).
  `scripts/bench_startup.sh` runs the same kind of test on Hyprland.
- **CPU and RAM**: `scripts/bench_vs_nautilus.sh` runs each app in its own
  headless sway session with a fresh home, opening the same folder of 150
  photos, 150 text files and 20 folders (median of 3 runs).
  - RAM is PSS, shared libraries split fairly between the processes that use
    them. Nautilus' thumbnail helpers are counted with it.
  - Nautilus also wakes other desktop services (the search indexer, gvfs,
    dconf), which are left out.
  - CPU is the CPU time spent starting, listing the folder and making the
    thumbnails.

The GPU renderers GTK offers (`GSK_RENDERER`) perform the same, so ZYFT keeps
GTK's default. Cairo starts a new process a little faster (no GPU setup), but
opens windows from the daemon a little slower and draws in software. So
without the daemon, `GSK_RENDERER=cairo zyft` is the fastest cold start.

### Large folders and live updates

- A folder of 50,000 files (`scripts/make_big_dir.sh`) is listed and sorted
  in the background: the window stays responsive and the list scrolls while
  it loads.
- File changes are collected for 150 ms and applied as one update; more than
  500 changes at once re-list the folder instead. Creating, touching and then
  deleting 50,000 files in the folder being shown, the longest pause is about
  60× shorter than with GTK's built-in folder monitoring, which froze the
  window for seconds on the same test.

## Known limitations

- "Open With" is a small built-in dialog: `gtk::AppChooserDialog` is
  deprecated since GTK 4.10, and `gtk::FileLauncher`'s "always ask" needs an
  xdg-desktop-portal app chooser.

- Entering a folder from the keyboard selects its first row (GTK needs a
  selection to put the keyboard cursor there; with only focus, the first
  Down press selects instead of moving).

- Name sorting folds common Latin accents (é → e) but is not full locale
  collation.
- The Trash view does not update live (creating a monitor for a gvfs
  location is a synchronous D-Bus call); press F5.
- If the folder being shown is renamed, ZYFT goes to its parent instead of
  following the new name (inotify does not report the new name).
- Trash needs a trash folder on the item's filesystem: on tmpfs (`/tmp`)
  and some removable or network filesystems GIO refuses, and ZYFT reports
  the error and keeps the file.
- The only permanent delete is "Empty Trash…" (status bar button in the
  Trash, right click in the Trash or on the Trash place), always after a
  confirmation. It deletes from the trash folders directly
  (`~/.local/share/Trash` and `.Trash-$UID` on other local mounts), never
  following symlinks.
- Restoring (Ctrl+Z) also works on the trash folders directly, not through
  `trash:///`: gvfsd-trash stops listing an item trashed again under a name
  that was restored through it. If items trashed before this fix are
  missing from the Trash view, run `pkill -x gvfsd-trash` once (it restarts
  on demand and re-reads the trash).
- Thumbnails come from the installed thumbnailers
  (`/usr/share/thumbnailers`: glycin for images, ffmpegthumbnailer for
  video, papers for PDF...) and the shared `~/.cache/thumbnails` cache, for
  local files only. In the list they show from the third zoom step up.
- Search matches names (all words, case and accents ignored), and with
  "Contents" the text of text files only (not PDFs or office documents;
  there is no index like GNOME's Tracker, so content search reads files).
  It stays on the folder's filesystem, skips hidden folders unless hidden
  files are shown, and stops at 5,000 results.
- Batch rename and Compress work on items of the folder itself, not on
  items inside an expanded subfolder (they are greyed out then). The icon
  view does not expand folders.
- Bookmarks, starred files and drives load after the first frame, so the
  sidebar fills in a moment after the window shows.
- Starred files are tracked by URI: a starred file that is moved or renamed
  outside ZYFT drops out of Starred (Nautilus uses Tracker for this).
- Recent comes from GTK's recently-used list (`recent:///`); items open,
  copy and trash as the real files.
- Password-protected 7z and rar archives cannot be extracted: libarchive
  does not decrypt them (the error says so). Encrypted zip works.
- Archive progress: extraction follows how far bsdtar has read the
  archive; compression counts entries.
- Sorting in the icon view uses the view menu (☰); column headers are in
  the list.
- The undo history lives in memory: it is lost when the daemon exits.
  Undoing a trash works only while the items are still in the Trash, and
  undo is not possible where trashing is not (e.g. tmpfs `/tmp`): it then
  reports the error and keeps the files.
- Split view is two panes, not two independent sidebars: the sidebar
  belongs to the left pane, and clicking a place opens it there.
- Paste always goes into the folder being shown (not into a selected
  folder); use Copy to… / Move to… or drag onto a folder for that.
- Set as Wallpaper needs Omarchy's `omarchy-theme-bg-set`; the item is
  hidden elsewhere. Not in ZYFT: Send by email and GNOME-only extensions.
- Copy progress counts files and bytes; a move within one filesystem is a
  single rename and shows no per-file progress.
- Type to find matches the start of names only, in the current folder.
- `start_dir` and other config keys are read when the first instance starts;
  restart the daemon after editing the file by hand.
- Copy verification compares sizes and structure, not file contents.

## Development

```sh
make run ARGS=/some/path   # debug run
make test
make lint                  # rustfmt + clippy
make screenshots           # regenerate docs/screenshots (headless, demo files)
```

See [CONTRIBUTING.md](CONTRIBUTING.md) for guidelines and the release process,
and [TESTING.md](TESTING.md) for the manual test checklist. Changes are listed
in [CHANGELOG.md](CHANGELOG.md).

## License

[MIT](LICENSE)
