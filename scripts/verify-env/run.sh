#!/bin/sh
# Run a command in a fresh, disposable verification container.
#
#   scripts/verify-env/run.sh BINARY [--net] [--out DIR] -- command...
#
# The checkout is mounted read-only at its own path and is the working directory.
# BINARY is copied to /work/rs-termix and exported as $BINARY, so quote it:
#   run.sh target/release/rs-termix -- sh -c 'python -B scripts/test-identity.py "$BINARY"'
# There is no network beyond loopback unless --net is given. --out mounts one host
# directory writable at /out, for screenshots and reports. Nothing else of the host
# (HOME, SSH agent, display, D-Bus) reaches the container.
#
# RS_TERMIX_VERIFY_DEBIAN=trixie uses a Debian trixie image of its own instead of
# the default bookworm one.
# RS_TERMIX_CONTAINER chooses podman or docker. Exits 77 when neither exists,
# otherwise with the command's status. To rebuild the image, remove it first.
set -eu

debian=${RS_TERMIX_VERIFY_DEBIAN:-bookworm}
case $debian in
    bookworm) image=localhost/rs-termix-verify:1 ;;
    trixie) image=localhost/rs-termix-verify:1-trixie ;;
    *) echo "RS_TERMIX_VERIFY_DEBIAN must be bookworm or trixie" >&2; exit 2 ;;
esac
usage() {
    echo "usage: $0 BINARY [--net] [--out DIR] -- command..." >&2
    exit 2
}

[ $# -ge 1 ] || usage
binary=$1
shift
network=none
out=
while [ $# -gt 0 ]; do
    case $1 in
        --net) network= ;;
        --out) [ $# -ge 2 ] || usage; out=$2; shift ;;
        --) shift; break ;;
        *) usage ;;
    esac
    shift
done
[ $# -gt 0 ] || usage
[ -f "$binary" ] || { echo "no binary at $binary" >&2; exit 2; }
binary=$(realpath "$binary")

tool=
for candidate in ${RS_TERMIX_CONTAINER:-podman docker}; do
    if command -v "$candidate" >/dev/null 2>&1; then
        tool=$candidate
        break
    fi
done
[ -n "$tool" ] || { echo "SKIP: neither podman nor docker is installed" >&2; exit 77; }

here=$(dirname "$(realpath "$0")")
checkout=$(realpath "$here/../..")
"$tool" image inspect "$image" >/dev/null 2>&1 ||
    "$tool" build -t "$image" --build-arg "DEBIAN=$debian" -f "$here/Containerfile" "$here/.." >&2

# Options are prepended to the command, last first.
set -- "$image" "$@"
[ -z "$network" ] || set -- --network="$network" "$@"
if [ -n "$out" ]; then
    mkdir -p "$out"
    set -- --volume "$(realpath "$out"):/out" --env OUT=/out "$@"
fi
# Map the unprivileged container user onto the caller, so --out is writable.
case $("$tool" --version) in
    *podman*) set -- --userns=keep-id:uid=1000,gid=1000 "$@" ;;
    *) [ "$(id -u)" -eq 0 ] || set -- --user "$(id -u):$(id -g)" "$@" ;;
esac

# label=disable lets SELinux hosts read the mounts without relabelling owner files.
exec "$tool" run --rm --interactive \
    --security-opt label=disable --security-opt no-new-privileges --cap-drop=all \
    --tmpfs /home/tester:rw,exec,mode=1777 \
    --tmpfs /work:rw,exec,mode=1777 \
    --volume "$checkout:$checkout:ro" \
    --volume "$binary:/mnt/rs-termix:ro" \
    --workdir "$checkout" \
    "$@"
