# Docker from rs-termix

This is a preview on `main` after v0.2.0. Build the [desktop and embedded web app](../README.md#run-the-local-preview) from the checkout. Opening rs-termix does not probe Docker or contact saved servers. Open **Docker** in the sidebar when you want to inspect an engine.

## Choose an engine

| Target | Where the Docker CLI runs | Preparation |
| --- | --- | --- |
| This device on desktop | The computer running Slint | Check that `docker --context default info` succeeds under the same OS account |
| Local runtime in the browser | The computer running `rs-termix serve` | Enable Docker explicitly and check its CLI and permissions there |
| Saved SSH profile | The selected SSH server | Confirm the host key independently, set up noninteractive OpenSSH authentication and check default-engine access in that account |

The web preview listens on loopback. Launch it with the following command and open the private link printed in the terminal.

```sh
rs-termix serve --enable-docker
```

Add `--enable-terminal` for normal terminals and SFTP. Docker has its own permission and works independently of terminal and VPN activation. Keep the link private. A Docker-enabled session can change containers on this machine and on reachable saved hosts.

The remote path runs the installed CLI via OpenSSH. No Docker client is needed on the workstation for an SSH target. The remote account needs a POSIX-compatible shell with a clean, noninteractive startup. Server-side archives use standard Linux tools including `sha256sum`, `ln`, `find` and `basename`. To specify an identity or trusted host file, put `--identity-file PATH` or `--known-hosts PATH` before the subcommand. SSH config aliases and forwarded agents are disabled. Authenticate to private registries on the machine doing the pull.

The integration pins the default Docker context and clears alternate endpoint settings. Named contexts such as `desktop-linux` and custom sockets are outside this preview. Docker access can grant broad control of a host. rs-termix does not run sudo, add groups, or expose a daemon port. Review [Docker access precautions](INFRASTRUCTURE.md#1--docker-on-this-computer-and-over-ssh) before enabling access.

## Inspect a container

1. Select **Containers** and check the runtime, name, image and status. Use **Refresh** for a new snapshot.
2. **Logs** reads the last 100 lines, capped at roughly 32 KiB each for stdout and stderr. Treat output as sensitive. Start, stop and restart require a separate review by full container ID.
3. **Diagnose with AI** on desktop or **Prepare AI diagnosis** on the web creates an editable message from state, exit code, restart count, out-of-memory flag and health. It excludes the container name, ID, host, environment and raw logs. Only **Send** contacts the configured [AI provider](../README.md#configure-ai). Check the message first. The assistant cannot run Docker commands.

## Pull with a backup

![Web image view with both backup destinations checked on a synthetic SSH server](images/web-docker.png)

1. Choose **Images** and locate the tag you want to update. A listed image is the current target of that local tag. A running container may use an older image.
2. Choose the **workstation** (called **runtime machine** on web), the **selected SSH server**, or both. The server checkbox is available for SSH targets only.
3. Use **Back up & pull** for a single tagged image. Review the engine, image ID, path and tag before approving. rs-termix checks the tag, saves the selected image by immutable ID, verifies the copies and checks the tag again before pulling. A failed copy or changed tag stops the pull. A verified first copy can remain if the second fails.
4. Refresh to inspect the result. Pulling moves the local tag when an update exists. Running containers keep their original image until separately recreated. A restart alone does not switch images.

Use **Back up image** or **Review backup** for a standalone backup. When multiple tags refer to one ID or an image has no tag, save that image first and then specify the wanted reference separately. A standalone pull can use a tag or digest. Docker defaults to `:latest` when both are omitted. Independent changes by other Docker clients can race the last check.

![Native image actions with synthetic data](images/desktop-docker.png)

## Recover an image

| Copy | Storage | How data travels |
| --- | --- | --- |
| Workstation | `docker-backups/` beside the SQLite file | Streams from the local CLI or over SSH into a private temporary file |
| SSH server | `$HOME/.local/share/rs-termix/docker-backups/` under the SSH account | Runs save and checksum on that server |
| Both | The two directories above | Saves once on the server and checks the workstation copy against the server digest |

**These are unencrypted image archives.** Image layers may contain sensitive files. Keep the backup directories private and use storage supporting hard links. Check free space on each machine before saving. No quota checks, scheduled cleanup, encryption, or GitHub sync of these archives are included.

Open **Backups** or **Image backups**, pick the copy and review the destination engine. Workstation copies can be loaded into the local engine or a selected SSH target. A server copy loads on that server. A compatible browser can also stream a workstation copy to a file using **Download archive**.

rs-termix checks the SHA-256 in the generated filename before load. Keep the filename intact. A checksum helps detect damage. Anyone who can replace an archive and its name could substitute different content, so load only trusted copies. Images saved by ID may need to be tagged again after load. No containers start automatically. Volumes, databases, bind mounts, writable container layers and Compose definitions need separate recovery procedures.

Approval expires after 90 seconds. A job may run for up to two hours. Closing a tab, losing SSH or cancelling the client cannot undo an action already accepted by Docker. Recheck the engine and backup list before retrying. Job history lasts only in the current runtime.

See [verification](VERIFICATION.md) for tested configurations and the [infrastructure milestones](INFRASTRUCTURE.md) for Compose, health checks, rollback, Terraform and Ansible.
