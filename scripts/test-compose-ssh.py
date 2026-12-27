#!/usr/bin/env python3
"""Authenticated loopback Compose recovery fixture; never invokes Docker or a shell."""
import argparse
import asyncio
import importlib.util
import json
from pathlib import Path
import shlex
import sys
import tempfile

import aiohttp
import asyncssh
import docker_fixture as runtime

spec = importlib.util.spec_from_file_location('loopback', Path(__file__).with_name('test-loopback.py'))
loopback = importlib.util.module_from_spec(spec)
spec.loader.exec_module(loopback)

IMAGE = 'sha256:' + 'a' * 64
SECOND = 'sha256:' + 'b' * 64
BROKEN = 'sha256:' + 'c' * 64
TAG = 'synthetic:fixture'
FILE = '/srv/synthetic/compose.yaml'
BASE = 'd' * 64
ARCHIVE = b'synthetic-compose-image-archive\n'


class Engine:
    """Closed command interpreter. Unrecognized requests fail the entire fixture."""
    def __init__(self):
        self.id = '1' * 64
        self.image = IMAGE
        self.digest = SECOND
        self.config = BASE
        self.file_hash = 'e' * 64
        self.labels = {}
        self.events = []
        self.rejected = []
        self.fail_backup = False
        self.recreates = 0
        self.tags = {}

    def inspect(self):
        return ('\t'.join([self.id, self.image, 'running', 'unhealthy' if self.image == BROKEN else 'healthy', '0',
                          'fixture', 'app', 'False', json.dumps(self.labels.get('image', TAG)),
                          json.dumps(FILE + (',-' if self.labels else '')), self.config,
                          self.labels.get('io.rs-termix.track', ''),
                          self.labels.get('io.rs-termix.previous', ''),
                          self.labels.get('io.rs-termix.base-hash', '')]) + '\n').encode()

    async def execute(self, process):
        try:
            script = process.command or ''
            if runtime.first_paint(script):
                process.stdout.write(runtime.PAINT)
                process.exit(0)
                return
            words = shlex.split(script)
            if words[:1] == ['exec']:
                words = words[1:]
            if words[:2] in (['/bin/sh', '-c'], ['sh', '-c']):
                assert len(words) == 3
                script = words[2]
            if script.startswith(runtime.GUARD):
                # The only job here is the pull of the reviewed digest.
                pull = ['image', 'pull', 'synthetic@' + self.digest]
                assert script == runtime.step_job(pull), script
                self.events.append(['docker', *runtime.FLAGS, *pull])
                process.stdout.write(b'pulled synthetic image\n')
                process.exit(0)
                return
            script = script.removeprefix('export COMPOSE_REMOVE_ORPHANS=0; ')
            args = shlex.split(script)
            if args[:1] == ['exec']:
                args = args[1:]
            self.events.append(args)
            if args[:1] == ['test']:
                assert args == ['test', '-f', FILE, '&&', 'sha256sum', '<', FILE], args
                data = (self.file_hash + '  -\n').encode()
            else:
                assert args[:3] == ['docker', '--context', 'default'], args
                args = args[3:]
                if args == ['container', 'ls', '--all', '--quiet', '--no-trunc', '--filter', 'label=com.docker.compose.service']:
                    data = (self.id + '\n').encode()
                elif args[:3] == ['container', 'inspect', '--format']:
                    assert len(args) == 5 and args[-1] == self.id, args
                    data = self.inspect()
                elif args == ['buildx', 'imagetools', 'inspect', TAG]:
                    data = ('Digest: ' + self.digest + '\n').encode()
                elif args[:6] == ['container', 'ls', '--all', '--no-trunc', '--filter', 'label=com.docker.compose.project']:
                    # Whole projects are listed beside the services. None here.
                    assert args[6] == '--format' and len(args) == 8, args
                    data = b''
                elif args[:4] == ['image', 'inspect', '--format', '{{json .RepoTags}}']:
                    assert len(args) == 5 and args[4] in (IMAGE, SECOND, BROKEN), args
                    data = b'[]\n'
                elif args[:3] == ['image', 'inspect', '--format']:
                    assert args[3] == '{{.Id}}' and len(args) == 5
                    ref = args[4]
                    assert ref in (IMAGE, SECOND, BROKEN, TAG) or ref.startswith('synthetic@sha256:') or ref.startswith('rs-termix-recovery:'), ref
                    data = ((self.digest if ref == TAG or ref.startswith('synthetic@') else ref if ref.startswith('sha256:') else self.tags[ref]) + '\n').encode()
                elif args[:2] == ['image', 'tag']:
                    assert len(args) == 4 and args[2] in (IMAGE, SECOND, BROKEN) and args[3].startswith('rs-termix-recovery:')
                    self.tags[args[3]] = args[2]
                    data = b''
                elif args[:2] == ['image', 'save']:
                    assert len(args) == 3 and args[2] in (IMAGE, SECOND)
                    if self.fail_backup:
                        process.exit(1)
                        return
                    data = ARCHIVE
                elif args[:6] == ['compose', '-p', 'fixture', '-f', FILE, 'config']:
                    assert args[6:] == ['--hash', 'app'], args
                    data = ('app ' + self.config + '\n').encode()
                elif args[:7] == ['compose', '-p', 'fixture', '-f', FILE, '-f', '-']:
                    assert args[7:] == ['up', '-d', '--no-deps', '--no-build', '--pull', 'never', '--force-recreate', '--wait', '--wait-timeout', '60', '--scale', 'app=1', 'app'], args
                    override = json.loads(await process.stdin.read())['services']
                    assert list(override) == ['app']
                    app = override['app']
                    assert set(app) == {'image', 'labels'}
                    reference = app['image']
                    assert reference in ('synthetic@' + SECOND, 'synthetic@' + BROKEN) or reference in self.tags, reference
                    assert set(app['labels']) == {'io.rs-termix.track', 'io.rs-termix.previous', 'io.rs-termix.base-hash'}
                    assert app['labels']['io.rs-termix.track'] == TAG
                    assert app['labels']['io.rs-termix.base-hash'] == BASE
                    self.recreates += 1
                    self.id = format(self.recreates + 1, '064x')
                    self.image = reference.split('@')[1] if reference.startswith('synthetic@') else self.tags[reference]
                    self.labels = {**app['labels'], 'image': reference}
                    if self.image == BROKEN:
                        process.exit(1)
                        return
                    data = b'healthy\n'
                else:
                    raise AssertionError(args)
            process.stdout.write(data)
            process.exit(0)
        except (AssertionError, ValueError, KeyError, IndexError) as exc:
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
            async with session.post(address + '/api/hosts', json=dict(name='Synthetic Compose SSH', address='127.0.0.1', port=ssh.get_port(), username='synthetic', folder='', tags=[], pinned=False,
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

            async def service():
                rows = (await request({'action': 'compose'}))['rows']
                row, = rows
                assert row['id'] == engine.id and row['file'] == FILE and row['name'] == 'fixture / app', row
                return row

            async def operation(action='deploy'):
                row = await service()
                return {'action': action, 'id': row['id'], 'file': FILE, **({'local': True, 'remote': False} if action == 'deploy' else {})}

            async def reviewed(op, failure=False):
                preview = await request(op)
                assert preview.get('ticket') and not preview['running'], preview
                result = await finish(await request(op, preview['ticket']))
                assert result['detail'].startswith('Failed.' if failure else 'Completed.'), result
                return result

            await trust.first_use(service(), 'docker')
            await reviewed(await operation())
            assert engine.image == SECOND and engine.recreates == 1
            assert (await service())['recovery']
            await reviewed(await operation('rollback'))
            assert engine.image == IMAGE and engine.recreates == 2
            await reviewed(await operation())
            engine.digest = BROKEN
            failed = await reviewed(await operation(), failure=True)
            assert 'rolled back' in failed['detail'].lower(), failed
            assert engine.image == SECOND and engine.recreates == 5
            engine.digest = SECOND
            # Each mutation occurs after review. No pull or recreation may happen.
            for attribute, changed in [('file_hash', 'f' * 64), ('config', 'f' * 64), ('digest', BROKEN), ('id', '9' * 64)]:
                op = await operation()
                preview = await request(op)
                assert preview.get('ticket'), preview
                before = engine.recreates
                pulls = sum(event[3:5] == ['image', 'pull'] for event in engine.events)
                original = getattr(engine, attribute)
                setattr(engine, attribute, changed)
                result = await finish(await request(op, preview['ticket'], allow_error=True))
                setattr(engine, attribute, original)
                assert result.get('rejected') or result['detail'].startswith('Failed.'), (attribute, result)
                assert engine.recreates == before, attribute
                assert sum(event[3:5] == ['image', 'pull'] for event in engine.events) == pulls, attribute
            engine.fail_backup = True
            before = engine.recreates
            await reviewed(await operation(), failure=True)
            assert engine.recreates == before
            assert not list((root / 'docker-backups').glob('*.partial'))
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
    print(f'[{ssh_engine}] Authenticated SSH Compose deploy, manual/automatic rollback, stale review and backup failure checks passed')


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('binary', type=Path)
    loopback.add_engine_option(parser)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix='rs-termix-compose-ssh-') as directory:
        asyncio.run(verify(args.binary.resolve(strict=True), Path(directory), args.ssh_engine))
