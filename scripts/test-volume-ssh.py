#!/usr/bin/env python3
"""Authenticated loopback volume fixture; closed command model, no shell or daemon."""
import argparse
import asyncio
import hashlib
import importlib.util
from pathlib import Path
import re
import shlex
import sys
import tempfile

import aiohttp
import asyncssh

spec = importlib.util.spec_from_file_location('loopback', Path(__file__).with_name('test-loopback.py'))
loopback = importlib.util.module_from_spec(spec)
spec.loader.exec_module(loopback)
PREFIX = 'unset DOCKER_HOST DOCKER_CONTEXT DOCKER_TLS_VERIFY DOCKER_CERT_PATH; '
DIRECTORY = '"$HOME/.local/share/rs-termix/docker-backups"'
SOURCE = 'fixture.data'
ARCHIVE = b'synthetic volume bytes\x00\xff\n' * 10000
VOLUME = 'vol-' + SOURCE.encode().hex()
FILENAME = re.compile(r'vol-[a-f0-9]{2,128}\.[a-f0-9]{64}\.[a-f0-9]{32}\.tar')


def command(args):
    return PREFIX + 'docker --context default' + ''.join(" '" + arg.replace("'", "'\\''") + "'" for arg in args)


def helper(name, restore=False):
    mount = f'type=volume,src={name},dst=/volume,' + ('' if restore else 'readonly,') + 'volume-nocopy'
    args = ['run', '--rm', '--pull=missing', '--network', 'none', '--read-only',
            '--security-opt', 'no-new-privileges', '--mount', mount]
    if restore:
        args += ['-i']
    return args + ['alpine:3.22', 'tar', '-xpf' if restore else '-cpf', '-', '-C', '/volume'] + ([] if restore else ['.'])


class Engine:
    def __init__(self):
        self.volumes = {SOURCE: ARCHIVE}
        self.labels = {}
        self.archives = {}
        self.rejected = []
        self.live = False
        self.restores = 0

    async def direct(self, args, process):
        if args == ['volume', 'ls', '--format', '{{.Name}}\t{{.Driver}}']:
            return ''.join(f'{name}\tlocal\n' for name in self.volumes).encode()
        if args == ['volume', 'ls', '--format', '{{.Name}}']:
            return ''.join(name + '\n' for name in self.volumes).encode()
        if args == ['volume', 'inspect', '--format', '{{.Name}}', SOURCE]:
            return (SOURCE + '\n').encode()
        if args == ['ps', '-q', '--filter', 'volume=' + SOURCE]:
            return b'writer\n' if self.live else b''
        if args[:3] == ['volume', 'create', '--label']:
            assert len(args) == 5 and re.fullmatch('rs-termix.restore=[a-f0-9]{32}', args[3])
            name = args[4]
            assert re.fullmatch('restored-[a-z]+', name), args
            if name not in self.volumes:
                self.volumes[name] = b''
                self.labels[name] = args[3].split('=')[1]
            return (name + '\n').encode()
        if args[:4] == ['volume', 'inspect', '--format', '{{index .Labels "rs-termix.restore"}}']:
            assert len(args) == 5
            return (self.labels[args[4]] + '\n').encode()
        if args == helper(SOURCE):
            return ARCHIVE
        if args[:1] == ['run']:
            mount = args[9]
            name = re.fullmatch('type=volume,src=(restored-[a-z]+),dst=/volume,volume-nocopy', mount)[1]
            assert args == helper(name, True), args
            assert name in self.labels and self.volumes[name] == b''
            data = await process.stdin.read()
            assert data == ARCHIVE
            self.volumes[name] = data
            self.restores += 1
            return b''
        raise AssertionError(args)

    async def execute(self, process):
        try:
            script = process.command or ''
            words = shlex.split(script)
            if words[:1] == ['exec']:
                words = words[1:]
            if words[:2] in (['/bin/sh', '-c'], ['sh', '-c']):
                assert len(words) == 3
                script = words[2]
            if script.startswith(PREFIX):
                args = shlex.split(script[len(PREFIX):])
                assert args[:3] == ['docker', '--context', 'default']
                args = args[3:]
                assert script == command(args), script
                data = await self.direct(args, process)
            elif script.startswith('set -eu;'):
                save = re.search(r'p="\$d/\.([a-f0-9]{32})\.partial";', script)
                match = FILENAME.search(script)
                if save:
                    token = save[1]
                    docker = command(helper(SOURCE))
                    expected = f'''set -eu; umask 077; d={DIRECTORY}; mkdir -p "$d"; test ! -L "$d"; chmod 700 "$d"; p="$d/.{token}.partial"; (set -C; : > "$p"); trap 'rm -f -- "$p"' EXIT HUP INT TERM; {docker} > "$p"; test -s "$p"; h=$(sha256sum "$p"); h=${{h%% *}}; n="{VOLUME}.$h.{token}.tar"; ln "$p" "$d/$n"; printf '%s' "$n"'''
                    assert script == expected, script
                    name = f'{VOLUME}.{hashlib.sha256(ARCHIVE).hexdigest()}.{token}.tar'
                    assert name not in self.archives
                    self.archives[name] = ARCHIVE
                    data = name.encode()
                elif match:
                    name = match[0]
                    prefix = f'set -eu; d={DIRECTORY}; test ! -L "$d"; '
                    download = prefix + f'test -f "$d/{name}"; test ! -L "$d/{name}"; cat "$d/{name}"'
                    if script == download:
                        data = self.archives[name]
                    else:
                        digest = name.split('.')[1]
                        verify = prefix + f'''p="$d/{name}"; test -f "$p"; test ! -L "$p"; printf '%s  %s\\n' '{digest}' "$p" | sha256sum -c - >/dev/null'''
                        if script != verify:
                            destination = re.search(r'type=volume,src=(restored-[a-z]+),dst=', script)[1]
                            assert script == verify + '; ' + command(helper(destination, True)) + ' < "$p"', script
                        if hashlib.sha256(self.archives[name]).hexdigest() != digest:
                            process.exit(1)
                            return
                        if script != verify:
                            assert destination in self.labels and self.volumes[destination] == b''
                            self.volumes[destination] = self.archives[name]
                            self.restores += 1
                        data = b''
                else:
                    expected = f'''set -eu; d={DIRECTORY}; if test -d "$d"; then test ! -L "$d"; find "$d" -maxdepth 1 -type f -name '*.tar' -exec basename {{}} \\;; fi'''
                    assert script == expected, script
                    data = ''.join(name + '\n' for name in self.archives).encode()
            else:
                raise AssertionError(script)
            process.stdout.write(data)
            process.exit(0)
        except (AssertionError, ValueError, KeyError, IndexError, TypeError) as exc:
            self.rejected.append(str(exc))
            process.exit(2)


async def verify(binary, root, ssh_engine):
    engine = Engine()
    home = root / 'home'
    home.mkdir()
    env = loopback.environment(home)
    # A local Docker invocation is always an error, even on a machine with Docker installed.
    bindir = root / 'bin'
    bindir.mkdir()
    blocker = bindir / 'docker'
    blocker.write_text('#!' + sys.executable + '\nraise SystemExit(97)\n')
    blocker.chmod(0o700)
    env['PATH'] = str(bindir) + ':/usr/bin:/bin'
    client = asyncssh.generate_private_key('ssh-ed25519')
    server_key = asyncssh.generate_private_key('ssh-ed25519')
    identity = root / 'identity'
    identity.write_bytes(client.export_private_key('openssh'))
    identity.chmod(0o600)
    counters = {'key_validations': 0}
    ssh = await asyncssh.create_server(lambda: loopback.Fixture(client.convert_to_public(), counters),
        '127.0.0.1', 0, server_host_keys=[server_key], process_factory=engine.execute, encoding=None)
    known = root / 'known_hosts'
    known.write_bytes(f'[127.0.0.1]:{ssh.get_port()} '.encode() + server_key.export_public_key('openssh'))
    known.chmod(0o600)
    proc = None
    try:
        proc = await asyncio.create_subprocess_exec(str(binary), '--db', str(root / 'fixture.sqlite'),
            *loopback.engine_flags(ssh_engine, identity, known), 'serve', '--port', '0',
            '--enable-docker', env=env, stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.STDOUT)
        address, token = await asyncio.wait_for(loopback.startup(proc), 20)
        async with aiohttp.ClientSession(headers={'Authorization': 'Bearer ' + token, 'Origin': address}, trust_env=False) as session:
            async with session.post(address + '/api/hosts', json=dict(name='Synthetic Volume SSH', address='127.0.0.1', port=ssh.get_port(), username='synthetic', folder='', tags=[], pinned=False,
                                    **loopback.host_key_login(ssh_engine, client))) as response:
                assert response.status == 201
                host = await response.json()
            trust = loopback.Trust(ssh_engine, session, address, token, server_key)
            endpoint = {key: host[key] for key in ('id', 'address', 'port', 'username')}

            async def request(op, ticket=None, allow_error=False):
                async with session.post(address + '/api/docker', json={'host': endpoint, 'op': op, 'ticket': ticket}) as response:
                    result = await response.json()
                    if allow_error and response.status >= 400:
                        return {'detail': result.get('error', ''), 'rejected': True}
                    assert response.status == 200, (response.status, result)
                    return result

            async def finish(result):
                async with asyncio.timeout(90):
                    while result.get('running'):
                        await asyncio.sleep(.05)
                        result = await request({'action': 'status', 'job': result['job']})
                return result

            async def reviewed(op, failure=False):
                preview = await request(op)
                assert preview.get('ticket') and not preview['running'], preview
                result = await finish(await request(op, preview['ticket']))
                assert result['detail'].startswith('Failed.' if failure else 'Completed.'), result
                return result

            volumes = await trust.first_use(request({'action': 'volumes'}), 'docker')
            assert volumes['rows'][0]['id'] == SOURCE
            backup = {'action': 'volumebackup', 'name': SOURCE, 'local': False, 'remote': True, 'live': False}
            engine.live = True
            await reviewed(backup, failure=True)
            assert not engine.archives
            await reviewed({**backup, 'live': True})
            engine.live = False
            remote_name, = engine.archives
            assert not list((root / 'docker-backups').glob('*.tar'))
            await reviewed({**backup, 'local': True})
            both_name = next(name for name in engine.archives if name != remote_name)
            assert (root / 'docker-backups' / both_name).read_bytes() == ARCHIVE
            await reviewed({**backup, 'local': True, 'remote': False})
            local_name, = [p.name for p in (root / 'docker-backups').glob('*.tar') if p.name != both_name]
            rows = (await request({'action': 'backups'}))['rows']
            assert sum(row['kind'] == 'vol_local' for row in rows) == 2
            assert sum(row['kind'] == 'vol_remote' for row in rows) == 2
            restore = {'action': 'volumerestore', 'file': remote_name, 'remote': True, 'name': 'restored-remote'}
            await reviewed(restore)
            assert engine.volumes['restored-remote'] == ARCHIVE
            await reviewed(restore, failure=True)
            assert engine.restores == 1
            await reviewed({**restore, 'remote': False, 'file': local_name, 'name': 'restored-local'})
            assert engine.volumes['restored-local'] == ARCHIVE and engine.restores == 2
            engine.archives[remote_name] = b'corrupt remote archive'
            await reviewed({**restore, 'name': 'restored-corrupt'}, failure=True)
            assert 'restored-corrupt' not in engine.volumes
            (root / 'docker-backups' / local_name).write_bytes(b'corrupt local archive')
            await reviewed({**restore, 'remote': False, 'file': local_name, 'name': 'restored-badlocal'}, failure=True)
            assert 'restored-badlocal' not in engine.volumes
            assert engine.restores == 2
            assert counters['key_validations'] > 0
            assert not engine.rejected, engine.rejected
            await trust.finish(host['id'])
    finally:
        if proc is not None and proc.returncode is None:
            proc.terminate()
            try:
                await asyncio.wait_for(proc.wait(), 10)
            except TimeoutError:
                proc.kill()
                await proc.wait()
        ssh.close()
        await ssh.wait_closed()
    print(f'[{ssh_engine}] Authenticated SSH volume backup, live guard, fresh restore and checksum rejection passed')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('binary', type=Path)
    loopback.add_engine_option(parser)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix='rs-termix-volume-ssh-') as directory:
        asyncio.run(verify(args.binary.resolve(strict=True), Path(directory), args.ssh_engine))
