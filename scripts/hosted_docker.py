"""Run a Docker scenario directly and through an isolated, disposable OpenSSH host."""
import asyncio
from contextlib import asynccontextmanager
from dataclasses import dataclass
import filecmp
import os
from pathlib import Path
import pwd
import socket
import sys
import tempfile

import asyncssh


def require_runner():
    if (os.getenv("GITHUB_ACTIONS") != "true"
            or os.getenv("RUNNER_ENVIRONMENT") != "github-hosted"
            or not os.getenv("RUNNER_TEMP") or os.geteuid() == 0):
        raise SystemExit("Requires an unprivileged disposable GitHub-hosted runner")


@dataclass
class Server:
    home: Path
    port: int
    username: str

    def flags(self):
        return ["--identity-file", str(self.home / "client"),
                "--known-hosts", str(self.home / "known_hosts")]

    async def profile(self, client, address):
        data = dict(name="Disposable Docker", address="127.0.0.1", port=self.port,
                    username=self.username, folder="", tags=[], pinned=False)
        async with client.post(address + "/api/hosts", json=data) as response:
            assert response.status == 201, response.status
            host = await response.json()
        return {key: host[key] for key in ("id", "address", "port", "username")}

    def check_copy(self, root, name):
        local = root / "docker-backups" / name
        remote = self.home / ".local/share/rs-termix/docker-backups" / name
        assert remote.stat().st_size > 0
        assert filecmp.cmp(local, remote, shallow=False)


@asynccontextmanager
async def loopback_server():
    require_runner()
    with tempfile.TemporaryDirectory(dir=os.environ["RUNNER_TEMP"]) as directory:
        home = Path(directory)
        username = pwd.getpwuid(os.getuid()).pw_name
        with socket.socket() as sock:
            sock.bind(("127.0.0.1", 0))
            port = sock.getsockname()[1]
        server = Server(home, port, username)
        host = asyncssh.generate_private_key("ssh-ed25519")
        client = asyncssh.generate_private_key("ssh-ed25519")
        for name, key in [("host", host), ("client", client)]:
            (home / name).write_bytes(key.export_private_key("openssh"))
            (home / name).chmod(0o600)
        known = home / "known_hosts"
        known.write_bytes(f"[127.0.0.1]:{port} ".encode() + host.export_public_key("openssh"))
        (home / "authorized_keys").write_bytes(
            b'from="127.0.0.1",restrict ' + client.export_public_key("openssh"))
        # No system config, user keys, agent, root privileges or persistent daemon.
        config = home / "sshd_config"
        config.write_text(f"""ListenAddress 127.0.0.1
Port {port}
PidFile {home}/pid
HostKey {home}/host
AuthorizedKeysFile {home}/authorized_keys
AllowUsers {username}@127.0.0.1
AuthenticationMethods publickey
PasswordAuthentication no
KbdInteractiveAuthentication no
UsePAM no
DisableForwarding yes
PermitTTY no
PermitUserRC no
SetEnv HOME={home} PATH=/usr/local/bin:/usr/bin:/bin
LogLevel ERROR
""")
        proc = await asyncio.create_subprocess_exec(
            "/usr/sbin/sshd", "-D", "-e", "-f", str(config),
            env={"HOME": str(home), "PATH": "/usr/local/bin:/usr/bin:/bin"})
        try:
            # Prove authentication, host trust and the isolated backup home
            # before allowing any operation against the disposable engine.
            async with asyncio.timeout(15):
                while True:
                    if proc.returncode is not None:
                        raise RuntimeError("Test sshd did not start")
                    try:
                        async with asyncssh.connect(
                            "127.0.0.1", port, username=username, client_keys=[client],
                            agent_path=None, config=None, known_hosts=str(known)
                        ) as ssh:
                            check = await ssh.run('printf "%s" "$HOME"', check=True)
                            assert check.stdout == str(home), "Unexpected backup directory"
                            break
                    except ConnectionRefusedError:
                        await asyncio.sleep(.1)
            yield server
        finally:
            if proc.returncode is None:
                proc.terminate()
            await asyncio.wait_for(proc.wait(), 10)


def run_both(exercise):
    require_runner()
    binary = Path(sys.argv[1]).resolve(strict=True)

    async def run():
        print("Running directly on the disposable engine", flush=True)
        with tempfile.TemporaryDirectory(prefix="rs-termix-local-") as directory:
            await exercise(binary, directory, None)
        print("Running through an authenticated saved SSH profile", flush=True)
        async with loopback_server() as server:
            with tempfile.TemporaryDirectory(prefix="rs-termix-ssh-") as directory:
                await exercise(binary, directory, server)

    asyncio.run(run())
