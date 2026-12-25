# Terraform and Ansible projects

Open **Projects** in the desktop sidebar. For the embedded browser, start the local runtime with the command below and open the full private URL it prints.

```sh
rs-termix serve --enable-projects
```

This permission gives the authenticated browser access to supported files and reviewed commands under the runtime user's account. Keep the URL private and the runtime on loopback. Projects works independently of the SSH terminal, VPN and Docker switches.

## Connect a project

| Source | What to enter | Where edits go |
| --- | --- | --- |
| Local directory | An absolute folder path. Desktop also offers **Folder** and **File** pickers. | That folder on the computer running rs-termix |
| Existing Git checkout | The absolute path of your working tree, including any uncommitted changes | The selected working tree |
| Public GitHub repository | `owner/repository` or its HTTPS URL, with an optional branch or tag | A new private directory under `projects` beside the SQLite database |
| Private GitHub repository | The same entry plus the separate read credentials described below | A new directory on the runtime machine |

GitHub requires Git on the runtime's PATH. rs-termix requests one shallow checkout, disables interactive prompts, system and global Git configuration, redirect following, hooks and recursive submodules. The application never pushes, force-updates or discards a checkout. To continue work, select the existing local path from **Recent**. Entering a GitHub URL again makes a separate working tree. Take particular care with Terraform local state. A new checkout will not contain the state from an earlier deployment.

For a private repository, configure `RS_TERMIX_PROJECTS_GITHUB_REPO` with the exact `owner/repository` and provide `RS_TERMIX_PROJECTS_GITHUB_TOKEN` via the runtime's environment. Use read-only access limited to the selected repository. The credential is supplied to the HTTPS clone through the child environment. Keep credentials out of the URL. These variables are independent of encrypted profile sync. An existing checkout is also useful when you already have a Git credential workflow.

## Edit safely

![Browser visual editor with a synthetic Terraform resource](images/web-projects.png)

1. Select a file. Opening and inspecting source does not run Terraform, providers, inventory plugins or playbooks.
2. **Visual editor** shows common block headings and simple one-line assignments. Edit the literal as written, including quotes. The form preserves indentation, trailing comments and surrounding lines. **Source** handles complex expressions, templates and structural changes. Refresh the fields after editing source.
3. Choose **Review save**. Compare the saved and proposed source. Approval writes just that file. A revision check prevents overwriting an intervening edit detected on disk. If another program has edited the file, copy your draft before discarding it and reloading the file.
4. A save clears any saved deployment preview. Commit and publish changes using your normal Git workflow. Check the diff for credentials and state first.

The editor supports existing UTF-8 files up to 256 KiB with extensions `.tf`, `.tfvars`, `.yaml`, `.yml`, `.ini`, plus inventories named `hosts` or `inventory`. The form shows up to 250 entries. It uses a conservative line scan and does not understand every HCL, YAML or INI construct. Use source to confirm the exact text. Discovery is limited to 1,000 supported files and 20,000 directory entries. Choose a smaller root if necessary.

## Run only trusted projects

**Project code executes with the runtime user's privileges.** Inspect configuration, dependencies, target accounts, active workspaces and host identities first. Trust applies to the whole project, including implicit configuration and executable plugins. A CLI can access files and the network. The app does not sandbox it. Use an isolated, least-privileged controller for unfamiliar code. Avoid concurrent edits and independent runs.

The runtime uses installed tools on demand. It looks for `terraform`, `ansible-playbook` and `git` on the runtime's PATH and then in common install locations, so a desktop launched with a short PATH can still find them. Project tools must live outside the project. The web browser does not need a local copy if it is viewing a separate runtime. Use a supported Unix control environment for Ansible. Windows users can run the web runtime and tools together inside a Linux environment such as WSL. An SSH profile cannot yet act as the project runner.

Select the trust checkbox to request a review. Inspect the exact path, scope, installed executable, snapshot and effect before approval. Each review is valid once for two minutes. One job runs at a time. The runtime can keep the last successful plan or check for up to ten minutes. Another tool execution or a successful edit replaces that preview. Wait for long operations to finish. A lost connection or shutdown can leave changes in progress. Verify actual state before retrying.

### Output, cancel and tool checks

These are engine features. The desktop and browser views do not yet show tool output, a cancel button or a tool check. An authenticated client of `POST /api/projects` can use them.

- A run's status and result carry a bounded copy of the tool output: the beginning and the end of long runs, with terminal codes removed. Known secret values and common credential forms are masked. Masking is best-effort, so treat output as sensitive. It stays in memory, is never written to disk or logs and is not sent to AI.
- The `cancel` action stops a running job. The job stays running until the tool exits, and is then reported as cancelled. See [stopping a tool](#stopping-a-tool).
- The `tools` action reports whether `terraform`, `ansible-playbook` and `git` were found, with their paths and versions.

### Stopping a tool

The same steps apply to a cancel, the time limit and closing rs-termix during a run. On Linux and macOS rs-termix first sends an interrupt to the tool's process group, so Terraform can finish work in progress and release its state lock. A tool still running 30 seconds later is terminated, and killed 5 seconds after that.

An apply gets 10 minutes after the interrupt before the second signal, because Terraform treats a second signal as an order to abort, which can lose state. This window also holds when rs-termix is closing, so quitting during an apply can leave the rs-termix process running for about that long. Other runs get 10 seconds at shutdown.

On Windows only the direct tool process is stopped, and it is killed without an interrupt. A cancelled apply is left to run for up to 10 minutes before it is killed. On any system, processes that start their own session are not reached. A stopped run can leave infrastructure partly changed or the state locked. Stopping has not been verified on Windows or macOS.

### Terraform

![Native visual fields and a real plan for a disposable Terraform resource](images/desktop-projects.png)

- Select a `.tf` or `.tfvars` file in the intended root. Commands operate on **the whole containing directory**. Selecting a variables file also passes it explicitly to the plan.
- Review **init** to initialize the backend and install dependencies. This may change the lock file. **Validate** checks an initialized configuration.
- **Plan** creates a protected temporary saved plan. The projection lists changed resources, groups action counts in the browser, and distinguishes create, update, delete, replace and read. String instance keys and all planned values are withheld. An empty resource list can still mean changes to outputs.
- Inspect replacements and deletions. **Apply** requires its own approval and uses the exact saved plan. The runtime checks the project inputs, tool and saved bytes again. It never replans on apply. After failure or expiry, generate a fresh plan.

The installed CLI chooses the backend, workspace and effective identity. Confirm those independently. The snapshot cannot detect every change to external credential files, accounts, dynamic data or dependencies outside the root. [Saved Terraform plans](https://developer.hashicorp.com/terraform/cli/commands/plan) and [JSON output](https://developer.hashicorp.com/terraform/cli/commands/show) can contain sensitive values. The runtime keeps a plan outside the checkout, removes it on normal expiry or disposal, and leaves backend state where Terraform manages it. After an abrupt termination, check the runtime's temporary directory for abandoned `rs-termix-plan-*` folders.

### Ansible

- Choose a YAML playbook, a separate inventory file in the project, a host or group limit, and optional comma-separated tags. **all** includes every matched host. The CLI starts in the playbook directory.
- Review **syntax**, then **check**. Review the aggregate counts for successful, changed, failed, unreachable and skipped tasks. A check with no matched-host recap cannot authorize execution.
- **Run** requires a successful matching check plus fresh approval. Changing the playbook, inventory, limit or tags requires another check. The inventory may resolve differently at execution time.

[Ansible check mode](https://docs.ansible.com/projects/ansible/latest/playbook_guide/playbooks_checkmode.html) is incomplete and tasks may override it. Delegated tasks may affect systems outside the host limit. The editor flags some overrides, delegation and includes by line number. It cannot prove a playbook safe. Use a narrow test limit before a wider deployment.

## AI and storage

**Prepare AI context** on web or **AI draft** on desktop opens the existing chat. Review the draft before choosing **Send**. The draft uses counts, selected structural warnings and the last matching job outcome. It excludes file contents, paths, resource addresses, host names, credentials and raw logs. Add only details you are comfortable sharing with the configured provider. Copy proposed edits into the draft, review them and generate a new preview. AI cannot approve or run operations.

SQLite stores the last twelve local project paths. Source files remain on disk. Project paths, plan files, job results and credentials stay outside profile sync. Runs use an explicit environment allowlist for OS settings, the SSH agent, proxies, `TF_VAR_*` variables, Terraform and Ansible configuration paths, Kubernetes and Vault settings, and common cloud and provider tokens, including `GITHUB_TOKEN`. Every allowed value is available to the project's code. The private-repository token above is not passed to project tools. Project secrets in local files still require normal filesystem protection. Status and approvals live in memory. The editor rejects linked files. Execution rejects special files or links in the scanned tree, caps scanned file content at 2 GiB and stops a tool whose machine-readable output exceeds 8 MiB. Each CLI invocation has a 30-minute limit, after which the tool is [stopped](#stopping-a-tool). Some descendant processes and remote effects can outlive the tool.

See the [implementation roadmap](ROADMAP.md#m7--optional-extensions) for remote execution, attribute-level plan review, host-by-task events and publication workflows.
