"""What the runtime sends to a Docker engine, for the closed fixtures. Nothing runs.

These are exact copies of what crates/runtime/src/docker builds: GUARD and the
job bodies from guard.rs, the two plain scripts from backup.rs and space.rs.
"""
import shlex

GUARD = r'''b=; undo() { :; }
stop() { trap '' TERM HUP INT; if [ "$b" ]; then c=$!; kill -TERM $c 2>/dev/null || :; undo </dev/null >/dev/null 2>&1 3<&- || :; wait $c 2>/dev/null || :; fi; exit 143; }
step() { b=1; "$@" </dev/null 3<&- & if wait $!; then b=; else s=$?; b=; return $s; fi; }
exec 3<&0; trap stop TERM HUP INT; trap 'kill $w 2>/dev/null || :' EXIT
(trap - TERM HUP INT EXIT; cat <&3; kill -TERM $$) >/dev/null 2>&1 & w=$!
'''

FLAGS = ['--context', 'default']
DIRECTORY = '"$HOME/.local/share/rs-termix/docker-backups"'
# Answers of the local CLI while the runtime picks its engine.
CLIENT_VERSION = b'Docker version 29.1.0, build synthetic\n'
CONTEXT = b'default plain unix:///var/run/docker.sock\n'
VERSION = b'["29.1.0","Engine"]\n'
# The answer of a server to its first command, with no containers.
PAINT = (b':rs-termix-engine\ndocker\ndocker\ndefault\nplain\n'
         b'unix:///var/run/docker.sock\n' + VERSION)

LIST_SCRIPT = ('set -eu; d=' + DIRECTORY + '; if test -d "$d"; then test ! -L "$d"; for f in "$d"/*.tar; do '
               'test -f "$f" || continue; test ! -L "$f" || continue; '
               "m=$(stat -c '%s %Y' \"$f\" 2>/dev/null || stat -f '%z %m' \"$f\" 2>/dev/null || echo '0 0'); t=; "
               'if test -f "$f.json" && test ! -L "$f.json"; then t=$(head -c 1024 "$f.json" | tr -d \'\\n\\t\'); fi; '
               "printf '%s\\t%s\\t%s\\n' \"${f##*/}\" \"$m\" \"$t\"; done; fi")
SPACE_SCRIPT = f'd={DIRECTORY}; while test ! -d "$d"; do d=$(dirname "$d"); done; df -kP "$d"'
SPACE = (b'Filesystem 1024-blocks Used Available Capacity Mounted on\n'
         b'/dev/synthetic 1000000000 0 1000000000 0% /\n')


def quote(text):
    return "'" + text.replace("'", "'\\''") + "'"


def words(args):
    return ' '.join(quote(arg) for arg in args)


def remote_command(args):
    """One engine command that is not a job."""
    return 'docker ' + words(FLAGS + args)


def first_paint(command):
    args = shlex.split(command)
    return (args[:3] == ['exec', '/bin/sh', '-c'] and len(args) == 7
            and ':rs-termix-engine' in args[3] and args[4:] == ['sh', 'auto', ''])


def _docker(args):
    return words(['docker'] + FLAGS + args)


def _job(lines, undo=None):
    return GUARD + (f'undo() {{ {_docker(undo)}; }}; ' if undo else '') + '; '.join(lines)


HASH = 'step sh -c \'exec "$@" <"$0"\' "$p" \'sha256sum\' > "$s"'


def step_job(args):
    return _job(['step ' + _docker(args)])


def save_job(args, prefix, token, undo=None):
    return _job(['set -eu; umask 077', f'd={DIRECTORY}',
                 'mkdir -p "$d"; test ! -L "$d"; chmod 700 "$d"', f't={quote(token)}', f'i={quote(prefix)}',
                 'p="$d/.$t.partial"; s="$p.sum"',
                 'trap \'kill $w 2>/dev/null || :; rm -f -- "$p" "$s"\' EXIT',
                 '(set -C; : > "$p")', f'step {_docker(args)} > "$p"', 'test -s "$p"', HASH,
                 'read -r h _ < "$s"', 'n="$i.$h.$t.tar"; ln "$p" "$d/$n"; printf %s "$n"'], undo)


def load_job(args, name, digest, token, undo=None):
    return _job(['set -eu; umask 077', f'd={DIRECTORY}', 'test ! -L "$d"', f't={quote(token)}', f'f={quote(name)}',
                 'p="$d/$f"; s="$d/.$t.sum"; test -f "$p"; test ! -L "$p"',
                 'trap \'kill $w 2>/dev/null || :; rm -f -- "$s"\' EXIT', HASH, 'read -r h _ < "$s"',
                 f'test "$h" = {quote(digest)}',
                 f'step sh -c \'exec "$@" <"$0"\' "$p" {_docker(args)} > /dev/null'], undo)
