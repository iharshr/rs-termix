# rs-termix · Docker, Terraform and Ansible

**Safety notes and what is still planned**

The [Docker guide](DOCKER.md) describes the Docker manager. The [Projects guide](PROJECTS.md) describes Terraform and Ansible. The [architecture](ARCHITECTURE.md#docker-operations) lists the boundaries. This page keeps the access precautions and the work that is not built. The [task list](ROADMAP.md#m7--optional-extensions) tracks it.

## 1 · Docker on this computer and over SSH

Access to a normal Docker daemon can grant control over its host. Use a dedicated account or rootless Docker when appropriate. rs-termix does not add group membership, run sudo, install software or open a Docker port. It runs the CLI that is installed on the selected machine. Registry sign-in stays with that machine's credential helper. See [Docker over SSH](https://docs.docker.com/engine/security/protect-access/) and [Docker account privileges](https://docs.docker.com/engine/install/linux-postinstall/).

The new Docker manager was not run against a real Docker or Podman engine for 0.4.0. Test recovery on a disposable host before you rely on a backup.

| Selection | What recovery can do | Important limitation |
| --- | --- | --- |
| Image archive | Reload the saved image on a compatible host | Does not include container writes, user uploads, mounts or database contents |
| Compose file | Recreate the service with its ports, mounts, networks and image | May contain secrets. rs-termix does not archive it |
| Named volume archive | Restore into a new volume and compare | A file copy. A live database needs its own dump or snapshot |
| Database backup (not built) | Restore a tested export into a separate database | Reverting an image cannot undo a schema migration |

An image kept on the same server helps after a bad update, but not after losing that server.

### Planned Docker work

| Milestone | Work | Acceptance check |
| --- | --- | --- |
| **M7.2a.2 / b.3** · Recovery qualification | Capacity and quota checks, interruption and low disk tests on disposable engines, other operating systems | A corrupted copy, a full disk and a dropped SSH connection leave no apparently complete archive. A restore to a clean engine succeeds |
| **M7.2c.3** · Broader recovery | Replicated services, multi-file projects, retained images, application-specific backups | A failed update recovers without disturbing unrelated services |

Also wanted, without a milestone: updates across tagged hosts with one test host first, restore drills into a disposable engine, off-site copies and retention, archive encryption and compression.

## 2 · Projects

Built: local folders and GitHub checkouts, editing with a before and after view, project trust, a one-click Terraform plan with a reviewed apply, and a reviewed Ansible check and run. Tools run on the machine that runs rs-termix.

| Milestone | Work | Acceptance check |
| --- | --- | --- |
| **M7.5a.2** · Project lifecycle | SSH folders and remote runners, commit selection, pull review, branch or pull request publication | A newly attached folder executes nothing. An external edit blocks overwrite. Profile sync publishes no project files or credentials |
| **M7.5a.4** · Cancellation on other platforms | Verify stopping a tool on Windows and macOS | No tool process is left behind |
| **M7.5b.2** · Terraform scope | Account and workspace identity, resource graph, sensitive-aware attribute changes | Unexpected accounts, state lock conflicts and sensitive output are caught |
| **M7.5c.2** · Ansible targeting | Resolved host and task lists, structured events, staged approvals, interrupted-run recovery | A two-host run pauses on failure. A changed inventory needs a fresh review |

Rules for that work:

- Attaching a remote folder stays inert: no hooks, inventory scripts, providers or tasks run before trust.
- Give GitHub access only to the selected projects, and ask again for any write. Keep infrastructure sources out of the profile-sync repository.
- Keep saved plans and raw state on the runner. Never store raw state in rs-termix or sync.
- Treat an Ansible check run as able to change real systems. Never silently repeat a partly completed run.

Offer Linux execution over SSH when a tool is not available locally. On Windows, Ansible needs WSL or a Linux control node.

## 3 · A visual workflow across tools

**Planned (M7.5d).** Nothing on this page's diagram is built.

```text
Select revision and environment
             ↓
Terraform plan → Review and apply if needed
             ↓
Review server list from approved outputs
             ↓
Ansible configuration → Verify one host → Approve next batch
             ↓
Back up current Docker images → Verify both copies
             ↓
Pull approved digest → Review Compose update → Health check
             ↓
Success report or manual recovery options
```

Start with an ordered list of steps that can also run one by one. Only explicitly selected, non-secret Terraform outputs may enter a generated inventory. Review new host identities before connecting. A reconnect first checks the actual outcome. A failed health check can offer the earlier image. It cannot reverse provisioning, migrations or playbook tasks.

Add durable, redacted run history with the workflows. Store large archives outside SQLite and only references to credentials.

## 4 · AI and MCP

Today the AI handoff builds an editable draft from container state, or from project status and counts. The user reviews it before sending. MCP exposes no Docker or project operation. All features work with AI disabled.

**Planned:** scoped MCP operations to list containers, view a redacted plan summary, read job status and propose a patch. An AI or MCP client may propose a typed action that the UI offers. Only a separately authenticated human approves it. A proposed edit opens a draft and cannot write, pull or deploy by itself. Never give AI raw credentials, plan files, environment dumps, state, inventories with secrets, archives or private keys. Treat instructions in logs and repository files as untrusted data.
