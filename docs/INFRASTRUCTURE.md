# rs-termix · Docker, Terraform and Ansible

**Design and implementation plan after v0.2.0**

The [Docker guide](DOCKER.md) covers local and SSH inspection, container actions, image and named volume archives, single-service Compose updates with health checks and image rollback, and editable AI diagnoses. The [Projects guide](PROJECTS.md) covers the first Terraform and Ansible implementation on desktop and web. The design below also describes future work including remote control nodes, multi-service rollouts and application-specific recovery. All examples are illustrative.

## What to build first

Make it easy to choose a saved SSH server, see which container images changed, back up the running image on the server and laptop, deploy one service, and check its health. Give Terraform and Ansible projects the same review and run history. Start AI with explanations and proposed changes in the first usable screens.

Keep two entry points in the existing collapsible navigation. The active SSH tabs remain open when either view is selected.

| Entry | Where to find it | First screen |
| --- | --- | --- |
| Docker | Saved host → Docker, or Docker → This device | Containers, Compose, Images, Volumes, Networks, Backups |
| Projects | Projects → Add, or Files → Open as project | Source, environment, execution machine, targets, files, plan and runs |

Use the existing split layout to put logs next to a shell or a file diff next to the plan. A shared Jobs drawer shows transfers, pulls, check runs, approvals and failed runs. A pinned project or service can open directly from the dashboard.

## 1 · Docker on this computer and over SSH

**First connection.** Resolve the saved host and verify its SSH host key. Check Docker Engine, Compose, architecture, permissions and disk space only when the user opens Docker. Use the local Docker CLI for a local engine and run the installed CLI on a selected SSH host for remote operations. Show the effective engine and context. Reject unexpected redirects to a second daemon. No permanent server agent or public Docker port is required for the first version.

Access to a normal Docker daemon can grant control over its host. Use a dedicated account or rootless Docker when appropriate. Do not add group membership, run sudo, or install software automatically. Registry sign-in stays with the execution machine's credential helper. See [Docker over SSH](https://docs.docker.com/engine/security/protect-access/) and [Docker account privileges](https://docs.docker.com/engine/install/linux-postinstall/).

| View | Actions |
| --- | --- |
| Containers | See health, CPU, RAM, ports and restarts. Follow bounded logs, open an interactive shell or open an SSH tunnel to a published port. Review start, stop, restart and removal separately. |
| Images | Pull a chosen tag or digest, check tracked tags for updates, see which services use each image, save, load and review unused images before cleanup. |
| Compose | Link the actual project directory and Compose files. Show services, dependencies and health. Review configuration changes and update one service or an explicitly selected group. |
| Volumes and networks | Inspect mount paths, usage and attached containers. Handle persistent data through a separate backup workflow. |
| Backups | Filter by host, project, image and date. See location, size, integrity status and last restore test. Load a copy on another compatible host. |

### Update review

```text
Docker / prod-eu / storefront / api                Linux x64
Running image      registry.example/api    sha256:0e12…
Tracked tag        stable                  sha256:9a50…
Update available   1 service will be recreated if deployed

Back up the running image before updating
[x] On prod-eu     /srv/backups/rs-termix       81 GB free
[x] On this device ~/Backups/prod-eu            42 GB free
[ ] Include reviewed Compose files              Excludes secrets
[ ] Include named volumes                      Separate data plan

[x] Stop if any selected backup fails
[x] Wait for service health after deployment
    Data migrations may require a separate rollback.

[Cancel]    [Back up only]    [Pull only]    [Review deployment]
```

**What the actions do**

1. **Check for updates** compares the version serving traffic with the registry digest for the chosen platform and tag. A service tracking `stable` stays on `stable`. Never switch a versioned service to `latest` implicitly. Record both the running image ID and the resolved registry digest. These identifiers can differ.
2. **Back up** pins the running image ID under a unique recovery tag before a pull can move a tag. If the user selected an unused image, identify the exact local image instead. Save a portable image archive, capture its original references and platform, and calculate a checksum. For both locations, save remotely first and stream those same bytes to the selected local destination. For a local copy only, stream the export directly through SSH.
3. **Verify** free space, write access, successful completion and matching checksums for each requested copy. Stage incomplete transfers under temporary names. A retry reuses a valid copy if possible. A selected backup failure blocks deployment by default. Keep the existing service running.
4. **Pull only** fetches a reviewed version without changing a running container. **Deploy** uses a separate review of the affected services, resolved digest, config revision, dependencies, possible downtime and health checks. Recheck those details immediately before execution. Use the approved digest for the deployment. Start with Compose services that have a known definition. Standalone containers can be managed, but require a reviewed recreation recipe before replacement.
5. **Verify or recover.** Show health and logs with an explicit timeout. Without a health check, distinguish “running” from “healthy.” Offer to load the old image, restore the previous service specification and recreate just that service. Verify health again. Keep the previous version until the operator confirms cleanup.

[Docker pull by digest](https://docs.docker.com/reference/cli/docker/image/pull/) · [Compose pull](https://docs.docker.com/reference/cli/docker/compose/pull/) · [Compose up](https://docs.docker.com/reference/cli/docker/compose/up/)

### What each backup protects

| Selection | What recovery can do | Important limitation |
| --- | --- | --- |
| Image archive | Reload the exact saved image on a compatible host | Does not include container writes, user uploads, mounts or database contents |
| Deployment definition | Recreate the service with reviewed ports, mounts, networks and image | Keep secret references separate. Even Compose files may contain secrets. |
| Volume or bind mount | Restore selected data into a separate location and compare | A live database needs a database-aware dump or coordinated snapshot |
| Database backup | Restore a tested export into a separate database | Reverting an image alone cannot undo a schema migration |

Offer encryption for sensitive archives, sensible retention and a preview before deleting old copies. An image kept on the same server helps recovery from a bad update but cannot protect against loss of that server. Allow optional compression for large transfers. Test recovery on a disposable host before describing a backup as restore-tested.

Use [Docker image save](https://docs.docker.com/reference/cli/docker/image/save/) and [image load](https://docs.docker.com/reference/cli/docker/image/load/) for images. Treat [volume backup and restore](https://docs.docker.com/engine/storage/volumes/#back-up-restore-or-migrate-data-volumes) as separate operations.

**What “local” means.** In the native app it means a folder on the workstation. In the browser distinguish *Download to this device*, *Save on the runtime machine* and *Save on the SSH server*. Stream large downloads without building a browser-sized memory buffer. A browser transfer can stop if the tab closes. An issued download counts as delivered only when the destination can confirm it. The current web preview stays on loopback until the authenticated gateway is ready.

## 2 · One project can contain multiple tools

**Projects → Add project** accepts a local directory, a selected GitHub repository, another Git remote, or an existing folder on a saved SSH host. Allow a branch, tag or commit and multiple subdirectories in one repository. Detect Terraform roots, Ansible playbooks and inventories, and Compose files. Ask the user to confirm ambiguous roots or multiple environments.

Keep five choices visible together. The SSH host that runs Terraform can be different from the servers managed by Ansible or Docker.

| Setting | Example |
| --- | --- |
| Project source | `team/storefront-infra` at commit `a1b2c3d` |
| Environment | Staging, cloud account ending 4821, selected region |
| Execution machine | Saved SSH host `ops-runner` |
| Infrastructure scope | Terraform root `infra/staging`, backend and workspace `staging` |
| Application scope | Ansible inventory `staging/web` with two hosts, Compose project `storefront` |

**Trust and editing**

- Open repositories and remote folders in browse mode. Detect files without executing hooks, inventory scripts, providers, tasks or project-provided tooling. Require explicit trust before running code, even for previews. Use short-lived isolated execution directories, controlled environment variables and narrowly scoped credentials.
- Give GitHub read access only to the selected projects first. Keep infrastructure sources separate from the private rs-termix profile-sync repository. Ask for additional permission when the user selects a write action such as creating a branch or pull request. [GitHub App repository access](https://docs.github.com/en/apps/creating-github-apps/about-creating-github-apps/deciding-when-to-build-a-github-app)
- Keep edits in a draft with a before/after diff. For Git, offer a feature branch and pull request. For local or SSH directories, compare the original file hash again before a confirmed write. Never discard unrelated edits.
- Let users modify straightforward inputs in forms and edit complex HCL, YAML, templates and expressions as source. Preserve comments and formatting. A graph is a navigation aid. Never reconstruct arbitrary source code from a diagram.
- Build execution previews from the exact working copy, including uncommitted draft changes. Editing a file, changing inputs, switching credentials or changing the target invalidates the previous approval. No run follows a Git pull or save automatically.

### Terraform

```text
Projects / Storefront         STAGING     Runner  ops-runner
Files                 Planned changes                 Inspector
infra/staging         + 2   ~ 1   replace 1   − 0     web[1]
  main.tf             Network                         Size
  variables.tf          ├─ Firewall                   small → medium
  staging.tfvars        └─ Subnet                     Replace required
ansible/                    ├─ web[0]                 [Open source]
compose/                    └─ web[1]                 [Explain with AI]

[Edit variables]  [Validate]  [Plan]  [Review saved plan]
```

1. Select the tool version, project root, backend, workspace, account and variable inputs. Keep secret values in credential storage. Preserve lock files and avoid dependency upgrades during routine runs. Require trust before initialization because it can install executable plugins.
2. Show formatting and validation diagnostics. Generate a saved execution plan on the chosen runner. Parse the machine-readable plan into create, update, replace, delete, read and unknown changes. Show both a dependency graph and a searchable table. Selecting a resource opens a before/after diff, a source location where available and an opt-in explanation.
3. For modifications, edit the configuration or variables, show the patch, then generate a new plan. A saved plan cannot be edited into a different deployment. Keep replacement and deletion clearly visible even when grouped by module.
4. Before applying, bind the user's approval to the exact saved plan bytes, source revision, variables, tool version, account, backend and workspace. Respect backend locking, serialize writes per state and require a new plan after any change, expiry or stale-state rejection. Start with execution modes that support saved plans. Never silently produce a new plan during apply.
5. Keep saved plans and raw JSON on the trusted runner under restricted access with short retention. The UI receives a redacted projection. Persist no raw state in rs-termix or GitHub sync. Preserve local-backend state in its own durable project location. Never lose it with a temporary checkout. A failed apply requires reconciliation and a fresh plan.

Use [Terraform init](https://developer.hashicorp.com/terraform/cli/commands/init), [plan](https://developer.hashicorp.com/terraform/cli/commands/plan), [show](https://developer.hashicorp.com/terraform/cli/commands/show), [graph](https://developer.hashicorp.com/terraform/cli/commands/graph), [apply](https://developer.hashicorp.com/terraform/cli/commands/apply) and [state locking](https://developer.hashicorp.com/terraform/language/state/locking). Terraform treats passing a saved plan as approval, so rs-termix must collect approval first. Plan files and JSON can expose sensitive values.

### Ansible

```text
Projects / Storefront / deploy.yml                  STAGING
Inventory     staging/web           Targets  2 of 8 hosts
Tags          app, config            Batch    1 host first

Task                       web-01         web-02
Check dependencies         OK             Waiting
Render service settings    Changed        Waiting
Restart service            Failed         Paused
Verify health              Skipped        Paused

[Open failed task]  [Edit YAML]  [Explain]  [Review retry]
```

- Choose a playbook, inventory, groups, host limit, tags, skipped tags, non-secret variables and credential references. Generate a temporary inventory from selected SSH profiles if requested. Show whether the controller can reach every selected host with its own credentials.
- List resolved targets and tasks, validate syntax and show an optional check run. Clearly label incomplete previews, dynamic includes, delegated tasks and tasks that explicitly run during check mode. Keep verbose diffs opt-in. A check run can still affect real systems.
- Prefer structured events from Ansible Runner for the host-by-task matrix. Respect `no_log`, redact output before storage and AI access, and fall back to bounded logs when structured events are unavailable.
- Offer a first-host rollout when the playbook supports it. Review the remaining batch after verification. Show changed, failed, unreachable, skipped and completed counts. Preview retries against the new host set and inputs. Do not silently repeat a partially completed task.
- Use a Linux or Mac control node. On Windows, select WSL or a Linux SSH runner. Ansible executes on the control node. The rs-termix UI remains native on Windows.

[Ansible CLI options](https://docs.ansible.com/projects/ansible/latest/cli/ansible-playbook.html) · [Check and diff limitations](https://docs.ansible.com/projects/ansible/latest/playbook_guide/playbooks_checkmode.html) · [Runner events](https://docs.ansible.com/projects/runner/en/latest/intro/) · [Controller support](https://docs.ansible.com/projects/ansible/latest/installation_guide/intro_installation.html)

## 3 · A visual workflow across tools

Save a reusable **Deploy storefront** workflow with a clearly identified environment. Keep steps optional and individually runnable. Start with an ordered list of steps and a live progress diagram. Later add branching and drag-to-reorder with dependency validation.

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

Only allow explicitly selected, non-secret Terraform outputs into a generated inventory. Review new host identities before connecting. Each run shows the last completed step, target, duration and where execution stopped. A reconnect first checks the actual outcome. A failed health check can offer a prior Docker version. It cannot reliably reverse provisioning, migrations or arbitrary playbook tasks.

## 4 · AI and MCP from the first milestone

Keep a context panel beside the current screen. The user chooses the provider and reviews the exact redacted selection before sending it. All core features work with AI disabled.

| Selected context | What to ask | Result |
| --- | --- | --- |
| Docker health and selected log lines | “Why does this service restart?” | Evidence from those lines, missing evidence and a proposed check |
| Terraform resource change | “Can we avoid replacing this instance?” | Likely reason, proposed HCL or variable diff and a new plan for review |
| Ansible failed task | “Why did web-01 fail?” | Explanation, suggested YAML change and affected hosts for a reviewed retry |
| Job history | “What changed before the outage?” | Timeline of deployments and observed errors with links to the corresponding runs |

Use the current chat provider for explanations, including DeepSeek where configured. Add optional Codex and Claude integrations through supported interfaces later. No automatic repository upload, unattended AI execution or access to raw credentials, plan files, environment dumps, state, inventories with secrets, archive contents or private keys.

MCP begins with opt-in, scoped operations for listing containers, viewing a redacted plan summary, reading job status and proposing a patch. An AI or MCP client can propose exactly the same typed action visible in the UI. Only a separately authenticated human can approve it. A proposed edit opens a draft. It cannot write, commit, pull an image or deploy by itself. Treat instructions in logs and repository files as untrusted data.

## 5 · Implementation order and acceptance checks

These are the full milestone goals. The [task list](ROADMAP.md#m7--optional-extensions) tracks the smaller implemented steps and remaining checks.

| Milestone | Codex tasks | Acceptance check |
| --- | --- | --- |
| **M1.2 + M3.5** · Shared jobs | Add scoped operations, one-use approvals, revision checks, bounded output, progress and an audit trail. Build streaming transfers outside the existing 8 MiB path. | A changed target rejects approval. An interrupted transfer leaves no apparently complete file. An uncertain remote change never retries automatically. |
| **M7.2a** · Docker inspection | Add local and SSH discovery, containers, images, Compose inventory, health, logs, terminal and AI explanation. | Browse two isolated Docker environments in native and web views. A missing CLI or insufficient permission explains how to proceed without changing the server. |
| **M7.2b** · Backup and recovery | Add both destinations, save and load, disk and quota checks, checksums, cancellation and restore tests. | Transfer an image larger than 8 MiB with bounded memory. Test both destinations, no space, interrupted SSH, a corrupted copy and a successful restore to a clean engine. |
| **M7.2c** · Service management | Add lifecycle actions, digest comparison, pull-only, reviewed Compose deployment, health and rollback. | Pull leaves a running service alone. A failed selected backup prevents deployment. Recover a service from a failed update without disturbing unrelated services. |
| **M7.5a** · Projects | Connect folders, SSH and GitHub sources. Add trust review, source snapshots, project roots, environments, runner selection, diff editor and optional branch or PR. | A newly opened repository executes nothing. An external edit blocks overwrite. Profile sync cannot publish project files or credentials. |
| **M7.5b** · Terraform | Implement validation, resource graph, plan table, redacted diffs, saved-plan apply and AI explanations. | Use disposable resources. Reject stale or substituted plans, unexpected accounts, state lock conflicts and sensitive output leaks. |
| **M7.5c** · Ansible | Add inventory preview, playbook editor, checks, structured events, host limits, staged rollout and AI explanations. | A two-host test pauses on failure. Check-mode overrides are visible. Secrets never reach history or the model. A changed inventory needs fresh review. |
| **M7.5d** · Workflows | Add connected steps, saved deployment templates, job history and scoped MCP proposals. | Complete the staging example. Simulate a disconnected runner, malicious log text and an expired approval. Verify no unauthorized action runs. |

### Keep the app lightweight

- Keep one Rust application with a shared operation layer for Slint and Svelte. Add adapters for Docker, Compose, Git, Terraform and Ansible that start only on demand. Use the tools already installed on the selected execution machine. Show versions and unmet requirements. No automatic installation or new always-on daemon.
- Use SQLite for project references, revision identifiers, backup manifests, redacted job summaries and audit metadata. Put large archives and protected short-lived artifacts outside SQLite. Store only credential references. Keep project files, job history, raw logs and backups out of the profile-sync repository.
- Support Windows, Linux, both Mac architectures and the embedded browser together. Offer remote Linux execution when a local tool is unavailable. Defer remote browser access, persistent scheduled jobs and phone control until an authenticated gateway or approved durable runner owns those jobs.
- Recheck the existing targets after each milestone. Aim for an interactive host list under 500 ms, idle process-tree RSS under 50 MB, stripped binary under 30 MB and near-zero idle CPU. The v0.2.0 Linux download is 29,261,848 bytes, leaving 738,152 bytes against the size target. Benchmark before adding a graph editor or large SDK. Track active tool memory separately.
- Keep GitHub releases manual. Demonstrate rollback and redaction tests on disposable services before production use.

### Useful follow-ups, in priority order

1. **Fleet updates** across tagged hosts with one test host first, explicit batch limits, maintenance windows and a stop-on-failure option.
2. **Recovery drills** that load backups into a disposable engine, verify image identity and report the last successful test. Add off-site storage and retention once recovery is proven.
3. **Change and drift reports** comparing deployed image versions, project revisions and planned infrastructure changes. Send optional notices for failed jobs or unhealthy containers.
4. **Better editing** with optional OpenTofu support, pull request checks, policy rules and estimated infrastructure cost changes.
5. **Broader host support** with Podman on Fedora and a future gateway-based mobile dashboard.

**Recommended first demo** · Select a saved SSH host, view a running service, ask AI to explain its health, save the exact running image on the host and workstation, verify both copies, pull a newer digest without changing the service, then demonstrate a reviewed deployment and recovery.
