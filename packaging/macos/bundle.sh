#!/usr/bin/env bash
# Put a built `shellas` binary into ShellAs.app.
#
#   packaging/macos/bundle.sh <binary> <version> <build-number> <out-dir>
#
# The icon is assets/logo/shellas.icns, or made from assets/logo/shellas.png
# (1024×1024) when only that is there. Signing, notarizing and zipping are
# the release workflow's steps.
set -euo pipefail

binary=$1
version=$2
build=$3
out=$4

here=$(cd "$(dirname "$0")" && pwd)
root=$(cd "$here/../.." && pwd)
app="$out/ShellAs.app"

rm -rf "$app"
mkdir -p "$app/Contents/MacOS" "$app/Contents/Resources"
cp "$binary" "$app/Contents/MacOS/shellas"
chmod 755 "$app/Contents/MacOS/shellas"
# The bastion bridges, which a bastion host launches in place of Xshell and
# the like: 设置 › 堡垒机 copies them into the data directory.
for name in xshell putty securecrt securenetterm; do
    if [ -f "$(dirname "$binary")/$name" ]; then
        mkdir -p "$app/Contents/MacOS/bridge"
        cp "$(dirname "$binary")/$name" "$app/Contents/MacOS/bridge/"
        chmod 755 "$app/Contents/MacOS/bridge/$name"
    else
        echo "warning: no $name beside $binary; the bundle has no bridge for it" >&2
    fi
done
sed -e "s/@VERSION@/$version/g" -e "s/@BUILD@/$build/g" \
    "$here/Info.plist.in" > "$app/Contents/Info.plist"
plutil -lint "$app/Contents/Info.plist" >/dev/null
# The Info.plist descriptions in each language of the interface.
for lproj in "$here"/*.lproj; do
    cp -R "$lproj" "$app/Contents/Resources/"
    plutil -lint "$app/Contents/Resources/$(basename "$lproj")/InfoPlist.strings" >/dev/null
done

icns="$root/assets/logo/shellas.icns"
icon="$root/assets/logo/shellas.png"
if [ -f "$icns" ]; then
    cp "$icns" "$app/Contents/Resources/ShellAs.icns"
elif [ -f "$icon" ]; then
    work=$(mktemp -d)
    iconset="$work/ShellAs.iconset"
    mkdir -p "$iconset"
    for size in 16 32 128 256 512; do
        sips -z "$size" "$size" "$icon" --out "$iconset/icon_${size}x${size}.png" >/dev/null
        double=$((size * 2))
        sips -z "$double" "$double" "$icon" --out "$iconset/icon_${size}x${size}@2x.png" >/dev/null
    done
    iconutil -c icns "$iconset" -o "$app/Contents/Resources/ShellAs.icns"
    rm -rf "$work"
else
    echo "warning: no icon in assets/logo; the bundle has none" >&2
fi

echo "$app"
