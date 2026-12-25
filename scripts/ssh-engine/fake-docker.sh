#!/bin/sh
# Stands in for the Docker CLI on the server: records its arguments and answers
# the two listings. Nothing else is supported.
echo "$*" >> /tmp/docker-calls
case "$*" in
    *"container ls"*)
        printf '%064d\tinterop-web\tdemo:stable\tUp 1 minute\n' 7
        ;;
    *"image ls"*)
        printf 'sha256:%064d\tdemo:stable\t3MB\n' 9
        ;;
    *)
        exit 1
        ;;
esac
