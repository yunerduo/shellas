#!/usr/bin/env bash
# Put a built `shellas` binary into an AppImage.
#
#   packaging/linux/appimage.sh <binary> <version> <out-dir>
#
# Needs appimagetool on the PATH (or APPIMAGETOOL), which uses the static
# type2 runtime: the AppImage runs without libfuse2, which Ubuntu 22.04 and
# later no longer install. The graphics stack (Vulkan, Mesa, Wayland, X) is
# the host's and is not bundled. The icon is assets/logo/shellas.png.
set -euo pipefail

binary=$1
version=$2
out=$3

here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
tool=${APPIMAGETOOL:-appimagetool}

work=$(mktemp -d)
appdir="$work/ShellAs.AppDir"
mkdir -p "$appdir/usr/bin"
cp "$binary" "$appdir/usr/bin/shellas"
chmod 755 "$appdir/usr/bin/shellas"
# The bastion bridges, which a bastion host launches in place of Xshell and
# the like: 设置 › 堡垒机 copies them out of the mount into the data directory,
# whose path does not change with the mount.
for name in xshell putty securecrt securenetterm; do
    if [ -f "$(dirname "$binary")/$name" ]; then
        mkdir -p "$appdir/usr/bin/bridge"
        cp "$(dirname "$binary")/$name" "$appdir/usr/bin/bridge/"
        chmod 755 "$appdir/usr/bin/bridge/$name"
    else
        echo "warning: no $name beside $binary; the AppImage has no bridge for it" >&2
    fi
done
cp "$here/shellas.desktop" "$appdir/shellas.desktop"
icon="$root/assets/logo/shellas.png"
if [ ! -f "$icon" ]; then
    echo "error: $icon is missing; an AppImage needs an icon" >&2
    exit 1
fi
cp "$icon" "$appdir/shellas.png"
# The executable itself is the entry point; the restart after an update
# starts $APPIMAGE again, so nothing here needs to survive it.
ln -s usr/bin/shellas "$appdir/AppRun"

mkdir -p "$out"
target="$out/ShellAs-$version-linux-x86_64.AppImage"
ARCH=x86_64 "$tool" --no-appstream "$appdir" "$target"
rm -rf "$work"
echo "$target"
