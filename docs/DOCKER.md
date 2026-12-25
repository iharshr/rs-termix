# Docker from rs-termix

Docker is available in the [v0.3.1 downloads](https://github.com/iharshr/rs-termix/releases/tag/v0.3.1) and in [source builds](../README.md#run-the-local-preview). Opening rs-termix does not probe Docker or contact saved servers. Open **Docker** in the sidebar when you want to inspect an engine.

## Choose an engine

| Target | Where the Docker CLI runs | Preparation |
| --- | --- | --- |
| This device on desktop | The computer running Slint | Check that `docker --context default info` succeeds under the same OS account |
| Local runtime in the browser | The computer running `rs-termix serve` | Enable Docker explicitly and check its CLI and permissions there |
| Saved SSH profile | The selected SSH server | Sign in as for a terminal and check default-engine access in that account. A host on system OpenSSH needs a confirmed host key and noninteractive authentication |

The web preview listens on loopback. Launch it with the following command and open the private link printed in the terminal.

```sh
rs-termix serve --enable-docker
```

Add `--enable-terminal` for normal terminals and SFTP. Docker has its own permission and works independently of terminal and VPN activation. Keep the link private. A Docker-enabled session can change containers on this machine and on reachable saved hosts.

The remote path runs the server's installed CLI over SSH. No Docker or SSH client is needed on the workstation with the [built-in engine](../README.md#connect-to-a-server), which can ask for host key trust or a password when you open the engine. The released v0.3.1 downloads use system OpenSSH. A failed operation is not retried; check the result before running an action again. After a lost connection, a Compose update signs in once more without prompting to attempt its rollback. The remote account needs a POSIX-compatible shell with a clean, noninteractive startup. Server-side archives use standard Linux tools including `sha256sum`, `ln`, `find` and `basename`. To specify an identity or trusted host file, put `--identity-file PATH` or `--known-hosts PATH` before the subcommand. SSH config aliases and forwarded agents are not used. Authenticate to private registries on the machine doing the pull.

On this device rs-termix looks for the `docker` CLI on `PATH`, then in the usual install locations. The integration pins the default Docker context and clears alternate endpoint settings. Named contexts such as `desktop-linux` and custom sockets are outside this preview. Docker access can grant broad control of a host. rs-termix does not run sudo, add groups, or expose a daemon port. Review [Docker access precautions](INFRASTRUCTURE.md#1--docker-on-this-computer-and-over-ssh) before enabling access.

## When something fails

Messages name the cause where rs-termix can recognize it, including a missing CLI, a stopped daemon, denied socket access, SSH host key, login or connection failures, and a container, image or volume that no longer exists. Other failures quote a short, redacted line from Docker. A failed log read quotes no container output. When the default engine is unreachable or access is denied, the message can also mention another context or engine it found. rs-termix still uses only the default context.

## Inspect a container

1. Select **Containers** and check the runtime, name, image and status. Use **Refresh** for a new snapshot.
2. **Logs** reads the last 100 lines, capped at roughly 32 KiB each for stdout and stderr. Treat output as sensitive. Start, stop and restart require a separate review by full container ID.
3. **Diagnose with AI** on desktop or **Prepare AI diagnosis** on the web creates an editable message from state, exit code, restart count, out-of-memory flag and health. It excludes the container name, ID, host, environment and raw logs. Only **Send** contacts the configured [AI provider](../README.md#configure-ai). Check the message first. The assistant cannot run Docker commands.

## Update a Compose service

![Browser review of an SSH Compose service with both backup locations selected](images/web-compose.png)

Use **Docker → Compose** on the desktop or in the browser. Discovery reads Docker container metadata. The installer does not add Compose or a registry client. The selected machine needs Docker Compose with `config --hash` and `up --wait`, the Docker Buildx plugin for registry inspection, and access to the configured registry. Check these under the same account that runs Docker.

1. Find the project and service. Check the displayed source file, running image ID prefix and health. Use this workflow for one running, stable replica from a single trusted `.yaml` or `.yml` file. Multi-file and one-off jobs are excluded. A digest-pinned service cannot follow a moving tag.
2. Choose where to save the running image. On SSH targets you can choose the server, workstation or both. **Back up the data separately** before a migration. The update can interrupt traffic.
3. Confirm you trust the exact Compose file before selecting **Back up & update**. A Compose project can access files and run code. The review resolves the tracked tag through the registry, checks the effective service configuration and displays the current image ID, reviewed registry digest and file checksum. An image ID and a registry digest represent different objects.
4. Approve once to run the sequence. rs-termix rechecks the target, settings and digest, tags the running image for recovery, saves a verified copy, pulls the reviewed digest, then checks the target again. A failed backup prevents replacement. An unchanged image needs no restart.
5. rs-termix supplies a temporary override on stdin to [Compose up](https://docs.docker.com/reference/cli/docker/compose/up/). The original file stays untouched. Only the selected service is recreated, with builds, additional pulls and dependency starts disabled. Compose waits up to 60 seconds. rs-termix checks the image ID, restart count and Docker health again after three seconds. **Running without a health check** only confirms the process stayed up for the observation period. Configure an application health check for stronger verification.

On failed verification, rs-termix checks that the service and project still match the operation, attempts to recreate the previous image and verifies it again. **Roll back** on a later visit also requires review and uses the previous image retained on that engine. The application stores the tracked image and previous ID as container labels. Recovery tags use `rs-termix-recovery:<image-id-hex>` and remain on the engine until you remove them. Running Compose independently can replace those labels. Restoring the archived image is a separate operation.

You can cancel during preparation. Once replacement starts, allow verification and recovery to finish. If the engine disconnects, the project changes or an operation times out with an uncertain outcome, check the active image and service health before trying again. No in-process recovery can continue if the runtime exits. **Image rollback does not revert database migrations or volume writes.**

## Back up and recover named volumes

![Native volume list with live backup consent off](images/desktop-volumes.png)

1. Choose **Volumes** on a local or SSH engine. Stop containers using the volume. A normal backup refuses an in-use volume. **Allow live volume backup** explicitly permits a copy while writers may still be active. This can produce inconsistent data. Use a database-aware backup or quiesce the application first.
2. Select the destinations and the named volume. Review and approve. rs-termix uses an ephemeral `alpine:3.22` helper with networking disabled, a read-only root filesystem and a read-only source mount. Docker may pull the image if missing. The helper uses `tar` and requires Linux containers. No host path or Docker socket is mounted in the helper.
3. Open **Backups** on the destination engine. Select a volume archive, enter a **new** volume name and approve the restore. The checksum is verified before creation. rs-termix checks a unique creation label before extraction. A failed extraction may leave a partially restored volume for inspection. Existing volumes are never chosen for overwrite.
4. Verify the recovered files and permissions before connecting an application to the new volume. rs-termix does not modify mounts, switch the service to a new volume, or restore database consistency. Keep the original volume until recovery has been verified.

This workflow covers Docker-managed volumes with names up to 64 ASCII characters using letters, numbers, dots, dashes and underscores, starting with a letter or number. Bind mounts, driver-specific snapshots, extended filesystem metadata and database dumps need separate handling. Avoid concurrent starts, removal or renaming by other clients. See [Docker volume backups](https://docs.docker.com/engine/storage/volumes/#back-up-restore-or-migrate-data-volumes) for the helper-container model.

## Pull with a backup

![Web image view with both backup destinations checked on a synthetic SSH server](images/web-docker.png)

1. Choose **Images** and locate the tag you want to update. A listed image is the current target of that local tag. A running container may use an older image.
2. Choose the **workstation** (called **runtime machine** on web), the **selected SSH server**, or both. The server checkbox is available for SSH targets only.
3. Use **Back up & pull** for a single tagged image. Review the engine, image ID, path and tag before approving. rs-termix checks the tag, saves the selected image by immutable ID, verifies the copies and checks the tag again before pulling. A failed copy or changed tag stops the pull. A verified first copy can remain if the second fails.
4. Refresh to inspect the result. Pulling moves the local tag when an update exists. Running containers keep their original image until separately recreated. A restart alone does not switch images.

Use **Back up image** or **Review backup** for a standalone backup. When multiple tags refer to one ID or an image has no tag, save that image first and then specify the wanted reference separately. A standalone pull can use a tag or digest. Docker defaults to `:latest` when both are omitted. Independent changes by other Docker clients can race the last check.

![Native image actions with synthetic data](images/desktop-docker.png)

## Archive locations and image recovery

| Copy | Storage | How data travels |
| --- | --- | --- |
| Workstation | `docker-backups/` beside the SQLite file | Streams from the local CLI or over SSH into a private temporary file |
| SSH server | `$HOME/.local/share/rs-termix/docker-backups/` under the SSH account | Runs save and checksum on that server |
| Both | The two directories above | Saves once on the server and checks the workstation copy against the server digest |

**Archives are unencrypted.** Image layers and volume data can contain sensitive files. Keep the backup directories private and use storage supporting hard links. Check free space on each machine before saving. No quota checks, scheduled cleanup, encryption, or GitHub sync of these archives are included.

Open **Backups**, pick the copy and review the destination engine. Workstation copies can be loaded into the local engine or a selected SSH target. A server copy loads on that server. A compatible browser can also stream a workstation copy to a file using **Download archive**.

rs-termix checks the SHA-256 in the generated filename before load. Keep the filename intact. A checksum helps detect damage. Anyone who can replace an archive and its name could substitute different content, so load only trusted copies. Images saved by ID may need to be tagged again after load. No containers start automatically. Volumes, databases, bind mounts, writable container layers and Compose definitions need separate recovery procedures.

Approval expires after 90 seconds. A job may run for up to two hours. Closing a tab, losing SSH or cancelling the client cannot undo an action already accepted by Docker. Recheck the engine and backup list before retrying. Job history lasts only in the current runtime.

See [verification](VERIFICATION.md) for tested configurations and the [infrastructure milestones](INFRASTRUCTURE.md) for group deployments, application recovery, Terraform and Ansible.
