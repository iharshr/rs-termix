#!/bin/sh
# Runs inside the container: give the command a private copy of the binary.
set -eu
cp /mnt/rs-termix "$BINARY"
chmod 700 "$BINARY"
mkdir -m 700 "$XDG_RUNTIME_DIR"
exec "$@"
