# Docker from rs-termix

Opening rs-termix does not probe Docker or contact saved servers. Open **Docker** in the sidebar when you want to inspect an engine. The desktop and browser screens use mostly the same names. This guide gives the desktop name or behaviour where it differs.

The 0.4.0 screens have not been used against a real Docker or Podman engine. They were tested on Linux with stand-in engines. Windows and macOS code was linted and never run.

## Start

The desktop needs no switch. For the browser, start the runtime with Docker allowed and open the private link printed in the terminal.

```sh
rs-termix serve --enable-docker
```

The preview listens on loopback. `--enable-docker` is separate from `--enable-terminal`, `--enable-vpn` and `--enable-projects`. Container shells and Docker logs and statistics need only `--enable-docker`. Keep the link private. A Docker session can change containers on this machine and on reachable saved hosts.

## Choose where Docker runs

Choose **This device** or a saved host in **Docker runtime**.

| Target | Where the Docker CLI runs | Preparation |
| --- | --- | --- |
| This device on desktop | The computer running rs-termix | Check that `docker info` succeeds under the same OS account |
| This device in the browser | The computer running `rs-termix serve`, which may differ from the browser | Check the CLI and permissions there |
| Saved SSH profile | The selected server | Check `docker info` in that account. A host on system OpenSSH needs a confirmed host key and noninteractive authentication |

The [built-in engine](../README.md#connect-to-a-server) can ask for host key trust or a password when you open the screen. The workstation then needs no Docker or SSH client. `--identity-file PATH` and `--known-hosts PATH` go before the subcommand. The remote account needs a POSIX shell with a clean, noninteractive startup. Server-side archives use `sha256sum`, `ln`, `find` and `basename`. Authenticate to private registries on the machine that pulls.

## Choose an engine

rs-termix looks for the `docker` CLI, then `podman`, on `PATH` and in the usual install locations. By default it follows `DOCKER_HOST`, `DOCKER_CONTEXT` or the current context of the account. A `docker` command that reports itself as Podman is treated as Podman.

The **Engine** button shows the engine in use and its version. Its menu lists other Docker contexts and sockets that were found, such as rootless Docker, a Podman socket, Docker Desktop, Colima and Rancher Desktop. The choice is saved on this device for each target and is not synced.

- A context that uses `ssh://` is refused. Select the saved host instead.
- An engine reached over TCP without TLS shows **Unencrypted connection**.
- The Podman CLI uses its own configuration, so no other engine can be chosen with it. A Podman machine reached over SSH is refused. Set `CONTAINER_HOST` to its API socket instead.

Docker access can grant broad control of a host. rs-termix does not run sudo, add groups or open a daemon port. Read the [Docker access precautions](INFRASTRUCTURE.md#1--docker-on-this-computer-and-over-ssh) first.

## The screen

The tabs are **Containers**, **Images**, **Volumes**, **Networks**, **Compose** and **Backups**. Each has a **Filter** box. A list is read when its tab is shown. The browser also reads it about every 10 seconds while it is on screen. The desktop has no timed refresh: it reads again after your clicks and when a job ends. **Refresh** reads it now.

When there is no engine to talk to, the screen names the cause, such as a missing CLI, a stopped daemon or denied socket access. It offers another engine it found, or a command to copy, and **Retry**. The desktop shows one button for the fix, and **Refresh** tries again. Other failures quote a short, redacted line from Docker. A failed log read quotes no container output.

## What runs at once and what asks first

These run in one click:

- **Start**, **Stop**, **Restart**, **Pause**, **Unpause** and **Rename…** of a container, and **Start**, **Stop** and **Restart** of selected containers
- **Pull image** (**Pull** on desktop), **New network…**
- On a Compose project, **Start**, **Restart**, **Stop**, **Pull** and **Forget**

These ask first:

| Action | What the question says or needs |
| --- | --- |
| **Kill…** | The container stops at once and unsaved data can be lost |
| **Remove…** of a container | Named volumes and images are kept. A running one is stopped first. **Also delete its anonymous volumes** is unticked |
| **Remove…** of an image or a network | Names the image or network. Built-in networks cannot be removed |
| **Remove…** of a volume | Type the volume name |
| **Up…** of a Compose project | Lists the files to trust. Changed containers are recreated |
| **Down…** of a Compose project | Lists what goes. Volumes are kept unless you tick the box, which then names them |
| **Clean up…** | Lists exactly what will be removed. Volumes need a second tick |
| Backup, restore, update, **Delete…** of an archive | A review of the engine, the object and the destination |

A review is valid for 10 minutes and once. It is made again if the engine changes. rs-termix does not retry a failed operation, and Docker may already have accepted it, so check the engine before running it again.

Long operations become a job shown beside the heading with **Cancel operation** (**Cancel job** on desktop). After 5 minutes without progress it offers **Keep waiting**. A job that changes an object blocks another one on the same object. Job history lasts only in the current runtime.

## Containers, logs and shells

Containers are grouped by Compose project, running first. **Running only** hides the rest. In the browser a running row shows its CPU and memory; on desktop they are under **Stats**.

**Logs** opens the side panel. In the browser you can also select the container.

- **Logs** has **Follow**, **Pause**, **Timestamps**, a tail of the last 100, 500, 1,000 or 5,000 lines, a stream choice (all, standard output, errors), search with **Match case**, **Copy** and **Save…**. The last 10,000 lines are kept in the page. The desktop has no **Follow** or **Match case**: it follows new lines until you scroll up, and its buttons include **Copy**, **Save…** and **Reconnect**. It keeps at most 10,000 lines or 4 MiB and draws the last 1,000 that match. Treat output as sensitive.
- One SSH host can have logs open for at most 20 containers at a time. A project log view shows the first 20.
- **Stats** shows CPU, memory, network and disk charts for a running container, about the last five minutes.
- **Inspect** shows image, command, ports, mounts, networks, limits, labels, environment and raw JSON. Environment values are masked until you press **Show values**. In the browser, **Copy JSON** copies what is shown.
- **Terminal** opens a shell in a running container as a workspace tab. **New shell** takes an optional **User** and **Program**; without them it uses the image's user and `bash` or `sh`. A container shell never reconnects by itself.

**Diagnose with AI** puts a short summary in the [assistant](AI-MCP.md): state, exit code, restart count, out-of-memory flag and health. It leaves out the name, ID, host, environment and logs. Nothing is sent until you press **Send prompt**. The assistant cannot run Docker commands.

## Images and pulls

**Pull image** (**Pull** on desktop) downloads a reference. It does not create or replace a container. Running containers keep their image until they are recreated.

Choose where backups go under **Save backups to**: the computer running rs-termix, the selected SSH server, or both. On desktop these are **On workstation** and **On remote server**, beside **Backups go**. **Back up image** saves one image by its ID. **Back up & pull** appears for a tagged image. It saves the image, verifies the copies, checks that the tag has not moved and then pulls. A failed copy stops the pull. Another Docker client can still race the last check.

## Compose projects

**Compose** lists projects found from container labels. **Open Compose file…** adds one from an absolute path on the target and asks the **Up…** question. A project whose files are not known has no **Up**. The target needs Docker Compose with `config --hash` and `up --wait`, and the Buildx plugin for registry checks.

### Update one service

A service can be updated if it has one replica from a single trusted `.yaml` or `.yml` file. A digest-pinned image, a one-off container and a multi-file project cannot.

1. Choose a backup destination.
2. Tick **I trust this exact Compose file for** the service (**I trust this file** on desktop). A Compose file can run code and mount host files.
3. Press **Back up & update** and approve the review. rs-termix rechecks the target and the registry digest, tags the running image for recovery, saves a verified copy, pulls the reviewed digest and recreates only that service. The original file is not changed.
4. It waits for health, from 60 seconds up to 10 minutes depending on the health check, then looks again after three seconds. Without a health check it can only confirm that the process stayed up.

If verification fails, rs-termix attempts to restore the previous image. **Roll back** on a later visit asks again. Recovery tags named `rs-termix-recovery:<image-id>` stay on the engine until you remove them. After a lost connection the update signs in once more without prompting to attempt the rollback. **An image rollback does not revert database migrations or volume writes.** Back up data separately.

## Volumes, backups and restore

**Back up volume** needs the containers that use the volume to be stopped, unless you tick **Allow live volume backup**. A live copy can be inconsistent. Databases need their own dump. The backup runs a temporary `alpine:3.22` helper with no network and a read-only source. Docker may download it.

**Backups** lists archives. **Restore image** loads an image without recreating containers. **Restore to new volume…** asks for a new name and never overwrites a volume. A failed restore can leave a partial volume, which the screen offers to remove. **Delete…** removes one archive. For a copy kept on the computer running rs-termix, **Download archive** in the browser downloads it and **Save as…** on desktop writes it where you choose.

| Copy | Storage |
| --- | --- |
| Computer running rs-termix | `docker-backups/` beside the SQLite file |
| SSH server | `$HOME/.local/share/rs-termix/docker-backups/` of the SSH account |

Limits:

- **Archives are unencrypted.** Keep the directories private.
- There are no quotas, schedules or sync for archives. A warning is shown when free space looks too small.
- Volume names are at most 64 ASCII letters, digits, `.`, `_` and `-`, starting with a letter or digit.
- Bind mounts, driver-specific snapshots, extended filesystem metadata and database dumps are not covered.
- The SHA-256 in the file name is checked before loading. Keep the name. It detects damage, not a replaced archive, so load only trusted files.
- Verify a restored volume before an application uses it. rs-termix does not switch mounts.

## Clean up

**Clean up…** shows stopped containers, images without a tag, unused images, unused networks, the Docker build cache and unused volumes. Unused images, build cache and volumes are not selected at first. **Review…** lists exactly what will go.

## Podman

With Podman these are not available: **Back up image**, **Back up & pull**, **Back up volume**, restoring a backup, **Back up & update** and **Roll back**. The Compose tab lists whole projects. There is no build cache to clean. Podman machines over SSH are not opened.

See [verification](VERIFICATION.md) for tested configurations and the [infrastructure milestones](INFRASTRUCTURE.md) for group deployments and application recovery.
