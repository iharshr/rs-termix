#!/bin/sh
# start.sh ADDRESS: one port per fake. They bind to the lab address, not to
# 0.0.0.0, because the GlobalProtect fake lists its bind address as a gateway.
port=4501
for name in gp fortinet f5 juniper; do
    python3 "/lab/fakes/fake-$name-server.py" "$1" "$port" \
        /run/lab/private/server.crt /run/lab/private/server.key >"/run/lab/fake-$name.log" 2>&1 &
    port=$((port + 1))
done
wait
