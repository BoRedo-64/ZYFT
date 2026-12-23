#!/usr/bin/env bash
# Regenerates docs/screenshots/*.png.
#
# ZYFT runs in a headless sway session (nothing appears on your screen) with
# HOME pointing at a throwaway demo folder of made-up files, and a private
# D-Bus session so it never talks to your running ZYFT daemon. No real file,
# bookmark or folder name of yours ends up in a screenshot. It runs in a
# user namespace where you are "demo", so Properties never shows your login.
#
# Needs: sway, grim, wtype, ImageMagick (magick), dbus, omarchy themes
# in /usr/share/omarchy/themes. Usage: scripts/screenshots.sh [NAME]
set -euo pipefail

ROOT=$(cd "$(dirname "$0")/.." && pwd)
OUT=$ROOT/docs/screenshots
# /var/tmp is on a real drive (not tmpfs), so Disk Stats looks normal.
WORK=$(mktemp -d -p /var/tmp zyft-shots.XXXXXX)
trap 'rm -rf "$WORK"' EXIT
H=$WORK/home
THEMES=/usr/share/omarchy/themes

for tool in sway grim magick dbus-run-session gdbus wtype unshare; do
    command -v "$tool" >/dev/null || { echo "missing: $tool" >&2; exit 1; }
done

cargo build --release --manifest-path "$ROOT/Cargo.toml"
BIN=$ROOT/target/release/zyft

# ---- demo home: made-up files only -------------------------------------
mkdir -p "$H"/{Desktop,Documents/{Invoices,Notes},Downloads/{course-materials,photos-export},Music,Pictures/{Wallpapers,Screenshots},Projects/{aurora-site,rust-raytracer,dotfiles},Videos,Templates}
mkdir -p "$H"/.config/{zyft,gtk-3.0} "$H"/.local/{share,state/omarchy/current/theme}
cat >"$H/.config/user-dirs.dirs" <<'EOF'
XDG_DESKTOP_DIR="$HOME/Desktop"
XDG_DOCUMENTS_DIR="$HOME/Documents"
XDG_DOWNLOAD_DIR="$HOME/Downloads"
XDG_MUSIC_DIR="$HOME/Music"
XDG_PICTURES_DIR="$HOME/Pictures"
XDG_VIDEOS_DIR="$HOME/Videos"
XDG_TEMPLATES_DIR="$HOME/Templates"
EOF
printf 'file://%s/Projects Projects\nfile://%s/Pictures/Wallpapers Wallpapers\n' "$H" "$H" \
    >"$H/.config/gtk-3.0/bookmarks"

blob() { head -c "$2" /dev/urandom >"$1"; }
(
    cd "$H/Downloads"
    blob archlinux-2026.12.01-x86_64.iso 9000000
    blob blender-5.1-linux-x64.tar.xz 5100000
    blob conference-talk.mp4 4100000
    blob font-pack.zip 2400000
    blob lecture-notes.pdf 820000
    blob podcast-episode-42.mp3 3400000
    blob zyft-0.1.0-x86_64.tar.gz 1200000
    echo '#!/bin/sh' >install.sh && chmod +x install.sh
    echo 'a,b' >report-data.csv
    printf 'fn main() {\n    println!("hi");\n}\n' >snippet.rs
)
(
    cd "$H/Documents"
    blob 'Quarterly report.pdf' 1300000
    blob budget-2027.ods 45000
    blob presentation.odp 2200000
    blob resume.pdf 160000
    echo '{}' >config.json
    echo '# Reading list' >reading-list.md
)
(
    cd "$H/Pictures"
    magick -size 1600x1000 gradient:'#0f2027'-'#2c5364' -swirl 60 Wallpapers/deep-ocean.jpg
    magick -size 1600x1000 plasma:'#ff6b6b'-'#5f27cd' -blur 0x12 Wallpapers/nebula.jpg
    magick -size 1200x800 radial-gradient:'#a8e063'-'#1e3c13' mountain-lake.jpg
    magick -size 1200x800 plasma:'#00c9ff'-'#92fe9d' -blur 0x8 aurora.png
    magick -size 1200x800 gradient:'#ee9ca7'-'#ffdde1' -swirl 200 cherry-blossom.jpg
    magick -size 1000x1000 plasma:'#434343'-'#000000' -blur 0x4 street-night.jpg
    cp mountain-lake.jpg aurora.png ../Downloads/
    # Something in the folders, for their icons to show.
    cp aurora.png cherry-blossom.jpg street-night.jpg ../Downloads/photos-export/
    echo '# Week 1' >../Downloads/course-materials/week-1.md
)
# Spread the dates so the Modified column looks lived in.
i=0
while IFS= read -r f; do
    i=$((i + 1))
    touch -d "$((i * 37 % 200)) days ago" "$f"
done < <(find "$H" -mindepth 1 -not -path '*/.*' | sort)
touch -d '1 hour ago' "$H/Downloads/lecture-notes.pdf" "$H/Downloads/conference-talk.mp4"

cat >"$WORK/drive.sh" <<'EOF'
#!/usr/bin/env bash
"$SHOT_BIN" "$SHOT_PATH" &
sleep 2.5
# A menu opens only right after an input event: press a harmless key first.
[[ $SHOT_ACTIONS == *show-menu* ]] && wtype -k Shift_L
for action in $SHOT_ACTIONS; do
    gdbus call --session --dest dev.zyft.Zyft --object-path /dev/zyft/Zyft/window/1 \
        --method org.gtk.Actions.Activate "$action" '[]' '{}' >/dev/null
    sleep 0.8
done
sleep 1.5
grim "$SHOT_OUT"
swaymsg exit
EOF
chmod +x "$WORK/drive.sh"

# The window fills the screen (no wallpaper around it).
cat >"$WORK/sway.conf" <<EOF
output HEADLESS-1 resolution 1600x1000
default_border none
exec $WORK/drive.sh
EOF

# Your files show as owned by "demo" (you are uid 0 in the namespace).
echo 'demo:x:0:0:Demo:/home/demo:/bin/sh' >"$WORK/passwd"
echo 'demo:x:0:' >"$WORK/group"

# One theme for every shot, opaque so nothing behind the window shows.
THEME=tokyo-night
BASE='glass = false\n'
COLLAPSED='sidebar_collapsed = true\n'

# shoot NAME PATH CONFIG [ACTIONS...]
# PATH may be a file: it opens its folder with the file selected.
shoot() {
    local name=$1 path=$2 config=$3
    shift 3
    cp "$THEMES/$THEME/colors.toml" "$H/.local/state/omarchy/current/theme/colors.toml"
    printf '%b' "$BASE$config" >"$H/.config/zyft/config.toml"
    unshare -r -m sh -c 'mount --bind "$1" /etc/passwd && mount --bind "$2" /etc/group &&
        shift 2 && exec "$@"' sh "$WORK/passwd" "$WORK/group" \
    env -i PATH=/usr/bin HOME="$H" USER=demo XDG_RUNTIME_DIR="$XDG_RUNTIME_DIR" \
        XDG_CONFIG_HOME="$H/.config" XDG_DATA_HOME="$H/.local/share" \
        XDG_STATE_HOME="$H/.local/state" XDG_CACHE_HOME="$WORK/cache" \
        GTK_THEME=Adwaita:dark WLR_BACKENDS=headless WLR_RENDERER=pixman WLR_LIBINPUT_NO_DEVICES=1 \
        SHOT_BIN="$BIN" SHOT_PATH="$path" SHOT_ACTIONS="$*" \
        SHOT_OUT="$WORK/$name.png" \
        timeout 40 dbus-run-session -- sway -c "$WORK/sway.conf" >"$WORK/$name.log" 2>&1 || true
    [[ -f $WORK/$name.png ]] || { echo "failed: $name (see $WORK/$name.log)" >&2; exit 1; }
    magick "$WORK/$name.png" -strip -define png:compression-level=9 "$OUT/$name.png"
    echo "wrote docs/screenshots/$name.png"
}

mkdir -p "$OUT"
ONLY=${1:-}
want() { [[ -z $ONLY || $ONLY == "$1" ]]; }
want main && shoot main "$H/Downloads" "$COLLAPSED"
want sidebar-expanded && shoot sidebar-expanded "$H/Downloads" 'view = "grid"\ngrid_zoom = 2\n'
want properties && shoot properties "$H/Documents/Quarterly report.pdf" "$COLLAPSED" properties
want disk-stats && shoot disk-stats "$H" "$COLLAPSED" stats
want context-menu && shoot context-menu "$H/Downloads/conference-talk.mp4" "$COLLAPSED" show-menu
exit 0
