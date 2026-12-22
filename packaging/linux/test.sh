#!/bin/sh
# Install the .deb package and start RustySky on a virtual screen.
# test.sh <package.deb> <version> <folder for screenshots>
set -eux
package=$(realpath "$1") version=$2 screenshots=$3
sudo apt-get install -y "$package"
[ "$(rustysky --version)" = "rustysky $version" ]
[ -f /usr/share/applications/rustysky.desktop ]
xvfb-run -a -s '-screen 0 1280x800x24' sh -eux -c '
    rustysky-app
    sleep 8
    import -window root "$1/started.png"
    rustysky daemon status || { rustysky daemon logs; exit 1; }
    pgrep -f rustysky-settings
    pkill -f rustysky-settings
    rustysky daemon stop
' sh "$screenshots"
sudo apt-get remove -y rustysky
[ ! -e /usr/bin/rustysky ]
