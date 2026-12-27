#!/bin/sh
# Stands in for the Docker CLI on the server: records its arguments, for each
# account in its own home, and answers what finding the engine and the two
# listings ask. Nothing else is supported, and no engine is ever reached.
echo "$*" >> "$HOME/docker-calls"
case "$*" in
    --version)
        echo "Docker version 29.1.0, build 0"
        ;;
    "context inspect --format "*)
        echo "default plain unix:///var/run/docker.sock"
        ;;
    "--context default version --format "*)
        echo '["29.1.0","Engine"]'
        ;;
    "--context default container ls "*"{{json .ID}}"*)
        printf '["%064d","interop-web","demo:stable","running","Up 1 minute","","2026-01-01 00:00:00 +0000 UTC","",""]\n' 7
        ;;
    "--context default container ls "*)
        printf '%064d\tinterop-web\tdemo:stable\tUp 1 minute\n' 7
        ;;
    "--context default image ls "*)
        printf 'sha256:%064d\tdemo:stable\t3MB\n' 9
        ;;
    *)
        echo "the stand-in Docker CLI does not support: $*" >&2
        exit 1
        ;;
esac
