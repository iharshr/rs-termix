#!/usr/bin/env python3
"""Synthetic local key attachment integration; requires requirements-test.txt.
No real identities, agent, credentials, sync, or external hosts are used.
"""
import argparse
import asyncio
import importlib.util
import json
import os
from pathlib import Path
import signal
import tempfile

import aiohttp
import asyncssh

spec = importlib.util.spec_from_file_location('loopback', Path(__file__).with_name('test-loopback.py'))
fixture = importlib.util.module_from_spec(spec)
spec.loader.exec_module(fixture)


async def verify(binary, root, engine):
    home, remote = root / 'home', root / 'remote'
    home.mkdir()
    remote.mkdir()
    env = fixture.environment(home)
    # environment() deliberately excludes agent sockets, DBus/keyring and credentials.
    keys = [asyncssh.generate_private_key('ssh-ed25519'), asyncssh.generate_private_key('ssh-rsa', key_size=2048)]
    secrets = [keys[0].export_private_key('openssh').decode(), keys[1].export_private_key('pkcs1-pem').decode()]
    server_key = asyncssh.generate_private_key('ssh-ed25519')
    listeners, counters = [], []
    for key in keys:
        count = {'key_validations': 0, 'shells': 0, 'commands': []}
        counters.append(count)
        listeners.append(await asyncssh.create_server(
            lambda key=key, count=count: fixture.Fixture(key.convert_to_public(), count), '127.0.0.1', 0,
            server_host_keys=[server_key], encoding=None,
            process_factory=lambda process, count=count: fixture.echo(process, count),
            sftp_factory=lambda channel: asyncssh.SFTPServer(channel, chroot=str(remote)), login_timeout=5))
    known = root / 'known_hosts'
    known.write_bytes(b''.join(f'[127.0.0.1]:{l.get_port()} '.encode() + server_key.export_public_key('openssh') for l in listeners))
    database = root / 'synthetic.sqlite3'
    proc = None
    try:
        proc = await asyncio.create_subprocess_exec(str(binary), '--db', str(database),
            *fixture.engine_flags(engine, known_hosts=known), 'serve', '--port', '0', '--enable-terminal', env=env,
            stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.STDOUT, start_new_session=True)
        base, token = await asyncio.wait_for(fixture.startup(proc), 15)
        auth = {'Authorization': f'Bearer {token}', 'Origin': base, 'X-Rs-Termix-Request': '1'}
        async with aiohttp.ClientSession(timeout=aiohttp.ClientTimeout(total=15), trust_env=False) as session:
            async def request(method, path, body=None, expected=200):
                async with session.request(method, base + path, json=body, headers=auth) as response:
                    raw = await response.read()
                    for secret in secrets:
                        assert secret.encode() not in raw and secret.splitlines()[1].encode() not in raw, 'API exposed private key'
                    assert response.status == expected, f'Unexpected HTTP status for {method} {path}: {response.status}'
                    return json.loads(raw)

            trust = fixture.Trust(engine, session, base, token, server_key)

            def profile(index):
                return dict(name=f'Synthetic identity {index}', address='127.0.0.1', port=listeners[index].get_port(),
                            username='synthetic', folder='', tags=['synthetic'], pinned=False)

            async def login(host, first=False):
                fields = dict(host_id=host['id'], address=host['address'], port=host['port'], username=host['username'],
                              protocol='sftp', password='', data='', replace=False, action='list', path='/')
                listing = request('POST', '/api/files', fields)
                await (trust.first_use(listing, 'files') if first else listing)
                ticket = await request('POST', '/api/terminal-ticket', {'hostId': host['id'], 'expected': {
                    key: host[key] for key in ('address', 'port', 'username')}})
                async with session.ws_connect(base.replace('http:', 'ws:') + '/api/terminal/' + host['id'], headers={'Origin': base}) as ws:
                    await ws.send_str(ticket['ticket'])
                    await fixture.receive_until(ws, b'fixture-ready')

            await request('POST', '/api/hosts', {**profile(0), 'privateKey': 'malformed synthetic key'}, expected=400)
            assert await request('GET', '/api/hosts') == [], 'Invalid key created profile'
            # Actual Termix import: profile-only first, then opt-in reimport repairs
            # the same targets with a linked RSA PEM and an inline OpenSSH key.
            export = {'userData': {'sshHosts': [
                {**profile(0), 'key': secrets[0]},
                {**profile(1), 'credentialId': 17}],
                'sshCredentials': [{'id': 17, 'username': 'synthetic', 'privateKey': secrets[1]}]}}
            async def migrate(apply=False, include_keys=False):
                path = f'/api/import/termix?apply={str(apply).lower()}&include_keys={str(include_keys).lower()}'
                async with session.post(base + path, data=json.dumps(export), headers={**auth, 'Content-Type': 'application/json'}) as response:
                    raw = await response.read()
                    assert response.status == 200
                    assert all(secret.splitlines()[1].encode() not in raw for secret in secrets)
                    return json.loads(raw)
            preview = await migrate(include_keys=True)
            assert preview['keys_new'] == 2
            assert await request('GET', '/api/hosts') == []
            await migrate(apply=True)
            hosts = await request('GET', '/api/hosts')
            assert len(hosts) == 2 and not any(h['hasPrivateKey'] for h in hosts)
            preview = await migrate(include_keys=True)
            assert preview['keys_matching'] == 2 and len(preview['hosts']) == 0
            await migrate(apply=True, include_keys=True)
            hosts = sorted(await request('GET', '/api/hosts'), key=lambda h: h['port'] != listeners[0].get_port())
            for host in hosts:
                assert host['hasPrivateKey']
                await login(host, first=True)  # Trust belongs to an address and port.
            repeat = await migrate(apply=True, include_keys=True)
            assert repeat['keys_existing'] == 2 and repeat['keys_matching'] == 0
            listed = await request('GET', '/api/hosts')
            assert len(listed) == 2 and all(h['hasPrivateKey'] for h in listed)
            # Inspect a live database and CLI while the keys are still attached.
            cli = await asyncio.create_subprocess_exec(str(binary), '--db', str(database), 'hosts', env=env,
                stdout=asyncio.subprocess.PIPE, stderr=asyncio.subprocess.PIPE)
            out, err = await cli.communicate()
            assert cli.returncode == 0, 'CLI host listing failed'
            for secret in secrets:
                body = secret.splitlines()[1].encode()
                assert secret.encode() not in out + err and body not in out + err, 'CLI exposed key'
                for path in root.glob('synthetic.sqlite3*'):
                    assert body not in path.read_bytes(), 'Database contains cleartext key'
            # Assign the first identity to the second server: authentication must fail.
            wrong = await request('PUT', '/api/hosts/' + hosts[1]['id'], {**profile(1), 'privateKey': secrets[0]})
            before = counters[1]['key_validations']
            fields = dict(host_id=wrong['id'], address=wrong['address'], port=wrong['port'], username=wrong['username'],
                          protocol='sftp', password='', data='', replace=False, action='list', path='/')
            async with session.post(base + '/api/files', json=fields, headers=auth) as response:
                assert response.status >= 400, 'Wrong identity authenticated'
                reply = await response.json()
                assert engine == 'system' or reply['code'] == 'auth-failed', reply
            assert counters[1]['key_validations'] == before, 'Wrong key accepted'
            restored = await request('PUT', '/api/hosts/' + wrong['id'], {**profile(1), 'privateKey': secrets[1]})
            await login(restored)
            removed = await request('PUT', '/api/hosts/' + hosts[0]['id'], {**profile(0), 'removePrivateKey': True})
            assert not removed['hasPrivateKey'], 'Remove retained identity'
            cleared = await request('PUT', '/api/hosts/' + restored['id'], {**profile(1), 'username': 'other-synthetic'})
            assert not cleared['hasPrivateKey'], 'Endpoint edit retained identity'
            await request('GET', '/api/hosts')
            for host in hosts:
                await trust.finish(host['id'])
        print(f'[{engine}] Synthetic Ed25519/RSA identities: terminal, SFTP, retention, replacement, isolation, removal and endpoint clearing passed')
    finally:
        if proc and proc.returncode is None:
            os.killpg(proc.pid, signal.SIGTERM)
            try:
                await asyncio.wait_for(proc.wait(), 5)
            except asyncio.TimeoutError:
                os.killpg(proc.pid, signal.SIGKILL)
                await proc.wait()
        for listener in listeners:
            listener.close()
            await listener.wait_closed()


if __name__ == '__main__':
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument('binary', type=Path)
    fixture.add_engine_option(parser)
    args = parser.parse_args()
    with tempfile.TemporaryDirectory(prefix='rs-termix-identity-') as directory:
        asyncio.run(asyncio.wait_for(verify(args.binary.resolve(strict=True), Path(directory), args.ssh_engine), 90))
