#!/usr/bin/env python3
"""Real, offline Terraform/Ansible project API checks using disposable local data.

Run with an existing binary and installed terraform/ansible-playbook on PATH:
  python -B scripts/test-projects.py target/debug/rs-termix
All state, credentials directories and modified files live under one temp directory.
No cloud providers, SSH hosts, downloads, release operations or system changes.
"""
import argparse
import asyncio
import base64
import json
import os
from pathlib import Path
import re
import shutil
import signal
import sys
import tempfile
import time

import aiohttp


SECRET = "PROJECT_FIXTURE_SECRET_DO_NOT_EXPOSE_95177"
GIT_HEADER = "Authorization: Basic " + base64.b64encode(f"x-access-token:{SECRET}".encode()).decode()


def install_git_fixture(root, env):
    """Stand in for Git. No repositories, tokens or network connections are needed."""
    tools = root / "bin"
    tools.mkdir()
    git = tools / "git"
    git.write_text(f"""#!{sys.executable}
import os
from pathlib import Path
import sys

args = sys.argv[1:]
env = os.environ
assert env.get("GIT_TERMINAL_PROMPT") == "0"
assert env.get("GIT_CONFIG_NOSYSTEM") == "1"
assert env.get("GIT_ALLOW_PROTOCOL") == "https"
assert "RS_TERMIX_PROJECTS_GITHUB_TOKEN" not in env
assert "RS_TERMIX_GITHUB_TOKEN" not in env
assert "http.followRedirects=false" in args and "credential.helper=" in args
assert "clone" in args and "--depth=1" in args and "--no-recurse-submodules" in args
assert {SECRET!r} not in repr(args) and {GIT_HEADER!r} not in repr(args)
assert args[-3] == "--"
if args[-2] == "https://github.com/test_fixture/private.git":
    assert env.get("GIT_CONFIG_COUNT") == "1"
    assert env.get("GIT_CONFIG_KEY_0") == "http.https://github.com/.extraheader"
    assert env.get("GIT_CONFIG_VALUE_0") == {GIT_HEADER!r}
    assert args[-5:-3] == ["--branch", "staging/blue"]
else:
    assert args[-2] == "https://github.com/test_fixture/another.git"
    assert "--branch" not in args
    assert "GIT_CONFIG_COUNT" not in env and {GIT_HEADER!r} not in env.values()
output = Path(args[-1])
assert output.parent == Path.cwd() and output.stat().st_mode & 0o077 == 0
(output / "main.tf").write_text("# git fixture")
""")
    git.chmod(0o700)
    env.update(PATH=str(tools) + os.pathsep + env["PATH"],
               RS_TERMIX_PROJECTS_GITHUB_REPO="test_fixture/private",
               RS_TERMIX_PROJECTS_GITHUB_TOKEN=SECRET,
               RS_TERMIX_GITHUB_TOKEN="separate-profile-sync-fixture")


def environment(home):
    env = {key: os.environ[key] for key in ("PATH", "SystemRoot") if key in os.environ}
    env.update(HOME=str(home), USERPROFILE=str(home), TMPDIR=str(home), LANG="C.UTF-8", LC_ALL="C.UTF-8",
               XDG_CONFIG_HOME=str(home / "config"), XDG_DATA_HOME=str(home / "data"),
               XDG_CACHE_HOME=str(home / "cache"))
    return env


async def startup(proc):
    while True:
        line = await proc.stdout.readline()
        if not line:
            raise RuntimeError("Runtime exited before startup URL")
        match = re.search(rb"http://127\.0\.0\.1:(\d+)/?#token=([A-Za-z0-9-]+)", line)
        if match:
            return f"http://127.0.0.1:{int(match[1])}", match[2].decode("ascii")


async def verify(binary, root):
    home = root / "home"
    project = root / "project"
    home.mkdir()
    project.mkdir()
    marker = root / "ansible-marker"
    main = '''variable "fixture_secret" {
  type = string
  sensitive = true
}
resource "terraform_data" "fixture" { input = var.fixture_secret }
output "hidden" {
  value = terraform_data.fixture.output
  sensitive = true
}
'''
    (project / "main.tf").write_text(main)
    (project / "fixture.auto.tfvars").write_text(f'fixture_secret = "{SECRET}"\n')
    inventory = "[fixture]\nlocalhost ansible_connection=local\n"
    (project / "hosts.ini").write_text(inventory)
    play = f'''- name: Synthetic local fixture
  hosts: all
  gather_facts: false
  tasks:
    - name: Secret output must remain private
      ansible.builtin.debug:
        msg: "{SECRET}"
      no_log: true
    - name: Create disposable marker
      ansible.builtin.copy:
        dest: "{marker}"
        content: "synthetic fixture\\n"
        mode: '0600'
'''
    (project / "play.yml").write_text(play)
    env = environment(home)
    install_git_fixture(root, env)
    proc = await asyncio.create_subprocess_exec(
        str(binary), "--db", str(root / "synthetic.sqlite3"),
        "serve", "--port", "0", "--enable-projects",
        env=env, stdout=asyncio.subprocess.PIPE,
        stderr=asyncio.subprocess.STDOUT, start_new_session=True)
    try:
        base, token = await asyncio.wait_for(startup(proc), 20)
        # Drain privately: stdout can contain the bearer token and is never printed.
        async def drain():
            while await proc.stdout.read(8192):
                pass
        draining = asyncio.create_task(drain())
        async with aiohttp.ClientSession(timeout=aiohttp.ClientTimeout(total=30), trust_env=False) as session:
            auth = {"Authorization": f"Bearer {token}", "Origin": base}

            async def api(body, reject=False, headers=None, scan=True):
                async with session.post(base + "/api/projects", json=body,
                                        headers=auth if headers is None else headers) as response:
                    result = await response.json()
                    if scan:
                        assert SECRET not in json.dumps(result), "Secret escaped redacted API projection"
                        assert GIT_HEADER not in json.dumps(result), "Git credentials escaped"
                    if reject:
                        assert response.status >= 400, f"Expected rejection for {body['action']}"
                    else:
                        assert response.status == 200, f"{body['action']}: HTTP {response.status}: {result}"
                    return result

            await api({"action": "recent"}, reject=True, headers={})
            private = await api(dict(action="connect", source="test_fixture/private", branch="staging/blue"))
            other = await api(dict(action="connect", source="https://github.com/test_fixture/another.git"))
            assert private["source"] != other["source"]
            for checkout in (private, other):
                assert checkout["files"] == ["main.tf"]
                assert Path(checkout["source"]).parent == root / "projects"
                assert (await api(dict(action="read", project=checkout["project"], file="main.tf")))["text"] == "# git fixture"
            recent = (await api(dict(action="recent")))["recent"]
            assert set(recent) == {private["source"], other["source"]}
            connected = await api({"action": "connect", "source": str(project)})
            pid = connected["project"]
            assert "main.tf" in connected["files"] and "play.yml" in connected["files"]

            async def read(file):
                return await api(dict(action="read", project=pid, file=file), scan=False)

            async def fields(action, file="main.tf", **options):
                current = await read(file)
                return dict(action=action, project=pid, file=file, revision=current["revision"],
                            **options)

            async def review(body):
                result = await api(body)
                assert result.get("ticket") and result.get("detail"), "Missing independent review ticket"
                assert not result.get("running"), "Review unexpectedly executed a tool"
                return {**body, "ticket": result["ticket"]}

            async def finish(approved):
                begun = time.monotonic()
                started = await api(approved)
                assert started.get("job"), f"Missing execution job: {started}"
                while True:
                    result = await api(dict(action="status", job=started["job"]))
                    if not result.get("running"):
                        assert result.get("detail", "").startswith("Completed."), result.get("detail")
                        print(f"  {approved['action']}: {(time.monotonic() - begun) * 1000:.0f} ms")
                        return result
                    assert time.monotonic() - begun < 120, "Project job timeout"
                    await asyncio.sleep(0.1)

            async def run(action, file="main.tf", **options):
                return await finish(await review(await fields(action, file, **options)))

            refused = await api(await fields("init"), reject=True)
            assert refused["error"] == "Confirm project trust before running any tool", refused
            trust = await api(dict(action="trust", project=pid, on=True))
            assert trust["trusted"] is True and trust["project"] == pid, trust
            # Trusted now, so this is refused for the missing plan.
            refused = await api(await fields("apply"), reject=True)
            assert refused["error"].startswith("Project, tool or options changed"), refused
            await run("init")
            await run("validate")
            planned = await run("plan")
            assert any(c["action"] == "create" for c in planned["changes"]), planned
            assert "create 1" in (await api(dict(action="ai", project=pid, file="main.tf",
                                                revision=(await read("main.tf"))["revision"],
                                                job=planned["job"])))["prompt"]
            # Replacing the plan on disk after review must not trigger a replan or apply.
            apply = await review(await fields("apply"))
            plan, = home.glob("rs-termix-plan-*/plan")
            assert plan.parent.stat().st_mode & 0o077 == 0
            plan.write_bytes(b"substituted fixture")
            await api(apply, reject=True)
            assert not (project / "terraform.tfstate").exists()
            await run("plan")
            assert not plan.exists()
            apply = await review(await fields("apply"))
            # Any source modification must invalidate the reviewed plan.
            (project / "main.tf").write_text(main + "\n# changed outside editor\n")
            await api(apply, reject=True)
            assert not (project / "terraform.tfstate").exists(), "Stale plan changed state"
            await run("plan")
            apply = await review(await fields("apply"))
            applied = await finish(apply)
            assert (project / "terraform.tfstate").is_file()
            assert not list(home.glob("rs-termix-plan-*/plan"))
            await api(apply, reject=True)
            await api(dict(action="ai", project=pid, file="main.tf",
                           revision=(await read("main.tf"))["revision"], job=applied["job"]))
            # Save is a separate reviewed action, guarded by the original revision.
            current = await read("main.tf")
            save = dict(action="save", project=pid, file="main.tf", revision=current["revision"],
                        text=current["text"] + "# saved by synthetic test\n")
            approved = await review(save)
            saved = await api(approved)
            assert saved["revision"] != current["revision"]
            await api(approved, reject=True)
            options = dict(inventory="hosts.ini", limit="all", tags="")
            await api(await fields("run", "play.yml", **options), reject=True)
            await run("syntax", "play.yml", **options)
            await run("check", "play.yml", **options)
            assert not marker.exists(), "Check unexpectedly created marker"
            await api(await fields("run", "play.yml", **{**options, "tags": "other"}), reject=True)
            ansible = await review(await fields("run", "play.yml", **options))
            (project / "hosts.ini").write_text(inventory + "# changed externally\n")
            await api(ansible, reject=True)
            assert not marker.exists(), "Stale inventory executed playbook"
            await run("check", "play.yml", **options)
            ansible = await review(await fields("run", "play.yml", **options))
            result = await finish(ansible)
            assert marker.read_text() == "synthetic fixture\n"
            assert any(c["name"] == "changed" and int(c["action"]) > 0 for c in result["changes"])
            await api(ansible, reject=True)
            # A successful process with zero matched hosts must never authorize run.
            empty = await review(await fields("check", "play.yml", inventory="hosts.ini", limit="missing_fixture_group"))
            started = await api(empty)
            deadline = time.monotonic() + 120
            while True:
                result = await api(dict(action="status", job=started["job"]))
                if not result.get("running"):
                    assert result["detail"].startswith("Failed."), result
                    break
                assert time.monotonic() < deadline
                await asyncio.sleep(0.1)
        print("PASS: simulated GitHub credentials, real offline Terraform and local Ansible, review, trust, stale guards, replay, save, AI and redaction")
    finally:
        if proc.returncode is None:
            os.killpg(proc.pid, signal.SIGTERM)
            try:
                await asyncio.wait_for(proc.wait(), 5)
            except asyncio.TimeoutError:
                os.killpg(proc.pid, signal.SIGKILL)
                await proc.wait()
        if "draining" in locals():
            await draining


def main():
    parser = argparse.ArgumentParser(description=__doc__)
    parser.add_argument("binary", type=Path)
    args = parser.parse_args()
    for executable in ("terraform", "ansible-playbook"):
        if not shutil.which(executable):
            parser.error(f"Install {executable} in the isolated test PATH first")
    with tempfile.TemporaryDirectory(prefix="rs-termix-projects-") as directory:
        asyncio.run(verify(args.binary.resolve(), Path(directory)))


if __name__ == "__main__":
    main()
