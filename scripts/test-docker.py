#!/usr/bin/env python3
"""Isolated Docker HTTP + authenticated SSH integration, using no Docker daemon.

Run with scripts/requirements-test.txt in a throwaway venv:
  python -B scripts/test-docker.py BINARY [--ssh-engine system]
Add --stream-probe on Linux to record runtime peak RSS across a 128 MiB save.
SSH requests are interpreted by a closed fixture grammar, never by a shell.
Only loopback listeners, ephemeral keys and temporary files are used.
"""
import argparse
import asyncio
import hashlib
import importlib.util
import json
import os
from pathlib import Path
import re
import shlex
import sys
import tempfile

import aiohttp
import asyncssh

_spec = importlib.util.spec_from_file_location('loopback_fixture', Path(__file__).with_name('test-loopback.py'))
loopback = importlib.util.module_from_spec(_spec)
_spec.loader.exec_module(loopback)
IMAGE = 'sha256:' + 'a' * 64
BLOCKED = 'sha256:' + 'c' * 64
LARGE = 'sha256:' + 'd' * 64
CONTAINER = 'b' * 64
CHUNK = b'synthetic-docker-archive\n' * 4096
ARCHIVE = CHUNK * 100  # >8 MiB, deliberately beyond the SFTP transfer limit.
NAME = re.compile(r'[a-f0-9]{64}\.[a-f0-9]{64}\.[a-f0-9]{32}\.tar')
DOCKER_PREFIX = 'unset DOCKER_HOST DOCKER_CONTEXT DOCKER_TLS_VERIFY DOCKER_CERT_PATH; '
REMOTE_DIR = '"$HOME/.local/share/rs-termix/docker-backups"'


def docker_result(args):
    """Closed fake Docker command vocabulary shared by local and SSH fixtures."""
    if args[:2] != ['--context', 'default']:
        raise ValueError('Docker context must be fixed')
    args = args[2:]
    if args[:2] == ['container', 'ls'] and args[2:5] == ['--all', '--no-trunc', '--format'] and len(args) == 6:
        return f'{CONTAINER}\tsynthetic-container\tsynthetic:fixture\tUp 2 minutes\n'.encode()
    if args[:2] == ['image', 'ls'] and args[2:4] == ['--no-trunc', '--format'] and len(args) == 5:
        return f'{IMAGE}\tsynthetic:fixture\t10MB\n'.encode()
    if args[:3] == ['container', 'inspect', '--format'] and len(args) == 5 and args[-1] == CONTAINER:
        return b'running\t0\t0\tfalse\thealthy\n'
    if args == ['container', 'logs', '--tail', '100', CONTAINER]:
        return b'synthetic log line\n'
    if len(args) == 3 and args[0] == 'container' and args[1] in ('start', 'stop', 'restart') and args[2] == CONTAINER:
        return (CONTAINER + '\n').encode()
    if args == ['image', 'save', IMAGE]:
        return ARCHIVE
    if args == ['image', 'inspect', '--format', '{{.Id}}', 'synthetic:fixture']:
        return (IMAGE + '\n').encode()
    if args == ['image', 'pull', 'synthetic:fixture']:
        return b'synthetic image pulled\n'
    raise ValueError('Unexpected synthetic Docker command')


async def verify(binary, root, engine, stream_probe):
    home, remote_home, bindir = (root / name for name in ('home', 'remote-home', 'bin'))
    for directory in (home, remote_home, bindir):
        directory.mkdir()
    events = root / 'docker-events.jsonl'
    # The executable imports only this fixture's pure fake CLI, never invokes Docker.
    fixture = Path(__file__).resolve()
    executable = bindir / 'docker'
    executable.write_text(f'#!{sys.executable}\nimport importlib.util,sys,json,hashlib\n'
                          f's=importlib.util.spec_from_file_location("fixture", {str(fixture)!r}); m=importlib.util.module_from_spec(s); s.loader.exec_module(m)\n'
                          f'with open({str(events)!r}, "a") as f: f.write(json.dumps(sys.argv[1:])+"\\n")\n'
                          'try:\n'
                          ' if sys.argv[1:] == ["--context","default","image","save",m.BLOCKED]:\n'
                          '  import time\n'
                          '  sys.stdout.buffer.write(m.CHUNK); sys.stdout.buffer.flush(); time.sleep(20)\n'
                          ' elif sys.argv[1:] == ["--context","default","image","save",m.LARGE]:\n'
                          '  for _ in range(2048): sys.stdout.buffer.write(m.CHUNK[:65536])\n'
                          ' elif sys.argv[1:] == ["--context","default","image","load"]:\n'
                          '  assert hashlib.sha256(sys.stdin.buffer.read()).digest() == hashlib.sha256(m.ARCHIVE).digest()\n'
                          '  sys.stdout.write("synthetic image loaded\\n")\n'
                          ' else: sys.stdout.buffer.write(m.docker_result(sys.argv[1:]))\n'
                          'except (ValueError, AssertionError): sys.exit(2)\n')
    executable.chmod(0o700)
    env = loopback.environment(home)
    env['PATH'] = str(bindir) + os.pathsep + os.defpath
    client = asyncssh.generate_private_key('ssh-ed25519')
    server_key = asyncssh.generate_private_key('ssh-ed25519')
    identity = root / 'identity'
    identity.write_bytes(client.export_private_key('openssh'))
    identity.chmod(0o600)
    counters = {'key_validations': 0, 'remote_loads': 0, 'rejected': 0, 'pulls': 0}
    remote_tag = IMAGE
    corrupt_download = False
    remote_backups = remote_home / '.local/share/rs-termix/docker-backups'

    def command_args(command):
        args = shlex.split(command)
        if args and args[0] == 'exec':
            args = args[1:]
        if args[:2] in (['/bin/sh', '-c'], ['sh', '-c']) and len(args) == 3:
            return args[2]
        return command

    async def remote(process):
        """No subprocess/shell execution: recognize only exact fixture operations."""
        try:
            script = command_args(process.command or '')
            direct = shlex.split(script.removeprefix(DOCKER_PREFIX))
            if direct and direct[0] == 'exec':
                direct = direct[1:]
            if direct and direct[0] == 'docker':
                if direct[1:] == ['--context', 'default', 'image', 'load']:
                    assert await process.stdin.read() == ARCHIVE
                    counters['remote_loads'] += 1
                    data = b'synthetic image loaded\n'
                elif direct[3:5] == ['image', 'inspect']:
                    docker_result(direct[1:])
                    data = (remote_tag + '\n').encode()
                else:
                    data = docker_result(direct[1:])
                    if direct[3:5] == ['image', 'pull']:
                        counters['pulls'] += 1
            elif script.startswith('set -eu;'):
                # Known generated backup commands only. Validate every dynamic
                # token and compare the entire request against its template.
                save = re.search(r'p="\$d/\.([a-f0-9]{32})\.partial";', script)
                file_match = NAME.search(script)
                if save:
                    token = save[1]
                    docker = re.search(r"; (unset DOCKER_HOST DOCKER_CONTEXT DOCKER_TLS_VERIFY DOCKER_CERT_PATH; docker .+?) > \"\$p\"; test -s", script)[1]
                    assert docker.startswith(DOCKER_PREFIX)
                    args = shlex.split(docker.removeprefix(DOCKER_PREFIX))
                    if args[:1] == ['exec']: args = args[1:]
                    assert args == ['docker', '--context', 'default', 'image', 'save', IMAGE]
                    expected = f'''set -eu; umask 077; d={REMOTE_DIR}; mkdir -p "$d"; test ! -L "$d"; chmod 700 "$d"; p="$d/.{token}.partial"; (set -C; : > "$p"); trap 'rm -f -- "$p"' EXIT HUP INT TERM; {docker} > "$p"; test -s "$p"; h=$(sha256sum "$p"); h=${{h%% *}}; n="{'a' * 64}.$h.{token}.tar"; ln "$p" "$d/$n"; printf '%s' "$n"'''
                    assert script == expected
                    remote_backups.mkdir(parents=True, exist_ok=True)
                    name = f"{'a' * 64}.{hashlib.sha256(ARCHIVE).hexdigest()}.{token}.tar"
                    with (remote_backups / name).open('xb') as output: output.write(ARCHIVE)
                    data = name.encode()
                elif file_match:
                    name = file_match[0]
                    path = remote_backups / name
                    prefix = f'set -eu; d={REMOTE_DIR}; test ! -L "$d"; '
                    if script == prefix + f'test -f "$d/{name}"; test ! -L "$d/{name}"; cat "$d/{name}"':
                        data = b'corrupt' if corrupt_download else path.read_bytes()
                    else:
                        digest = name.split('.')[1]
                        docker = re.search(r'; (unset DOCKER_HOST DOCKER_CONTEXT DOCKER_TLS_VERIFY DOCKER_CERT_PATH; docker .+?) < "\$p" > /dev/null$', script)[1]
                        assert docker.startswith(DOCKER_PREFIX)
                        args = shlex.split(docker.removeprefix(DOCKER_PREFIX))
                        if args[:1] == ['exec']: args = args[1:]
                        assert args == ['docker', '--context', 'default', 'image', 'load']
                        expected = prefix + f'''p="$d/{name}"; test -f "$p"; test ! -L "$p"; printf '%s  %s\\n' '{digest}' "$p" | sha256sum -c - >/dev/null; {docker} < "$p" > /dev/null'''
                        assert script == expected
                        if hashlib.sha256(path.read_bytes()).hexdigest() != digest:
                            process.exit(1)
                            return
                        counters['remote_loads'] += 1
                        data = b''
                else:
                    expected = f'''set -eu; d={REMOTE_DIR}; if test -d "$d"; then test ! -L "$d"; find "$d" -maxdepth 1 -type f -name '*.tar' -exec basename {{}} \\;; fi'''
                    assert script == expected
                    data = ''.join(p.name + '\n' for p in sorted(remote_backups.glob('*.tar'))).encode()
            else:
                raise ValueError('SSH fixture rejects unknown command')
            process.stdout.write(data)
            process.exit(0)
        except (AssertionError, ValueError, OSError, TypeError, IndexError):
            counters['rejected'] += 1
            process.exit(2)

    ssh = await asyncssh.create_server(lambda: loopback.Fixture(client.convert_to_public(), counters),
                                      '127.0.0.1', 0, server_host_keys=[server_key],
                                      process_factory=remote, encoding=None, login_timeout=10)
    known_hosts = root / 'known_hosts'
    known_hosts.write_bytes(f'[127.0.0.1]:{ssh.get_port()} '.encode() + server_key.export_public_key('openssh'))
    known_hosts.chmod(0o600)
    proc = None
    try:
        proc = await asyncio.create_subprocess_exec(str(binary), '--db', str(root / 'synthetic.sqlite3'),
                    *loopback.engine_flags(engine, identity, known_hosts),
                    'serve', '--port', '0', '--enable-docker', env=env,
                    stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.STDOUT)
        base, token = await asyncio.wait_for(loopback.startup(proc), 20)
        auth = {'Authorization': f'Bearer {token}', 'Origin': base}
        async with aiohttp.ClientSession(timeout=aiohttp.ClientTimeout(total=40), trust_env=False) as session:
            async def post(path, payload, reject=False):
                async with session.post(base + path, json=payload, headers=auth) as response:
                    reply = await response.json()
                    assert (response.status >= 400) if reject else (200 <= response.status < 300), (path, response.status, reply)
                    return reply

            async def docker(action, host=None, ticket=None, **fields):
                payload = {'host': host, 'op': {'action': action, **fields}}
                if ticket is not None: payload['ticket'] = ticket
                return await post('/api/docker', payload)

            async def run(action, host=None, failure=False, **fields):
                review = await docker(action, host=host, **fields)
                assert review.get('ticket') and not review.get('running'), review
                started = await docker(action, host=host, ticket=review['ticket'], **fields)
                async with asyncio.timeout(40):
                    while started.get('running'):
                        await asyncio.sleep(0.05)
                        started = await docker('status', host=host, job=started['job'])
                assert started['detail'].startswith('Failed. ' if failure else 'Completed. '), started
                return started

            listing = await docker('list')
            assert any(r['id'] == CONTAINER for r in listing['rows']), listing
            assert any(r['id'] == IMAGE for r in listing['rows']), listing
            assert 'synthetic log line' in (await docker('logs', id=CONTAINER))['detail']
            assert 'running' in (await docker('diagnose', id=CONTAINER))['detail'].lower()
            for action in ('start', 'stop', 'restart'):
                await run(action, id=CONTAINER)
            await run('pull', image='synthetic:fixture')
            invalid = {'host': None, 'op': {'action': 'start', 'id': CONTAINER}, 'ticket': 'invalid-ticket'}
            await post('/api/docker', invalid, reject=True)
            reviewed = await docker('start', id=CONTAINER)
            replay_job = await docker('start', id=CONTAINER, ticket=reviewed['ticket'])
            await post('/api/docker', {'host': None, 'op': {'action': 'start', 'id': CONTAINER}, 'ticket': reviewed['ticket']}, reject=True)
            async with asyncio.timeout(10):
                while replay_job.get('running'):
                    await asyncio.sleep(0.05)
                    replay_job = await docker('status', job=replay_job['job'])
            # Interrupt a save after the first real bytes reach the partial file.
            output_dir = root / 'docker-backups'
            blocked = dict(id=BLOCKED, local=True, remote=False)
            consent = await docker('backup', **blocked)
            active = await docker('backup', ticket=consent['ticket'], **blocked)
            async with asyncio.timeout(10):
                while not any(p.stat().st_size for p in output_dir.glob('*.partial')):
                    await asyncio.sleep(.05)
                second = await docker('backup', **blocked)
                denied = await post('/api/docker', {'host': None, 'op': {'action': 'backup', **blocked},
                                   'ticket': second['ticket']}, reject=True)
                assert 'already running' in denied['error']
                result = await docker('cancel', job=active['job'])
                while result['running']:
                    await asyncio.sleep(.05)
                    result = await docker('status', job=active['job'])
                assert result['detail'].startswith('Cancelled.'), result
                assert not list(output_dir.iterdir()), 'Cancelled backup left a file behind'
            await run('backup', id=IMAGE, local=True, remote=False)
            backups = (await docker('backups'))['rows']
            local = next(r for r in backups if r['kind'] == 'local')
            async with session.post(base + '/api/docker/download', json={'file': local['id']}, headers=auth) as response:
                assert response.status == 200
                assert await response.read() == ARCHIVE
            await run('restore', file=local['id'], remote=False)
            local_path = root / 'docker-backups' / local['id']
            assert local_path.is_file(), 'Backups should live beside the isolated database'
            calls_before = events.read_text().count('"load"')
            local_path.write_bytes(b'corrupted synthetic archive')
            failed = await run('restore', file=local['id'], remote=False, failure=True)
            assert 'checksum' in failed['detail'].lower(), failed
            assert events.read_text().count('"load"') == calls_before
            await post('/api/docker/download', {'file': local['id']}, reject=True)
            await post('/api/docker/download', {'file': '../synthetic.sqlite3'}, reject=True)
            host = await post('/api/hosts', dict(name='Synthetic Docker SSH', address='127.0.0.1',
                    port=ssh.get_port(), username='synthetic', folder='', tags=[], pinned=False,
                    **loopback.host_key_login(engine, client)))
            trust = loopback.Trust(engine, session, base, token, server_key)
            endpoint = {key: host[key] for key in ('id', 'address', 'port', 'username')}
            await post('/api/docker', {'host': {**endpoint, 'username': 'other'}, 'op': {'action': 'list'}}, reject=True)
            if engine == 'builtin':
                listing = post('/api/docker', {'host': endpoint, 'op': {'action': 'list'}}, reject=True)
                declined = await trust.first_use(listing, 'docker', 'cancel')
                assert declined['code'] == 'cancelled' and counters['key_validations'] == 0, declined
            listing = await trust.first_use(docker('list', host=endpoint), 'docker')
            assert any(r['id'] == CONTAINER for r in listing['rows'])
            before_local_only = len(list((root / 'docker-backups').glob('*.tar')))
            await run('backup', host=endpoint, id=IMAGE, local=True, remote=False)
            assert len(list((root / 'docker-backups').glob('*.tar'))) == before_local_only + 1
            assert not list(remote_backups.glob('*.tar'))
            local_count = len(list((root / 'docker-backups').glob('*.tar')))
            await run('backup', host=endpoint, id=IMAGE, local=False, remote=True)
            assert len(list((root / 'docker-backups').glob('*.tar'))) == local_count
            remote_row = next(r for r in (await docker('backups', host=endpoint))['rows'] if r['kind'] == 'remote')
            await run('restore', host=endpoint, file=remote_row['id'], remote=True)
            assert counters['remote_loads'] == 1
            update = dict(host=endpoint, id=IMAGE, image='synthetic:fixture', local=True, remote=True)
            await run('update', **update)
            assert counters['pulls'] == 1
            assert len(list((root / 'docker-backups').glob('*.tar'))) == local_count + 1
            assert len(list(remote_backups.glob('*.tar'))) == 2
            copied = next(p for p in (root / 'docker-backups').glob('*.tar') if (remote_backups / p.name).is_file())
            assert copied.read_bytes() == ARCHIVE
            assert (remote_backups / copied.name).read_bytes() == ARCHIVE
            await run('restore', host=endpoint, file=copied.name, remote=False)
            assert counters['remote_loads'] == 2
            # A failed second copy must stop the pull. The valid remote copy remains.
            corrupt_download = True
            await run('update', failure=True, **update)
            assert counters['pulls'] == 1
            assert len(list((root / 'docker-backups').glob('*.tar'))) == local_count + 1
            assert not list((root / 'docker-backups').glob('*.partial'))
            assert len(list(remote_backups.glob('*.tar'))) == 3
            corrupt_download = False
            remote_tag = 'sha256:' + 'e' * 64
            failed = await run('update', failure=True, **update)
            assert 'tag changed' in failed['detail'] and counters['pulls'] == 1
            assert len(list(remote_backups.glob('*.tar'))) == 3
            (remote_backups / remote_row['id']).write_bytes(b'corrupt remote archive')
            await run('restore', host=endpoint, file=remote_row['id'], remote=True, failure=True)
            assert counters['remote_loads'] == 2
            assert counters['key_validations'] > 0 and counters['rejected'] == 0, counters
            await trust.finish(host['id'])
            if stream_probe:
                def peak_rss():
                    status = Path(f'/proc/{proc.pid}/status').read_text()
                    return int(re.search(r'^VmHWM:\s+(\d+)', status, re.MULTILINE)[1]) * 1024

                before = peak_rss()
                await run('backup', id=LARGE, local=True, remote=False)
                after = peak_rss()
                saved, = output_dir.glob(LARGE[7:] + '.*.tar')
                assert saved.stat().st_size == 128 * 1024 * 1024
                print(json.dumps(dict(archive_bytes=saved.stat().st_size,
                                      runtime_peak_before_bytes=before, runtime_peak_after_bytes=after)))
    finally:
        if proc and proc.returncode is None:
            proc.terminate()
            try: await asyncio.wait_for(proc.wait(), 10)
            except TimeoutError:
                proc.kill()
                await proc.wait()
        ssh.close()
        await ssh.wait_closed()


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('binary', type=Path)
    loopback.add_engine_option(parser)
    parser.add_argument('--stream-probe', action='store_true')
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix='rs-termix-docker-') as directory:
        asyncio.run(verify(args.binary.resolve(strict=True), Path(directory), args.ssh_engine, args.stream_probe))
    print(f'[{args.ssh_engine}] Synthetic Docker local/SSH listing, logs, diagnostics, reviewed jobs, large backup, checksum refusal and download passed')


if __name__ == '__main__':
    main()
