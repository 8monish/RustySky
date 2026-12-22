#!/bin/sh
# Install RustySky from the disk image and open it as a person would.
# test.sh <image.dmg> <version> <folder for screenshots>
set -eux
image=$1 version=$2 screenshots=$3
app=/Applications/RustySky.app
mount=$(mktemp -d)
hdiutil attach "$image" -nobrowse -readonly -mountpoint "$mount"
cp -R "$mount/RustySky.app" /Applications/
hdiutil detach "$mount" || hdiutil detach -force "$mount"

codesign --verify --deep --strict "$app"
plutil -lint "$app/Contents/Info.plist"
[ "$("$app/Contents/MacOS/rustysky" --version)" = "rustysky $version" ]
open "$app"
sleep 8
screencapture -x "$screenshots/started.png" || true
"$app/Contents/MacOS/rustysky" daemon status || {
    "$app/Contents/MacOS/rustysky" daemon logs
    exit 1
}
pgrep -f rustysky-settings
pkill -f rustysky-settings
"$app/Contents/MacOS/rustysky" daemon stop
