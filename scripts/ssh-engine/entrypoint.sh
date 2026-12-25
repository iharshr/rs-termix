#!/bin/sh
set -eu
ssh-keygen -q -A
echo "$WEB_MARKER" > /srv/www/marker
python3 -m http.server 8000 --bind 127.0.0.1 --directory /srv/www >/dev/null 2>&1 &
# PID 1 stays sshd, so SIGHUP makes it reread its host keys.
exec /usr/sbin/sshd -D -e
