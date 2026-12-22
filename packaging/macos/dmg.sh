#!/bin/sh
# Build RustySky.app and put it in a disk image.
# dmg.sh <version> <folder with the built programs> <output.dmg>
set -eu
version=$1 programs=$2 output=$3
here=$(CDPATH='' cd "$(dirname "$0")" && pwd)
root=$here/../..
stage=$(mktemp -d)
trap 'rm -rf "$stage"' 0

contents=$stage/image/RustySky.app/Contents
mkdir -p "$contents/MacOS" "$contents/Resources"
sed "s/@VERSION@/$version/" "$here/Info.plist" >"$contents/Info.plist"
for program in rustysky rustysky-app rustysky-settings; do
    install -m 755 "$programs/$program" "$contents/MacOS/$program"
done
for file in LICENSE-MIT LICENSE-APACHE NOTICE THIRD_PARTY_LICENSES; do
    cp -R "$root/$file" "$contents/Resources/"
done

icons=$stage/rustysky.iconset
mkdir "$icons"
for size in 16 32 128 256 512; do
    sips -z $size $size "$here/../icons/rustysky.png" --out "$icons/icon_${size}x$size.png" >/dev/null
    double=$((size * 2))
    sips -z $double $double "$here/../icons/rustysky.png" --out "$icons/icon_${size}x$size@2x.png" >/dev/null
done
iconutil -c icns "$icons" -o "$contents/Resources/rustysky.icns"

# Apple silicon runs only signed code. This signature names no developer, so
# macOS still asks before the first start.
for program in rustysky rustysky-settings; do
    codesign --force --sign - "$contents/MacOS/$program"
done
codesign --force --sign - "$stage/image/RustySky.app"
codesign --verify --deep --strict "$stage/image/RustySky.app"

ln -s /Applications "$stage/image/Applications"
# hdiutil sometimes reports a busy resource on a loaded machine.
for attempt in 1 2 3; do
    if hdiutil create -volname RustySky -srcfolder "$stage/image" -format UDZO -ov "$output"; then
        exit 0
    fi
    sleep $((attempt * 5))
done
exit 1
